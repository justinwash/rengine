//! The Audio tab: a track's waveform and its loop points.
//!
//! Selecting an audio file in the Files panel opens it here. The loop section
//! is shaded between two markers: drag them, or take one of the engine's
//! suggestions, then hear the jump before saving. Save writes the
//! `<track>.audio.json` settings file the engine reads (see
//! `rengine::audio_loop`).
//!
//! Decoding and suggesting both run on worker threads, so a long track never
//! stalls the editor.

use super::*;
use rengine::audio_loop::{self, LoopOrigin, LoopSettings, Pcm};
use rengine::loop_finder::{self, LoopCandidate};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

/// Frames per entry in the waveform's peak table.
const PEAK_FRAMES: usize = 256;
/// The "Hear seam" clip: seconds before the loop end, then after the start.
const SEAM_LEAD_SECS: f64 = 4.0;
const SEAM_TAIL_SECS: f64 = 4.0;
/// How long Play carries on after it jumps back to the loop start.
const PLAY_AFTER_JUMP_SECS: f64 = 20.0;
/// How close (px) a press must be to a marker to grab it.
const MARKER_GRAB_PX: f32 = 7.0;
const SUGGESTION_COUNT: usize = 5;
/// The narrowest view the wheel zooms to, in seconds.
const MIN_VIEW_SECS: f64 = 0.05;

pub(crate) fn is_audio_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("wav" | "ogg" | "mp3" | "flac")
    )
}

/// A decoded track and its waveform.
pub(crate) struct AudioTrack {
    pcm: Arc<Pcm>,
    /// (min, max) of the mono mix per [`PEAK_FRAMES`] frames, in -1..1.
    peaks: Vec<(f32, f32)>,
    duration: f64,
}

struct Loaded {
    track: AudioTrack,
    loop_start: f64,
    loop_end: f64,
    origin: LoopOrigin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Start,
    End,
}

/// What is playing: track-time spans, in order, from when it started.
struct Playback {
    started: f64,
    spans: Vec<(f64, f64)>,
}

impl Playback {
    /// The track time under the playhead, or `None` once it has finished.
    fn position(&self, clock: f64) -> Option<f64> {
        let mut elapsed = clock - self.started;
        for &(from, length) in &self.spans {
            if elapsed < length {
                return Some(from + elapsed);
            }
            elapsed -= length;
        }
        None
    }
}

pub(crate) struct AudioEditorState {
    path: PathBuf,
    loading: Option<Receiver<Result<Loaded, String>>>,
    track: Option<AudioTrack>,
    error: Option<String>,
    loop_start: f64,
    loop_end: f64,
    origin: LoopOrigin,
    /// The loop as last loaded or saved, to show unsaved changes.
    saved: (f64, f64),
    /// Where Play starts, set by clicking the waveform.
    cursor: f64,
    /// The visible span of the track, in seconds.
    view: (f64, f64),
    dragging: Option<Marker>,
    playback: Option<Playback>,
    /// The editor's own clock, for the playhead.
    clock: f64,
    suggesting: Option<Receiver<Vec<LoopCandidate>>>,
    suggestions: Vec<LoopCandidate>,
}

impl AudioEditorState {
    fn open(path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let worker_path = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(load_track(&worker_path));
        });
        Self {
            path,
            loading: Some(rx),
            track: None,
            error: None,
            loop_start: 0.0,
            loop_end: 0.0,
            origin: LoopOrigin::Default,
            saved: (0.0, 0.0),
            cursor: 0.0,
            view: (0.0, 1.0),
            dragging: None,
            playback: None,
            clock: 0.0,
            suggesting: None,
            suggestions: Vec::new(),
        }
    }

    fn dirty(&self) -> bool {
        (self.loop_start, self.loop_end) != self.saved
    }

    fn time_at(&self, wave: PanelRect, x: f32) -> f64 {
        let t = f64::from(((x - wave.x) / wave.w.max(1.0)).clamp(0.0, 1.0));
        self.view.0 + t * (self.view.1 - self.view.0)
    }

    fn x_at(&self, wave: PanelRect, time: f64) -> f32 {
        let t = (time - self.view.0) / (self.view.1 - self.view.0).max(1e-9);
        wave.x + t as f32 * wave.w
    }
}

fn load_track(path: &Path) -> Result<Loaded, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let pcm = audio_loop::decode_pcm(&bytes)?;
    let (loop_start, loop_end, origin) = audio_loop::resolved_loop_secs(path, &bytes, &pcm);
    let peaks = peak_table(&pcm);
    let duration = pcm.duration_secs();
    Ok(Loaded {
        track: AudioTrack {
            pcm: Arc::new(pcm),
            peaks,
            duration,
        },
        loop_start,
        loop_end,
        origin,
    })
}

fn peak_table(pcm: &Pcm) -> Vec<(f32, f32)> {
    let ch = usize::from(pcm.channels.max(1));
    pcm.samples
        .chunks(PEAK_FRAMES * ch)
        .map(|chunk| {
            chunk.chunks(ch).fold((0.0f32, 0.0f32), |(lo, hi), frame| {
                let v = frame.iter().map(|&s| f32::from(s)).sum::<f32>() / (ch as f32 * 32768.0);
                (lo.min(v), hi.max(v))
            })
        })
        .collect()
}

/// (min, max) of the mono mix over frames `from..to`, from the peak table
/// when the span covers whole entries and from the samples when zoomed in.
fn column_peak(track: &AudioTrack, from: usize, to: usize) -> (f32, f32) {
    let to = to.max(from + 1);
    if to - from >= PEAK_FRAMES {
        let (a, b) = (from / PEAK_FRAMES, (to / PEAK_FRAMES).min(track.peaks.len()));
        return track.peaks[a.min(b)..b]
            .iter()
            .fold((0.0, 0.0), |(lo, hi), &(l, h)| (lo.min(l), hi.max(h)));
    }
    let pcm = &track.pcm;
    let ch = usize::from(pcm.channels.max(1));
    let to = to.min(pcm.frames());
    (from.min(to)..to).fold((0.0f32, 0.0f32), |(lo, hi), f| {
        let v = pcm.samples[f * ch..f * ch + ch]
            .iter()
            .map(|&s| f32::from(s))
            .sum::<f32>()
            / (ch as f32 * 32768.0);
        (lo.min(v), hi.max(v))
    })
}

fn format_time(secs: f64) -> String {
    let secs = secs.max(0.0);
    format!("{}:{:06.3}", (secs / 60.0) as u32, secs % 60.0)
}

fn origin_label(origin: LoopOrigin) -> &'static str {
    match origin {
        LoopOrigin::SettingsFile => "from settings file",
        LoopOrigin::Embedded => "from the audio file",
        LoopOrigin::Default => "default",
    }
}

const AUDIO_BUTTONS: [&str; 6] = ["Play", "Seam", "Stop", "Suggest", "Fit", "Save"];

/// The tab's pieces: the button row, the suggestion row and the waveform.
/// The editor's canvas counts y upwards, so the rows hang from `top()`.
pub(crate) struct AudioTabLayout {
    buttons: Vec<(&'static str, PanelRect)>,
    suggestions: Vec<PanelRect>,
    wave: PanelRect,
}

pub(crate) fn audio_tab_layout(content: PanelRect, suggestions: usize) -> AudioTabLayout {
    let row_h = 22.0;
    let mut x = content.x + PANEL_PADDING;
    let y = content.top() - 6.0 - row_h;
    let buttons = AUDIO_BUTTONS
        .iter()
        .map(|&label| {
            // The editor's width estimate runs short for this face.
            let w = button_preferred_width(label).max(label.len() as f32 * 11.0 + 28.0);
            let rect = PanelRect::new(x, y, w, row_h);
            x += w + BUTTON_GAP;
            (label, rect)
        })
        .collect();
    let row2 = y - 6.0 - row_h;
    let mut x = content.x + PANEL_PADDING + 132.0;
    let suggestion_rects = (0..suggestions)
        .map(|_| {
            let rect = PanelRect::new(x, row2, 240.0, row_h);
            x += 240.0 + BUTTON_GAP;
            rect
        })
        .collect();
    let wave_bottom = content.y + 6.0;
    let wave = PanelRect::new(
        content.x + PANEL_PADDING,
        wave_bottom,
        (content.w - PANEL_PADDING * 2.0).max(40.0),
        (row2 - 8.0 - wave_bottom).max(20.0),
    );
    AudioTabLayout {
        buttons,
        suggestions: suggestion_rects,
        wave,
    }
}

impl RengineNativeEditor {
    /// Every frame: open a newly selected audio file, collect finished work
    /// from the workers, follow a marker drag, zoom on the wheel.
    pub(crate) fn update_audio_editor(&mut self, engine: &Engine, layout: &ShellLayout) {
        if let Some(path) = self.selected_project_path.clone() {
            let is_new = self.audio_editor.as_ref().map_or(true, |a| a.path != path);
            if path.is_file() && is_audio_path(&path) && is_new {
                engine.stop_audio_bus(AudioBus::Music);
                self.push_log(format!("Opening audio {}", self.display_path(&path)));
                self.audio_editor = Some(AudioEditorState::open(path));
                self.bottom_tab = BottomTab::Audio;
                self.bottom_scroll = 0.0;
            }
        }
        let Some(audio) = self.audio_editor.as_mut() else {
            return;
        };
        audio.clock += f64::from(engine.dt());

        let mut log = None;
        if let Some(rx) = &audio.loading {
            if let Ok(result) = rx.try_recv() {
                audio.loading = None;
                match result {
                    Ok(loaded) => {
                        audio.view = (0.0, loaded.track.duration.max(MIN_VIEW_SECS));
                        audio.loop_start = loaded.loop_start;
                        audio.loop_end = loaded.loop_end;
                        audio.saved = (loaded.loop_start, loaded.loop_end);
                        audio.origin = loaded.origin;
                        log = Some(format!(
                            "Loaded {:.1}s of audio; loop {} -> {} ({})",
                            loaded.track.duration,
                            format_time(loaded.loop_start),
                            format_time(loaded.loop_end),
                            origin_label(loaded.origin)
                        ));
                        audio.track = Some(loaded.track);
                    }
                    Err(error) => {
                        log = Some(format!("Could not open audio: {error}"));
                        audio.error = Some(error);
                    }
                }
            }
        }
        if let Some(rx) = &audio.suggesting {
            if let Ok(found) = rx.try_recv() {
                audio.suggesting = None;
                log = Some(match found.first() {
                    Some(best) => format!(
                        "Suggested {} loops at {:.1} BPM; best {} -> {} (match {:.3})",
                        found.len(),
                        best.bpm,
                        format_time(best.start_secs),
                        format_time(best.end_secs),
                        best.score
                    ),
                    None => "No loop found: the track is too short or has no steady beat".to_string(),
                });
                audio.suggestions = found;
            }
        }
        if audio
            .playback
            .as_ref()
            .is_some_and(|p| p.position(audio.clock).is_none())
        {
            audio.playback = None;
        }

        let in_tab = layout.bottom_open && self.bottom_tab == BottomTab::Audio;
        if in_tab {
            if let Some(track) = &audio.track {
                let wave = audio_tab_layout(layout.bottom_content, audio.suggestions.len()).wave;
                let mouse = engine.mouse_screen_pos();
                if let Some(marker) = audio.dragging {
                    if engine.input().is_mouse_down(0) {
                        let t = audio.time_at(wave, mouse.x).clamp(0.0, track.duration);
                        match marker {
                            Marker::Start => audio.loop_start = t.min(audio.loop_end - 0.05),
                            Marker::End => audio.loop_end = t.max(audio.loop_start + 0.05),
                        }
                    } else {
                        audio.dragging = None;
                    }
                }
                // The wheel zooms around the pointer.
                let (_, wheel) = engine.input().scroll_delta();
                if wheel != 0.0 && wave.contains(mouse) {
                    let anchor = audio.time_at(wave, mouse.x);
                    let scale = if wheel > 0.0 { 0.8 } else { 1.25 };
                    let span = ((audio.view.1 - audio.view.0) * scale)
                        .clamp(MIN_VIEW_SECS, track.duration.max(MIN_VIEW_SECS));
                    let t = (anchor - audio.view.0) / (audio.view.1 - audio.view.0).max(1e-9);
                    let from = (anchor - t * span).clamp(0.0, (track.duration - span).max(0.0));
                    audio.view = (from, from + span);
                }
            }
        }
        if let Some(line) = log {
            self.push_log(line);
        }
    }

    /// The tab's clicks. Returns whether the click was the tab's.
    pub(crate) fn handle_audio_content_click(
        &mut self,
        engine: &Engine,
        mouse: Vec2,
        layout: &ShellLayout,
    ) -> bool {
        if !layout.bottom_open || self.bottom_tab != BottomTab::Audio {
            return false;
        }
        if !layout.bottom_content.contains(mouse) {
            return false;
        }
        let Some(audio) = self.audio_editor.as_mut() else {
            return true;
        };
        let tab = audio_tab_layout(layout.bottom_content, audio.suggestions.len());
        let mut log = None;

        if let Some((label, _)) = tab.buttons.iter().find(|(_, r)| r.contains(mouse)) {
            let Some(track) = &audio.track else {
                return true;
            };
            let pcm = &track.pcm;
            match *label {
                "Play" => {
                    engine.stop_audio_bus(AudioBus::Music);
                    let (start, end) = (audio.loop_start, audio.loop_end);
                    let from = audio.cursor;
                    let (samples, spans) = if from < end - 0.05 {
                        // Up to the loop end, then the jump, as the game plays it.
                        let tail = PLAY_AFTER_JUMP_SECS.min(end - start);
                        (
                            audio_loop::seam_audition(pcm, start, end, end - from, tail),
                            vec![(from, end - from), (start, tail)],
                        )
                    } else {
                        let ch = usize::from(pcm.channels.max(1));
                        let at = (from * f64::from(pcm.sample_rate)) as usize * ch;
                        (
                            pcm.samples[at.min(pcm.samples.len())..].to_vec(),
                            vec![(from, track.duration - from)],
                        )
                    };
                    let _ = engine.play_samples_on_bus(AudioBus::Music, pcm.channels, pcm.sample_rate, samples, 1.0);
                    audio.playback = Some(Playback {
                        started: audio.clock,
                        spans,
                    });
                }
                "Seam" => {
                    engine.stop_audio_bus(AudioBus::Music);
                    let (start, end) = (audio.loop_start, audio.loop_end);
                    let lead = SEAM_LEAD_SECS.min(end);
                    let tail = SEAM_TAIL_SECS.min(end - start);
                    let samples = audio_loop::seam_audition(pcm, start, end, lead, tail);
                    let _ = engine.play_samples_on_bus(AudioBus::Music, pcm.channels, pcm.sample_rate, samples, 1.0);
                    audio.playback = Some(Playback {
                        started: audio.clock,
                        spans: vec![(end - lead, lead), (start, tail)],
                    });
                }
                "Stop" => {
                    engine.stop_audio_bus(AudioBus::Music);
                    audio.playback = None;
                }
                "Suggest" => {
                    if audio.suggesting.is_none() {
                        let (tx, rx) = mpsc::channel();
                        let pcm = Arc::clone(pcm);
                        std::thread::spawn(move || {
                            let _ = tx.send(loop_finder::suggest_loops(&pcm, SUGGESTION_COUNT));
                        });
                        audio.suggesting = Some(rx);
                        log = Some("Looking for loop points...".to_string());
                    }
                }
                "Fit" => audio.view = (0.0, track.duration.max(MIN_VIEW_SECS)),
                "Save" => {
                    let settings = LoopSettings {
                        loop_start: Some(audio.loop_start),
                        loop_end: Some(audio.loop_end),
                    };
                    log = Some(match audio_loop::write_settings(&audio.path, &settings) {
                        Ok(()) => {
                            audio.saved = (audio.loop_start, audio.loop_end);
                            audio.origin = LoopOrigin::SettingsFile;
                            format!(
                                "Saved loop {} -> {} to {}",
                                format_time(audio.loop_start),
                                format_time(audio.loop_end),
                                audio_loop::settings_path(&audio.path).display()
                            )
                        }
                        Err(error) => format!("Could not save loop settings: {error}"),
                    });
                }
                _ => {}
            }
        } else if let Some(i) = tab.suggestions.iter().position(|r| r.contains(mouse)) {
            if let Some(candidate) = audio.suggestions.get(i) {
                audio.loop_start = candidate.start_secs;
                audio.loop_end = candidate.end_secs;
            }
        } else if tab.wave.contains(mouse) && audio.track.is_some() {
            // A marker if the press is on one; otherwise move the cursor.
            let near = |t: f64| (audio.x_at(tab.wave, t) - mouse.x).abs() <= MARKER_GRAB_PX;
            audio.dragging = if near(audio.loop_end) {
                Some(Marker::End)
            } else if near(audio.loop_start) {
                Some(Marker::Start)
            } else {
                None
            };
            if audio.dragging.is_none() {
                audio.cursor = audio.time_at(tab.wave, mouse.x);
            }
        }
        if let Some(line) = log {
            self.push_log(line);
        }
        true
    }

    pub(crate) fn draw_audio_tab(
        &self,
        canvas: &mut Canvas,
        content: PanelRect,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let steel = Color::from_rgba8(148, 162, 180, 255);
        let Some(audio) = self.audio_editor.as_ref() else {
            draw_list_text(
                content.x + PANEL_PADDING,
                PanelRect::new(content.x, content.y, content.w, LINE_HEIGHT),
                canvas,
                "Select an audio file (wav, ogg, mp3, flac) in the Files panel to set its loop points.",
                12.0,
                steel,
            );
            return;
        };
        let tab = audio_tab_layout(content, audio.suggestions.len());
        let ready = audio.track.is_some();
        for (label, rect) in &tab.buttons {
            let active = match *label {
                "Suggest" => audio.suggesting.is_some(),
                "Save" => audio.dirty(),
                _ => false,
            };
            draw_button(canvas, *rect, label, active, ready, tooltip_targets);
        }

        let name = audio
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let status = match (&audio.track, &audio.error) {
            (_, Some(error)) => format!("{name}: {error}"),
            (None, None) => format!("{name}: decoding..."),
            (Some(track), None) => {
                // A zoomed view says where it is.
                let zoom = if audio.view.1 - audio.view.0 < track.duration - 1e-6 {
                    format!(
                        "  ·  view {}-{}",
                        format_time(audio.view.0),
                        format_time(audio.view.1)
                    )
                } else {
                    String::new()
                };
                format!(
                    "{name}  ·  {}  ·  loop {} -> {}  ({}){zoom}",
                    format_time(track.duration),
                    format_time(audio.loop_start),
                    format_time(audio.loop_end),
                    if audio.dirty() { "unsaved" } else { origin_label(audio.origin) },
                )
            }
        };
        let last = tab.buttons.last().map_or(content.x, |(_, r)| r.right());
        let row1_y = tab.buttons.first().map_or(content.y, |(_, r)| r.y);
        canvas.text(last + 12.0, row1_y + 12.0, &status, 12.0, steel);

        let row2_y = row1_y - 28.0;
        if audio.suggesting.is_some() {
            canvas.text(content.x + PANEL_PADDING, row2_y + 12.0, "Suggesting...", 12.0, steel);
        } else if !audio.suggestions.is_empty() {
            canvas.text(content.x + PANEL_PADDING, row2_y + 12.0, "Suggestions", 12.0, steel);
        }
        for (candidate, rect) in audio.suggestions.iter().zip(&tab.suggestions) {
            let short = |t: f64| format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0);
            let label = format!(
                "{}-{}  {:.2}",
                short(candidate.start_secs),
                short(candidate.end_secs),
                candidate.score
            );
            let active = (candidate.start_secs, candidate.end_secs) == (audio.loop_start, audio.loop_end);
            draw_button(canvas, *rect, &label, active, true, tooltip_targets);
        }

        let wave = tab.wave;
        canvas.rect(wave.x, wave.y, wave.w, wave.h, Color::from_rgba8(22, 28, 36, 255));
        let Some(track) = &audio.track else {
            return;
        };
        let rate = f64::from(track.pcm.sample_rate.max(1));

        // The loop section, behind the waveform.
        let (x0, x1) = (audio.x_at(wave, audio.loop_start), audio.x_at(wave, audio.loop_end));
        let (sx0, sx1) = (x0.max(wave.x), x1.min(wave.right()));
        if sx1 > sx0 {
            canvas.rect(sx0, wave.y, sx1 - sx0, wave.h, Color::from_rgba8(40, 62, 54, 255));
        }

        let mid = wave.y + wave.h * 0.5;
        let half = wave.h * 0.48;
        let wave_color = Color::from_rgba8(120, 170, 210, 255);
        let columns = wave.w.max(1.0) as usize;
        for column in 0..columns {
            let t0 = audio.time_at(wave, wave.x + column as f32);
            let t1 = audio.time_at(wave, wave.x + column as f32 + 1.0);
            let (lo, hi) = column_peak(track, (t0 * rate) as usize, (t1 * rate) as usize);
            let height = ((hi - lo) * half).max(1.0);
            canvas.rect(wave.x + column as f32, mid + lo * half, 1.0, height, wave_color);
        }

        // A line per marker, with a handle at the top to grab. The times are
        // in the status line above.
        let marker = |canvas: &mut Canvas, time: f64, color: Color, handle: bool| {
            let x = audio.x_at(wave, time);
            if x >= wave.x - 1.0 && x <= wave.right() + 1.0 {
                canvas.rect(x - 1.0, wave.y, 2.0, wave.h, color);
                if handle {
                    canvas.rect(x - 5.0, wave.top() - 10.0, 10.0, 10.0, color);
                }
            }
        };
        let cursor_color = Color::from_rgba8(110, 120, 135, 255);
        marker(canvas, audio.cursor, cursor_color, false);
        marker(canvas, audio.loop_start, Color::from_rgba8(120, 210, 140, 255), true);
        marker(canvas, audio.loop_end, Color::from_rgba8(230, 178, 86, 255), true);
        if let Some(position) = audio.playback.as_ref().and_then(|p| p.position(audio.clock)) {
            let x = audio.x_at(wave, position);
            if x >= wave.x && x <= wave.right() {
                canvas.rect(x, wave.y, 1.0, wave.h, Color::from_rgba8(240, 240, 240, 255));
            }
        }
    }
}
