use std::collections::VecDeque;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, SQRT_2, TAU};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use glam::Vec3;
use rodio::Source;

const EAR_DELAY_SECONDS: f32 = 0.000_6;
const OPEN_HZ: f32 = 20_000.0;
const MUFFLED_HZ: f32 = 500.0;
const CLOSE_METERS: f32 = 1.0;
const STEER_FRAMES: usize = 8;
const STEER_SECONDS: f32 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedSound {
    pub volume: f32,
    pub speed: f32,
    pub pan: f32,
    pub muffle: f32,
}

impl Default for PlacedSound {
    fn default() -> Self {
        Self {
            volume: 1.0,
            speed: 1.0,
            pan: 0.0,
            muffle: 0.0,
        }
    }
}

impl PlacedSound {
    pub fn heard(ear: Vec3, yaw: f32, source: Vec3, half_volume_distance: f32) -> Self {
        let to = source - ear;
        let distance = to.length();
        let right = Vec3::new(yaw.cos(), 0.0, yaw.sin());
        let ahead = Vec3::new(yaw.sin(), 0.0, -yaw.cos());
        let near = (distance / CLOSE_METERS).min(1.0);
        let direction = to.normalize_or_zero();
        Self {
            volume: 1.0 / (1.0 + distance / half_volume_distance.max(0.01)),
            pan: direction.dot(right) * near,
            muffle: (-direction.dot(ahead)).max(0.0) * near * 0.25,
            ..Self::default()
        }
    }

    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume *= volume;
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    pub fn with_muffle(mut self, muffle: f32) -> Self {
        self.muffle = 1.0 - (1.0 - self.muffle) * (1.0 - muffle.clamp(0.0, 1.0));
        self
    }
}

/// Where a sound that is still playing should be heard from.
pub(crate) struct Steer {
    pan: AtomicU32,
    muffle: AtomicU32,
}

impl Steer {
    pub(crate) fn new(sound: &PlacedSound) -> Arc<Self> {
        let steer = Self {
            pan: AtomicU32::new(0),
            muffle: AtomicU32::new(0),
        };
        steer.set(sound);
        Arc::new(steer)
    }

    pub(crate) fn set(&self, sound: &PlacedSound) {
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        let pan = finite(sound.pan).clamp(-1.0, 1.0);
        let muffle = finite(sound.muffle).clamp(0.0, 1.0);
        self.pan.store(pan.to_bits(), Ordering::Relaxed);
        self.muffle.store(muffle.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> [f32; 2] {
        [&self.pan, &self.muffle].map(|value| f32::from_bits(value.load(Ordering::Relaxed)))
    }
}

pub(crate) struct PlacedSource<S> {
    inner: S,
    steer: Arc<Steer>,
    /// Pan and muffle as heard now, on their way to what `steer` says.
    at: [f32; 2],
    until_steer: usize,
    gains: [f32; 2],
    delays: [f32; 2],
    past: VecDeque<f32>,
    smoothing: f32,
    smooth: f32,
    waiting: Option<f32>,
    tail: usize,
}

impl<S> PlacedSource<S>
where
    S: Source,
    S::Item: rodio::Sample + Into<f32>,
{
    pub(crate) fn new(inner: S, sound: &PlacedSound) -> Self {
        Self::steered(inner, Steer::new(sound))
    }

    pub(crate) fn steered(inner: S, steer: Arc<Steer>) -> Self {
        let mut source = Self {
            inner,
            at: steer.get(),
            steer,
            until_steer: STEER_FRAMES,
            gains: [1.0; 2],
            delays: [0.0; 2],
            past: VecDeque::new(),
            smoothing: 1.0,
            smooth: 0.0,
            waiting: None,
            tail: 0,
        };
        source.place();
        source.delays = source.delays.map(f32::trunc);
        source.tail = source.delays[0].max(source.delays[1]) as usize;
        source
    }

    fn place(&mut self) {
        let [pan, muffle] = self.at;
        let rate = self.inner.sample_rate().max(1) as f32;
        let angle = pan * FRAC_PI_4 * 0.85 + FRAC_PI_4;
        self.gains = [(FRAC_PI_2 - angle).sin() * SQRT_2, angle.sin() * SQRT_2];
        self.delays = [pan, -pan].map(|far| far.max(0.0) * EAR_DELAY_SECONDS * rate);
        let cutoff = OPEN_HZ * (MUFFLED_HZ / OPEN_HZ).powf(muffle);
        self.smoothing = match muffle > 0.0 {
            true => 1.0 - (-TAU * cutoff / rate).exp(),
            false => 1.0,
        };
    }

    fn follow(&mut self) {
        self.until_steer -= 1;
        if self.until_steer > 0 {
            return;
        }
        self.until_steer = STEER_FRAMES;
        let to = self.steer.get();
        if to == self.at {
            return;
        }
        let rate = self.inner.sample_rate().max(1) as f32;
        let share = 1.0 - (-(STEER_FRAMES as f32) / (rate * STEER_SECONDS)).exp();
        for (at, to) in self.at.iter_mut().zip(to) {
            *at += (to - *at) * share;
            if (to - *at).abs() < 1e-3 {
                *at = to;
            }
        }
        self.place();
    }

    fn ear(&self, side: usize) -> f32 {
        let delay = self.delays[side];
        let past = |frames: usize| self.past.get(frames).copied().unwrap_or(0.0);
        let (whole, part) = (delay as usize, delay.fract());
        let sample = past(whole) + (past(whole + 1) - past(whole)) * part;
        sample * self.gains[side]
    }

    fn mono(&mut self) -> Option<f32> {
        let channels = self.inner.channels().max(1);
        let mut sum = 0.0;
        for channel in 0..channels {
            match self.inner.next() {
                Some(sample) => sum += sample.into(),
                None if channel == 0 => return None,
                None => break,
            }
        }
        Some(sum / channels as f32)
    }
}

impl<S> Iterator for PlacedSource<S>
where
    S: Source,
    S::Item: rodio::Sample + Into<f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.waiting.take() {
            return Some(right);
        }
        let sample = match self.mono() {
            Some(sample) => sample,
            None if self.tail > 0 => {
                self.tail -= 1;
                0.0
            }
            None => return None,
        };
        self.follow();
        self.smooth += (sample - self.smooth) * self.smoothing;
        self.past.push_front(self.smooth);
        let kept = EAR_DELAY_SECONDS * self.inner.sample_rate() as f32;
        self.past.truncate(kept as usize + 2);
        let (left, right) = (self.ear(0), self.ear(1));
        self.waiting = Some(right);
        Some(left)
    }
}

impl<S> Source for PlacedSource<S>
where
    S: Source,
    S::Item: rodio::Sample + Into<f32>,
{
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn ears(sound: PlacedSound, samples: Vec<f32>) -> [Vec<f32>; 2] {
        let out: Vec<f32> =
            PlacedSource::new(SamplesBuffer::new(1, 48_000, samples), &sound).collect();
        [0, 1].map(|side| out.iter().skip(side).step_by(2).copied().collect())
    }

    fn loudness(ear: &[f32]) -> f32 {
        ear.iter().map(|sample| sample.abs()).sum()
    }

    #[test]
    fn a_sound_to_the_right_is_louder_and_earlier_in_the_right_ear() {
        let click = vec![1.0, 0.0, 0.0, 0.0];
        for (source, near) in [(Vec3::X * 5.0, 1), (Vec3::X * -5.0, 0)] {
            let sound = PlacedSound::heard(Vec3::ZERO, 0.0, source, 10.0);
            let ears = ears(sound, click.clone());
            assert!(loudness(&ears[near]) > loudness(&ears[1 - near]) * 2.0);
            let first = |ear: &[f32]| ear.iter().position(|sample| *sample != 0.0).unwrap();
            assert!(first(&ears[near]) < first(&ears[1 - near]));
        }
    }

    #[test]
    fn turning_around_swaps_the_ears_and_ahead_is_centered() {
        let behind_you = PlacedSound::heard(Vec3::ZERO, std::f32::consts::PI, Vec3::X, 10.0);
        assert!(behind_you.pan < -0.9);
        let ahead = PlacedSound::heard(Vec3::ZERO, 0.0, Vec3::Z * -8.0, 8.0);
        assert!(ahead.pan.abs() < 1e-5 && ahead.muffle == 0.0);
        assert!((ahead.volume - 0.5).abs() < 1e-5);
        assert_eq!(ears(ahead, vec![0.5, -0.25])[0].len(), 2);
        let [left, right] = ears(ahead, vec![0.5, -0.25]);
        for (heard, played) in left.iter().chain(&right).zip([0.5, -0.25, 0.5, -0.25]) {
            assert!((heard - played).abs() < 1e-4, "{heard} {played}");
        }
    }

    #[test]
    fn muffling_dulls_high_notes_and_keeps_low_ones() {
        let note = |hz: f32| -> Vec<f32> {
            let step = TAU * hz / 48_000.0;
            (0..4800).map(|i| (i as f32 * step).sin()).collect()
        };
        let muffled = PlacedSound::default().with_muffle(1.0);
        let heard = |hz, sound| loudness(&ears(sound, note(hz))[0]);
        assert!(heard(8000.0, muffled) < heard(8000.0, PlacedSound::default()) * 0.2);
        assert!(heard(100.0, muffled) > heard(100.0, PlacedSound::default()) * 0.8);
    }

    #[test]
    fn a_playing_sound_crosses_over_without_a_click() {
        let hum: Vec<f32> = (0..48_000).map(|i| (i as f32 * TAU * 200.0 / 48_000.0).sin()).collect();
        let step = |ear: &[f32]| ear.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let placed = |pan| PlacedSound { pan, ..PlacedSound::default() };
        let steady = step(&ears(placed(1.0), hum.clone())[1]);
        let steer = Steer::new(&placed(-1.0));
        let mut source = PlacedSource::steered(SamplesBuffer::new(1, 48_000, hum), steer.clone());
        let mut out: Vec<f32> = source.by_ref().take(48_000).collect();
        steer.set(&placed(1.0));
        out.extend(source);
        let [left, right]: [Vec<f32>; 2] =
            [0, 1].map(|side| out.iter().skip(side).step_by(2).copied().collect());
        assert!(loudness(&left[..20_000]) > loudness(&right[..20_000]) * 2.0);
        assert!(loudness(&right[30_000..]) > loudness(&left[30_000..]) * 2.0);
        assert!(step(&left).max(step(&right)) < steady * 1.5);
    }
}
