//! Loop points for music: which part of a track repeats, where that comes
//! from, and the source that plays it without a seam.
//!
//! A looping track plays from the top once, then repeats the section between
//! its loop start and loop end forever. The section is found, first match wins:
//!
//! 1. **A settings file beside the track**, `<track>.audio.json` (so
//!    `theme.ogg.audio.json`), with `loop_start` / `loop_end` in seconds. The
//!    editor writes this; it is plain enough to write by hand.
//! 2. **Loop points stored in the audio file**: a WAV `smpl` chunk (what most
//!    music software writes on export) or the OGG `LOOPSTART` / `LOOPLENGTH`
//!    (or `LOOPEND`) comment convention. Both count in sample frames.
//! 3. **The default**: loop from [`DEFAULT_LOOP_START_FRACTION`] of the way
//!    in to the end, with silence trimmed off the end.
//!
//! [`LoopingSource`] plays it. It decodes as it goes and keeps only the loop
//! section in memory, recording it on the first pass and replaying it after,
//! so starting a track never stalls on a whole-file decode. The last few
//! milliseconds before the loop end are blended into the audio that leads up
//! to the loop start, so the jump back never clicks.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rodio::{Decoder, Source};
use serde::{Deserialize, Serialize};

/// Where a track with no loop points of its own starts repeating, as a
/// fraction of its length.
pub const DEFAULT_LOOP_START_FRACTION: f64 = 0.5;

/// How long the seam blend is.
pub(crate) const SEAM_SECS: f64 = 0.010;

/// Below this (of i16 full scale) counts as silence when trimming a track's
/// end. About -60 dB.
const SILENCE_THRESHOLD: i16 = 33;

/// The settings file beside a track. Times are seconds from the start of the
/// file; a missing `loop_end` means the end of the track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LoopSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_end: Option<f64>,
}

/// `theme.ogg` → `theme.ogg.audio.json`.
pub fn settings_path(audio: &Path) -> PathBuf {
    let mut name = audio.as_os_str().to_owned();
    name.push(".audio.json");
    PathBuf::from(name)
}

/// The settings file for `audio`, if there is one and it parses. One that
/// does not parse is logged and ignored, so a typo never silences a track.
pub fn read_settings(audio: &Path) -> Option<LoopSettings> {
    let path = settings_path(audio);
    let text = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str(&text) {
        Ok(settings) => Some(settings),
        Err(error) => {
            log::warn!("{} is not valid loop settings: {error}", path.display());
            None
        }
    }
}

pub fn write_settings(audio: &Path, settings: &LoopSettings) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    std::fs::write(settings_path(audio), text + "\n")
}

/// Loop points stored inside the audio file, in sample frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddedLoop {
    pub start_frame: u64,
    /// Exclusive. `None` loops to the end of the track.
    pub end_frame: Option<u64>,
}

/// Loop points stored in a WAV `smpl` chunk or OGG comments, if any.
pub fn embedded_loop(bytes: &[u8]) -> Option<EmbeddedLoop> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        wav_smpl_loop(bytes)
    } else if bytes.starts_with(b"OggS") {
        ogg_comment_loop(bytes)
    } else {
        None
    }
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn wav_smpl_loop(bytes: &[u8]) -> Option<EmbeddedLoop> {
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = le_u32(bytes, at + 4)? as usize;
        let body = at + 8;
        if id == b"smpl" {
            // 36 bytes of sampler header, then 24 bytes per loop.
            if le_u32(bytes, body + 28)? == 0 {
                return None;
            }
            let first = body + 36;
            let start = le_u32(bytes, first + 8)?;
            let end = le_u32(bytes, first + 12)?; // inclusive
            return Some(EmbeddedLoop {
                start_frame: u64::from(start),
                end_frame: Some(u64::from(end) + 1),
            });
        }
        at = body + size + (size & 1);
    }
    None
}

fn ogg_comment_loop(bytes: &[u8]) -> Option<EmbeddedLoop> {
    // The comment header sits in the first pages; it is plain text, so a
    // search is enough and works for Vorbis and Opus alike.
    let head = &bytes[..bytes.len().min(256 * 1024)];
    let start = ogg_comment_number(head, b"LOOPSTART=")?;
    let end = ogg_comment_number(head, b"LOOPEND=").or_else(|| {
        ogg_comment_number(head, b"LOOPLENGTH=").map(|length| start + length)
    });
    Some(EmbeddedLoop {
        start_frame: start,
        end_frame: end,
    })
}

fn ogg_comment_number(bytes: &[u8], key: &[u8]) -> Option<u64> {
    let at = bytes
        .windows(key.len())
        .position(|window| window.eq_ignore_ascii_case(key))?
        + key.len();
    let digits: Vec<u8> = bytes[at..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .copied()
        .collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// The track's length in sample frames, read without decoding it, or `None`
/// for a format this cannot measure cheaply.
pub fn length_frames(bytes: &[u8]) -> Option<u64> {
    if bytes.starts_with(b"RIFF") {
        let decoder = Decoder::new(Cursor::new(bytes.to_vec())).ok()?;
        let duration = decoder.total_duration()?;
        return Some((duration.as_secs_f64() * f64::from(decoder.sample_rate())).round() as u64);
    }
    if bytes.starts_with(b"OggS") {
        // The last page's granule position is the stream's length in frames.
        let last = bytes.windows(4).rposition(|w| w == b"OggS")?;
        let granule = i64::from_le_bytes(bytes.get(last + 6..last + 14)?.try_into().ok()?);
        return u64::try_from(granule).ok();
    }
    mp3_length_frames(bytes)
}

fn mp3_length_frames(bytes: &[u8]) -> Option<u64> {
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let format_options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut probed = symphonia::default::get_probe()
        .format(&Hint::new(), stream, &format_options, &MetadataOptions::default())
        .ok()?;
    let track = probed.format.default_track()?;
    if let Some(frames) = track.codec_params.n_frames {
        return Some(frames);
    }
    // No length in the header: count the packets. This reads frame headers
    // only; nothing is decoded.
    let track_id = track.id;
    let mut frames = 0u64;
    while let Ok(packet) = probed.format.next_packet() {
        if packet.track_id() == track_id {
            frames += packet.dur;
        }
    }
    (frames > 0).then_some(frames)
}

/// The loop section in seconds, resolved from settings, embedded points or
/// the default. Used by tools that show where a track will loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LoopOrigin {
    SettingsFile,
    Embedded,
    Default,
}

/// Where a track's loop starts and ends, in sample frames, before the source
/// knows the track's sample rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LoopStart {
    Seconds(f64),
    Frame(u64),
    /// A fraction of the track's length; resolved once the length is known.
    Fraction(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LoopEnd {
    Seconds(f64),
    Frame(u64),
    /// The end of the track, less trailing silence.
    TrackEnd,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LoopPlan {
    pub start: LoopStart,
    pub end: LoopEnd,
    pub origin: LoopOrigin,
}

impl LoopPlan {
    /// Settings file first, then the file's own points, then the default.
    /// A settings file may give just one end; the other falls through.
    pub(crate) fn resolve(
        settings: Option<&LoopSettings>,
        embedded: Option<&EmbeddedLoop>,
        length_frames: Option<u64>,
    ) -> Self {
        let from_settings = settings.filter(|s| s.loop_start.is_some() || s.loop_end.is_some());
        let origin = match (from_settings, embedded) {
            (Some(_), _) => LoopOrigin::SettingsFile,
            (None, Some(_)) => LoopOrigin::Embedded,
            (None, None) => LoopOrigin::Default,
        };
        let default_start = match length_frames {
            Some(frames) => {
                LoopStart::Frame((frames as f64 * DEFAULT_LOOP_START_FRACTION) as u64)
            }
            None => LoopStart::Fraction(DEFAULT_LOOP_START_FRACTION),
        };
        let start = from_settings
            .and_then(|s| s.loop_start)
            .map(LoopStart::Seconds)
            .or_else(|| embedded.map(|e| LoopStart::Frame(e.start_frame)))
            .unwrap_or(default_start);
        let end = from_settings
            .and_then(|s| s.loop_end)
            .map(LoopEnd::Seconds)
            .or_else(|| embedded.and_then(|e| e.end_frame).map(LoopEnd::Frame))
            .unwrap_or(LoopEnd::TrackEnd);
        Self { start, end, origin }
    }
}

/// Plays a source's first pass in full up to the loop end, then repeats the
/// loop section forever. See the module doc.
pub(crate) struct LoopingSource<S: Source<Item = i16>> {
    inner: Option<S>,
    channels: u16,
    sample_rate: u32,
    /// Interleaved samples taken from `inner` so far.
    pos: u64,
    /// Loop start, in interleaved samples. `None` until a fractional start
    /// can be resolved, which is when the track has ended.
    start: Option<u64>,
    start_fraction: f64,
    /// Loop end, in interleaved samples. `None` is the end of the track.
    end: Option<u64>,
    /// Where `recorded` begins, in interleaved samples.
    record_from: u64,
    recorded: Vec<i16>,
    /// Seam blend length, in interleaved samples.
    seam: u64,
    /// The finished loop, blend included, once the first pass is over.
    loop_buf: Vec<i16>,
    replay_at: usize,
}

impl<S: Source<Item = i16>> LoopingSource<S> {
    pub(crate) fn new(inner: S, plan: LoopPlan) -> Self {
        let channels = inner.channels().max(1);
        let sample_rate = inner.sample_rate().max(1);
        let ch = u64::from(channels);
        let frames_at = |seconds: f64| (seconds.max(0.0) * f64::from(sample_rate)).round() as u64;
        let (start, start_fraction) = match plan.start {
            LoopStart::Seconds(s) => (Some(frames_at(s) * ch), 0.0),
            LoopStart::Frame(f) => (Some(f * ch), 0.0),
            LoopStart::Fraction(f) => (None, f.clamp(0.0, 0.99)),
        };
        let end = match plan.end {
            LoopEnd::Seconds(s) => Some(frames_at(s) * ch),
            LoopEnd::Frame(f) => Some(f * ch),
            LoopEnd::TrackEnd => None,
        };
        let seam = (SEAM_SECS * f64::from(sample_rate)).round() as u64 * ch;
        // An end at or before the start is a broken setting: loop to the
        // track's end instead of playing nothing.
        let end = match (start, end) {
            (Some(s), Some(e)) if e <= s + 2 * seam => None,
            _ => end,
        };
        let record_from = start.map_or(0, |s| s.saturating_sub(seam));
        Self {
            inner: Some(inner),
            channels,
            sample_rate,
            pos: 0,
            start,
            start_fraction,
            end,
            record_from,
            recorded: Vec::new(),
            seam,
            loop_buf: Vec::new(),
            replay_at: 0,
        }
    }

    /// The pre-start sample the seam blends towards, `i` samples into the
    /// blend.
    fn pre_start_sample(&self, start: u64, i: u64) -> Option<i16> {
        let at = (start.checked_sub(self.seam)? + i).checked_sub(self.record_from)?;
        self.recorded.get(at as usize).copied()
    }

    /// The first pass is over: build the loop from what was recorded.
    fn finish_first_pass(&mut self) {
        self.inner = None;
        let ch = u64::from(self.channels);
        if self.end.is_none() {
            // Trim trailing silence, to a whole frame.
            let keep = self
                .recorded
                .iter()
                .rposition(|s| s.unsigned_abs() > SILENCE_THRESHOLD as u16)
                .map_or(0, |i| i + 1);
            let keep = keep.div_ceil(ch as usize) * ch as usize;
            self.recorded.truncate(keep.min(self.recorded.len()));
        }
        let recorded_end = self.record_from + self.recorded.len() as u64;
        let start = self.start.unwrap_or_else(|| {
            let frames = recorded_end / ch;
            (frames as f64 * self.start_fraction) as u64 * ch
        });
        let end = self.end.unwrap_or(recorded_end).min(recorded_end);
        // A start past the audio there is: loop the whole recording.
        let start = if start + 2 * self.seam >= end {
            self.record_from + self.seam.min(self.recorded.len() as u64)
        } else {
            start
        };
        let lo = (start - self.record_from) as usize;
        let hi = (end - self.record_from) as usize;
        let mut buf = self.recorded[lo..hi].to_vec();
        let seam = self.seam.min(buf.len() as u64 / 2).min(start - self.record_from);
        let blend_from = buf.len() - seam as usize;
        for i in 0..seam {
            let pre = self.recorded[lo - seam as usize + i as usize];
            let at = blend_from + i as usize;
            buf[at] = blend_samples(buf[at], pre, i, seam);
        }
        self.loop_buf = buf;
        self.recorded = Vec::new();
    }
}

impl<S: Source<Item = i16>> Iterator for LoopingSource<S> {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if self.inner.is_some() {
            let at_end = self.end.is_some_and(|end| self.pos >= end);
            let sample = if at_end { None } else { self.inner.as_mut()?.next() };
            match sample {
                Some(raw) => {
                    if self.pos >= self.record_from {
                        self.recorded.push(raw);
                    }
                    let mut out = raw;
                    // The first pass blends into the seam too, so the first
                    // jump back sounds like every later one.
                    if let (Some(start), Some(end)) = (self.start, self.end) {
                        if self.pos + self.seam >= end && self.pos < end {
                            let i = self.pos + self.seam - end;
                            if let Some(pre) = self.pre_start_sample(start, i) {
                                out = blend_samples(raw, pre, i, self.seam);
                            }
                        }
                    }
                    self.pos += 1;
                    return Some(out);
                }
                None => self.finish_first_pass(),
            }
        }
        if self.loop_buf.is_empty() {
            return None;
        }
        let sample = self.loop_buf[self.replay_at];
        self.replay_at = (self.replay_at + 1) % self.loop_buf.len();
        Some(sample)
    }
}

impl<S: Source<Item = i16>> Source for LoopingSource<S> {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// A whole track decoded to interleaved 16-bit samples. For tools: a game
/// never needs this, since [`LoopingSource`] decodes as it plays.
#[derive(Debug, Clone)]
pub struct Pcm {
    pub channels: u16,
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    pub fn duration_secs(&self) -> f64 {
        self.frames() as f64 / f64::from(self.sample_rate.max(1))
    }
}

/// Decode a whole WAV, OGG, FLAC or MP3 file.
pub fn decode_pcm(bytes: &[u8]) -> Result<Pcm, String> {
    let decoder = Decoder::new(Cursor::new(bytes.to_vec())).map_err(|e| e.to_string())?;
    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    Ok(Pcm {
        channels,
        sample_rate,
        samples: decoder.collect(),
    })
}

/// Where `audio` will loop, in seconds, and why — for tools that show it.
/// `pcm` is the decoded track (its length settles the default).
pub fn resolved_loop_secs(audio: &Path, bytes: &[u8], pcm: &Pcm) -> (f64, f64, LoopOrigin) {
    let settings = read_settings(audio);
    let embedded = embedded_loop(bytes);
    let plan = LoopPlan::resolve(settings.as_ref(), embedded.as_ref(), Some(pcm.frames() as u64));
    let rate = f64::from(pcm.sample_rate.max(1));
    let end = match plan.end {
        LoopEnd::Seconds(s) => s,
        LoopEnd::Frame(f) => f as f64 / rate,
        LoopEnd::TrackEnd => trimmed_end_frames(pcm) as f64 / rate,
    };
    let start = match plan.start {
        LoopStart::Seconds(s) => s,
        LoopStart::Frame(f) => f as f64 / rate,
        LoopStart::Fraction(f) => end * f,
    };
    (start, end, plan.origin)
}

/// The frame just after the last one that is not silence.
pub fn trimmed_end_frames(pcm: &Pcm) -> usize {
    let ch = usize::from(pcm.channels.max(1));
    pcm.samples
        .iter()
        .rposition(|s| s.unsigned_abs() > SILENCE_THRESHOLD as u16)
        .map_or(0, |i| i / ch + 1)
}

/// Run a track through [`LoopingSource`] for `secs` seconds, exactly as a game
/// would hear it. `settings` stands in for the settings file, so a tool can
/// preview loop points before saving them.
pub fn render_looped(bytes: &[u8], settings: Option<&LoopSettings>, secs: f64) -> Result<Pcm, String> {
    let decoder = Decoder::new(Cursor::new(bytes.to_vec())).map_err(|e| e.to_string())?;
    let embedded = embedded_loop(bytes);
    let plan = LoopPlan::resolve(settings, embedded.as_ref(), length_frames(bytes));
    let source = LoopingSource::new(decoder, plan);
    let channels = source.channels();
    let sample_rate = source.sample_rate();
    let count = (secs.max(0.0) * f64::from(sample_rate)) as usize * usize::from(channels);
    Ok(Pcm {
        channels,
        sample_rate,
        samples: source.take(count).collect(),
    })
}

/// The jump from loop end back to loop start, as the game plays it: `lead`
/// seconds up to the end (seam blend included), then `tail` seconds from the
/// start. For auditioning loop points; a long `lead` plays from before the
/// loop start, the way the track's first pass does.
pub fn seam_audition(pcm: &Pcm, start_secs: f64, end_secs: f64, lead: f64, tail: f64) -> Vec<i16> {
    let ch = usize::from(pcm.channels.max(1));
    let rate = f64::from(pcm.sample_rate.max(1));
    let frame = |secs: f64| ((secs.max(0.0) * rate).round() as usize).min(pcm.frames());
    let (start, end) = (frame(start_secs), frame(end_secs));
    if end <= start {
        return Vec::new();
    }
    let seam = ((SEAM_SECS * rate).round() as usize).min(start).min((end - start) / 2);
    let lead_from = end.saturating_sub(frame(lead));
    let tail_to = (start + frame(tail)).min(end);
    let mut out = pcm.samples[lead_from * ch..end * ch].to_vec();
    let blend_from = out.len() - seam * ch;
    for i in 0..seam * ch {
        let pre = pcm.samples[(start - seam) * ch + i];
        let at = blend_from + i;
        out[at] = blend_samples(out[at], pre, i as u64, (seam * ch) as u64);
    }
    out.extend_from_slice(&pcm.samples[start * ch..tail_to * ch]);
    out
}

fn blend_samples(a: i16, b: i16, i: u64, n: u64) -> i16 {
    let t = (i as f32 + 0.5) / n as f32;
    (f32::from(a) * (1.0 - t) + f32::from(b) * t).round() as i16
}
