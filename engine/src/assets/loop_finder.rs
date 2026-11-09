//! Suggest loop points for a music track: two places where the music sounds
//! alike, on the beat, far enough apart to make a loop worth hearing.
//!
//! 1. A coarse spectrum of the track (mono, ~11 kHz, 32 bands) and an onset
//!    curve from it.
//! 2. The tempo, from the onset curve's autocorrelation, and a beat grid.
//! 3. One spectrum per beat. Every pair of beats is scored by how alike the
//!    music is for `CONTEXT_BEATS` either side of each: a loop that jumps
//!    between them carries on the way the track would have.
//! 4. The best few, spread out, are shifted by up to a hop so the waveforms
//!    line up sample for sample at the jump.
//!
//! It assumes a steady tempo, which most game music has. On a track without
//! one the beat grid is arbitrary and the scores say so: they come out low.

use super::audio_loop::{trimmed_end_frames, Pcm};

/// A suggested loop, in seconds, with how alike the two ends sound (about
/// 0 to 1; above ~0.8 usually loops cleanly).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopCandidate {
    pub start_secs: f64,
    pub end_secs: f64,
    pub score: f32,
    pub bpm: f32,
}

const ANALYSIS_RATE: u32 = 11_025;
const WINDOW: usize = 1024;
const HOP: usize = 256;
const BANDS: usize = 32;
/// Beats compared either side of each end of a loop: two bars of 4/4.
const CONTEXT_BEATS: usize = 8;
/// The shortest loop worth suggesting, in seconds, and as a share of the track.
const MIN_LOOP_SECS: f64 = 15.0;
const MIN_LOOP_SHARE: f64 = 0.25;

/// Up to `count` loops for `pcm`, best first. Empty for a track too short or
/// too quiet to analyse.
pub fn suggest_loops(pcm: &Pcm, count: usize) -> Vec<LoopCandidate> {
    let mono = mono_f32(pcm);
    let (signal, rate) = downsample(&mono, pcm.sample_rate);
    let end_frame = trimmed_end_frames(pcm);
    let end_secs = end_frame as f64 / f64::from(pcm.sample_rate.max(1));
    let features = spectrum_frames(&signal);
    if features.len() < 64 {
        return Vec::new();
    }
    let onset = onset_curve(&features);
    let frame_secs = HOP as f64 / f64::from(rate);
    let period = beat_period(&onset, frame_secs);
    let beats = beat_grid(&onset, period);
    let beat_secs = |beat: usize| beats[beat] as f64 * frame_secs;
    let beat_features = per_beat(&features, &beats);
    let n = beat_features.len();
    if n < 4 * CONTEXT_BEATS {
        return Vec::new();
    }
    let sim = similarity(&beat_features);

    let min_loop = MIN_LOOP_SECS.max(end_secs * MIN_LOOP_SHARE);
    let mut scored = Vec::new();
    for i in CONTEXT_BEATS..n - CONTEXT_BEATS {
        for j in i + 1..n - CONTEXT_BEATS {
            if beat_secs(j) > end_secs {
                break;
            }
            let length = beat_secs(j) - beat_secs(i);
            if length < min_loop {
                continue;
            }
            let mut score = 0.0;
            for k in 0..=2 * CONTEXT_BEATS {
                score += sim[(i + k - CONTEXT_BEATS) * n + (j + k - CONTEXT_BEATS)];
            }
            score /= (2 * CONTEXT_BEATS + 1) as f32;
            // Ranking only: whole bars loop better than stray beats, and a
            // longer loop repeats less audibly.
            let mut rank = score;
            if (j - i) % 4 != 0 {
                rank -= 0.05;
            }
            rank += 0.05 * (length / end_secs) as f32;
            scored.push((rank, score, i, j));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    // Keep the best few that are not near-copies of each other.
    let mut picked: Vec<(f32, f32, usize, usize)> = Vec::new();
    for candidate in scored {
        if picked.len() == count {
            break;
        }
        let (_, _, i, j) = candidate;
        let distinct = picked
            .iter()
            .all(|&(_, _, pi, pj)| i.abs_diff(pi) > 4 || j.abs_diff(pj) > 4);
        if distinct {
            picked.push(candidate);
        }
    }

    let bpm = (60.0 / (period * frame_secs)) as f32;
    let src_rate = f64::from(pcm.sample_rate.max(1));
    picked
        .into_iter()
        .map(|(_, score, i, j)| {
            let start = (beat_secs(i) * src_rate) as usize;
            let end = (beat_secs(j) * src_rate) as usize;
            let start = align_start(&mono, start, end, (HOP as u32 * pcm.sample_rate / rate) as usize);
            LoopCandidate {
                start_secs: start as f64 / src_rate,
                end_secs: end as f64 / src_rate,
                score: score.clamp(0.0, 1.0),
                bpm,
            }
        })
        .collect()
}

fn mono_f32(pcm: &Pcm) -> Vec<f32> {
    let ch = usize::from(pcm.channels.max(1));
    pcm.samples
        .chunks_exact(ch)
        .map(|frame| frame.iter().map(|&s| f32::from(s)).sum::<f32>() / (ch as f32 * 32768.0))
        .collect()
}

/// Average down to about [`ANALYSIS_RATE`]. Returns the signal and its rate.
fn downsample(mono: &[f32], rate: u32) -> (Vec<f32>, u32) {
    let factor = (rate / ANALYSIS_RATE).max(1) as usize;
    let out = mono
        .chunks(factor)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect();
    (out, rate / factor as u32)
}

/// Log band energies per hop.
fn spectrum_frames(signal: &[f32]) -> Vec<[f32; BANDS]> {
    let window: Vec<f32> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos())
        .collect();
    // Log-spaced band edges over the FFT bins, from ~60 Hz up.
    let bins = WINDOW / 2;
    let edges: Vec<usize> = (0..=BANDS)
        .map(|b| {
            let lo = 6.0_f32; // bin 6 ≈ 65 Hz at 11 kHz / 1024
            let t = b as f32 / BANDS as f32;
            ((lo * (bins as f32 / lo).powf(t)) as usize).clamp(1, bins)
        })
        .collect();
    let mut re = vec![0.0f32; WINDOW];
    let mut im = vec![0.0f32; WINDOW];
    let mut frames = Vec::new();
    let mut at = 0;
    while at + WINDOW <= signal.len() {
        for i in 0..WINDOW {
            re[i] = signal[at + i] * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut bands = [0.0f32; BANDS];
        for (b, band) in bands.iter_mut().enumerate() {
            let (lo, hi) = (edges[b], edges[b + 1].max(edges[b] + 1));
            let energy: f32 = (lo..hi).map(|k| re[k] * re[k] + im[k] * im[k]).sum();
            *band = (1.0 + energy).ln();
        }
        frames.push(bands);
        at += HOP;
    }
    frames
}

/// In-place radix-2 FFT. `re.len()` must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -std::f32::consts::TAU / len as f32;
        let (w_re, w_im) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut c_re, mut c_im) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let t_re = re[b] * c_re - im[b] * c_im;
                let t_im = re[b] * c_im + im[b] * c_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next = c_re * w_re - c_im * w_im;
                c_im = c_re * w_im + c_im * w_re;
                c_re = next;
            }
        }
        len <<= 1;
    }
}

/// How much louder each hop got, summed over bands.
fn onset_curve(frames: &[[f32; BANDS]]) -> Vec<f32> {
    let mut onset = vec![0.0];
    for pair in frames.windows(2) {
        onset.push(
            pair[1]
                .iter()
                .zip(pair[0].iter())
                .map(|(now, before)| (now - before).max(0.0))
                .sum(),
        );
    }
    let mean = onset.iter().sum::<f32>() / onset.len() as f32;
    onset.iter().map(|o| o - mean).collect()
}

/// The beat period in hops, from the onset curve's autocorrelation between
/// 60 and 180 BPM, leaning towards 120 so a half- or double-time reading
/// loses to the likelier one.
fn beat_period(onset: &[f32], frame_secs: f64) -> f64 {
    let lag_for = |bpm: f64| 60.0 / bpm / frame_secs;
    let (lo, hi) = (lag_for(180.0) as usize, lag_for(60.0).ceil() as usize);
    let mut best = (f32::MIN, lag_for(120.0));
    for lag in lo.max(1)..=hi.min(onset.len() / 2) {
        let corr: f32 = onset.iter().zip(&onset[lag..]).map(|(a, b)| a * b).sum::<f32>()
            / (onset.len() - lag) as f32;
        let bpm = 60.0 / (lag as f64 * frame_secs);
        let prior = (-0.5 * ((bpm / 120.0).log2() / 0.6).powi(2)).exp() as f32;
        let weighted = corr * prior;
        if weighted > best.0 {
            best = (weighted, lag as f64);
        }
    }
    // Refine to a fraction of a hop: over a whole track, a whole-hop period
    // drifts off the beat.
    let lag = best.1;
    let mut fine = (f32::MIN, lag);
    for step in -10..=10 {
        let candidate = lag + step as f64 * 0.05;
        let score = grid_strength(onset, candidate, best_phase(onset, candidate));
        if score > fine.0 {
            fine = (score, candidate);
        }
    }
    fine.1
}

fn grid_strength(onset: &[f32], period: f64, phase: f64) -> f32 {
    let mut sum = 0.0;
    let mut t = phase;
    while (t as usize) < onset.len() {
        sum += onset[t.round() as usize % onset.len()];
        t += period;
    }
    sum
}

fn best_phase(onset: &[f32], period: f64) -> f64 {
    let steps = (period.ceil() as usize).max(1);
    (0..steps)
        .map(|p| p as f64)
        .max_by(|a, b| grid_strength(onset, period, *a).total_cmp(&grid_strength(onset, period, *b)))
        .unwrap_or(0.0)
}

/// Beat positions, in hops.
fn beat_grid(onset: &[f32], period: f64) -> Vec<usize> {
    let mut beats = Vec::new();
    let mut t = best_phase(onset, period);
    while (t.round() as usize) < onset.len() {
        beats.push(t.round() as usize);
        t += period;
    }
    beats
}

/// The mean spectrum over each beat, centred on the track's mean and scaled
/// to unit length, so a dot product is a cosine similarity.
fn per_beat(frames: &[[f32; BANDS]], beats: &[usize]) -> Vec<[f32; BANDS]> {
    let mut out: Vec<[f32; BANDS]> = beats
        .windows(2)
        .map(|w| {
            let span = &frames[w[0]..w[1].min(frames.len())];
            let mut mean = [0.0f32; BANDS];
            for frame in span {
                for (m, v) in mean.iter_mut().zip(frame) {
                    *m += v / span.len().max(1) as f32;
                }
            }
            mean
        })
        .collect();
    let mut global = [0.0f32; BANDS];
    for beat in &out {
        for (g, v) in global.iter_mut().zip(beat) {
            *g += v / out.len() as f32;
        }
    }
    for beat in &mut out {
        for (v, g) in beat.iter_mut().zip(&global) {
            *v -= g;
        }
        let norm = beat.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        for v in beat.iter_mut() {
            *v /= norm;
        }
    }
    out
}

/// Cosine similarity of every pair of beats, row-major.
fn similarity(beats: &[[f32; BANDS]]) -> Vec<f32> {
    let n = beats.len();
    let mut sim = vec![0.0f32; n * n];
    for i in 0..n {
        for j in i..n {
            let dot: f32 = beats[i].iter().zip(&beats[j]).map(|(a, b)| a * b).sum();
            sim[i * n + j] = dot;
            sim[j * n + i] = dot;
        }
    }
    sim
}

/// Nudge the loop start by up to `reach` samples so the audio after it lines
/// up with the audio after the loop end: the jump then lands mid-waveform
/// where the old position would have been.
fn align_start(mono: &[f32], start: usize, end: usize, reach: usize) -> usize {
    const SPAN: usize = 2048;
    if end + SPAN > mono.len() || start < reach || start + reach + SPAN > mono.len() {
        return start;
    }
    let target = &mono[end..end + SPAN];
    let target_energy = target.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
    let mut best = (f32::MIN, start);
    for candidate in start - reach..=start + reach {
        let probe = &mono[candidate..candidate + SPAN];
        let dot: f32 = probe.iter().zip(target).map(|(a, b)| a * b).sum();
        let energy = probe.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        let corr = dot / (energy * target_energy);
        if corr > best.0 {
            best = (corr, candidate);
        }
    }
    best.1
}
