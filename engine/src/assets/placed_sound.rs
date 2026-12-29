use std::collections::VecDeque;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, SQRT_2, TAU};
use std::time::Duration;

use glam::Vec3;
use rodio::Source;

const EAR_DELAY_SECONDS: f32 = 0.000_6;
const OPEN_HZ: f32 = 20_000.0;
const MUFFLED_HZ: f32 = 500.0;
const CLOSE_METERS: f32 = 1.0;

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

pub(crate) struct PlacedSource<S> {
    inner: S,
    gains: [f32; 2],
    delays: [usize; 2],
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
        let rate = inner.sample_rate().max(1) as f32;
        let pan = if sound.pan.is_finite() {
            sound.pan.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let angle = pan * FRAC_PI_4 * 0.85 + FRAC_PI_4;
        let delay = |far: f32| (far.max(0.0) * EAR_DELAY_SECONDS * rate) as usize;
        let delays = [delay(pan), delay(-pan)];
        let muffle = sound.muffle.clamp(0.0, 1.0);
        let cutoff = OPEN_HZ * (MUFFLED_HZ / OPEN_HZ).powf(muffle);
        let smoothing = match muffle > 0.0 {
            true => 1.0 - (-TAU * cutoff / rate).exp(),
            false => 1.0,
        };
        Self {
            inner,
            gains: [(FRAC_PI_2 - angle).sin() * SQRT_2, angle.sin() * SQRT_2],
            delays,
            past: VecDeque::with_capacity(delays[0].max(delays[1]) + 1),
            smoothing,
            smooth: 0.0,
            waiting: None,
            tail: delays[0].max(delays[1]),
        }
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
        self.smooth += (sample - self.smooth) * self.smoothing;
        self.past.push_front(self.smooth);
        self.past.truncate(self.delays[0].max(self.delays[1]) + 1);
        let ear = |side: usize| {
            self.past.get(self.delays[side]).copied().unwrap_or(0.0) * self.gains[side]
        };
        let (left, right) = (ear(0), ear(1));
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
}
