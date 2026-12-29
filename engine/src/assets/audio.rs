use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rodio::dynamic_mixer::{self, DynamicMixer, DynamicMixerController};
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

use crate::assets::audio_loop::{self, EmbeddedLoop, LoopPlan, LoopSettings, LoopingSource};
use crate::assets::placed_sound::{PlacedSound, PlacedSource, Steer};
use crate::assets::AssetError;
use crate::math::tween::Easing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioBus {
    Music,
    Effects,
    Ui,
    Ambient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AudioId(pub(crate) usize);

#[derive(Debug, Clone)]
pub struct AudioClip {
    pub id: AudioId,
    pub path: PathBuf,
}

struct AudioData {
    bytes: Arc<[u8]>,
    /// The `<clip>.audio.json` beside the file, read at load and on change.
    loop_settings: Option<LoopSettings>,
    settings_modified: Option<SystemTime>,
    /// Read from the bytes the first time the clip plays as music.
    embedded_loop: OnceCell<Option<EmbeddedLoop>>,
    length_frames: OnceCell<Option<u64>>,
}

impl AudioData {
    fn new(path: &Path, bytes: Arc<[u8]>) -> Self {
        Self {
            bytes,
            loop_settings: audio_loop::read_settings(path),
            settings_modified: file_modified_time(&audio_loop::settings_path(path)).ok(),
            embedded_loop: OnceCell::new(),
            length_frames: OnceCell::new(),
        }
    }

    fn loop_plan(&self) -> LoopPlan {
        let embedded = self
            .embedded_loop
            .get_or_init(|| audio_loop::embedded_loop(&self.bytes));
        let settings = self.loop_settings.as_ref();
        // The length only matters for the default start; skip the probe when
        // the start is set.
        let needs_length = settings.and_then(|s| s.loop_start).is_none() && embedded.is_none();
        let length = if needs_length {
            *self
                .length_frames
                .get_or_init(|| audio_loop::length_frames(&self.bytes))
        } else {
            None
        };
        LoopPlan::resolve(settings, embedded.as_ref(), length)
    }

    /// A bed's loop: as `loop_plan`, but with no loop start set it loops the
    /// whole file instead of music's second half. It starts one seam in, so
    /// the jump back still blends into the file's opening.
    fn bed_plan(&self) -> LoopPlan {
        let embedded = self
            .embedded_loop
            .get_or_init(|| audio_loop::embedded_loop(&self.bytes));
        let settings = self.loop_settings.as_ref();
        let mut plan = LoopPlan::resolve(settings, embedded.as_ref(), Some(0));
        if settings.and_then(|s| s.loop_start).is_none() && embedded.is_none() {
            plan.start = audio_loop::LoopStart::Seconds(audio_loop::SEAM_SECS);
        }
        plan
    }
}

/// A sound playing on a loop until it is stopped: an engine bed, a crowd,
/// rain. Returned by [`AudioSystem::play_loop_on_bus`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoopId(u64);

struct ActiveLoop {
    id: LoopId,
    active: ActiveSink,
    /// A volume change in progress.
    fade: Option<ActiveFade>,
    /// Stop once `fade` reaches its end (a fade-out).
    stopping: bool,
    /// Set for a loop heard from somewhere.
    steer: Option<Arc<Steer>>,
}

struct ActiveSink {
    bus: AudioBus,
    sink: Sink,
    base_volume: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum FadeTarget {
    MusicVolume,
    BusVolume(AudioBus),
    BusDuck(AudioBus),
    MasterVolume,
    /// A loop's own fade, kept on the loop rather than in `fades`.
    LoopVolume(LoopId),
}

struct ActiveFade {
    target: FadeTarget,
    from: f32,
    to: f32,
    elapsed: f32,
    duration: f32,
    easing: Easing,
}

/// A music track on its way out: fading to silence, then stopped. There can
/// be several at once, so a crossfade that starts while another is still
/// running fades the older track out instead of cutting it dead.
struct OutgoingMusic {
    active: ActiveSink,
    fade: ActiveFade,
}

impl ActiveFade {
    fn progress(&self) -> f32 {
        (self.elapsed / self.duration).clamp(0.0, 1.0)
    }

    fn value(&self) -> f32 {
        let t = self.easing.apply(self.progress());
        self.from + (self.to - self.from) * t
    }

    fn is_finished(&self) -> bool {
        self.elapsed >= self.duration
    }
}

pub(crate) struct AudioSystem {
    _stream: Option<OutputStream>,
    handle: Option<OutputStreamHandle>,
    clips: Vec<AudioData>,
    cache: HashMap<PathBuf, AudioClip>,
    timestamps: HashMap<PathBuf, SystemTime>,
    master_volume: Cell<f32>,
    bus_volumes: RefCell<HashMap<AudioBus, f32>>,
    /// Per-bus duck level, multiplied on top of the bus volume. Missing = 1.0.
    bus_ducks: RefCell<HashMap<AudioBus, f32>>,
    active_sinks: RefCell<Vec<ActiveSink>>,
    music_sink: RefCell<Option<ActiveSink>>,
    outgoing_music: RefCell<Vec<OutgoingMusic>>,
    fades: RefCell<Vec<ActiveFade>>,
    loops: RefCell<Vec<ActiveLoop>>,
    next_loop: Cell<u64>,
    silent: bool,
    allow_headless_noop: bool,
    recorder: Option<Recorder>,
}

pub(crate) const FILM_CHANNELS: u16 = 2;
pub(crate) const FILM_SAMPLE_RATE: u32 = 48_000;

/// Takes the place of the speakers, for a run that is being filmed.
struct Recorder {
    input: Arc<DynamicMixerController<f32>>,
    output: RefCell<DynamicMixer<f32>>,
}

impl AudioSystem {
    pub fn new(headless: bool) -> Self {
        let (stream, handle) = match OutputStream::try_default() {
            Ok((stream, handle)) => (Some(stream), Some(handle)),
            Err(error) => {
                log::warn!("Audio output unavailable: {error}");
                (None, None)
            }
        };
        Self {
            _stream: stream,
            handle,
            clips: Vec::new(),
            cache: HashMap::new(),
            timestamps: HashMap::new(),
            master_volume: Cell::new(if headless { 0.0 } else { 1.0 }),
            bus_volumes: RefCell::new(default_bus_volumes()),
            bus_ducks: RefCell::new(HashMap::new()),
            active_sinks: RefCell::new(Vec::new()),
            music_sink: RefCell::new(None),
            outgoing_music: RefCell::new(Vec::new()),
            fades: RefCell::new(Vec::new()),
            loops: RefCell::new(Vec::new()),
            next_loop: Cell::new(0),
            silent: headless,
            allow_headless_noop: headless,
            recorder: None,
        }
    }

    /// Mixes everything for [`Self::record`] and plays nothing out loud.
    pub fn recording() -> Self {
        let (input, output) = dynamic_mixer::mixer(FILM_CHANNELS, FILM_SAMPLE_RATE);
        Self {
            _stream: None,
            handle: None,
            master_volume: Cell::new(1.0),
            silent: false,
            allow_headless_noop: false,
            recorder: Some(Recorder {
                input,
                output: RefCell::new(output),
            }),
            ..Self::new(true)
        }
    }

    /// The next `count` samples of the mix, channels taking turns.
    pub fn record(&self, count: usize) -> Vec<f32> {
        let Some(recorder) = &self.recorder else {
            return Vec::new();
        };
        let mut output = recorder.output.borrow_mut();
        // The mixer says it is over whenever nothing is playing.
        (0..count).map(|_| output.next().unwrap_or(0.0)).collect()
    }

    pub fn register_clip(&mut self, path: PathBuf, bytes: Arc<[u8]>) -> AudioClip {
        if let Some(existing) = self.cache.get(&path) {
            return existing.clone();
        }

        let clip = AudioClip {
            id: AudioId(self.clips.len()),
            path: path.clone(),
        };
        self.clips.push(AudioData::new(&path, bytes));
        self.cache.insert(path.clone(), clip.clone());
        if let Ok(modified) = file_modified_time(&path) {
            self.timestamps.insert(path, modified);
        }
        clip
    }

    /// Look up a registered clip by its path key. Used by the engine's
    /// `bundled_audio` so a game (which only ever holds `&Engine`) can resolve
    /// synthesised/in-memory clips by name without owning the handle itself.
    pub fn get_clip(&self, path: &str) -> Option<&AudioClip> {
        self.cache.get(Path::new(path))
    }

    pub fn unload_clip<P: AsRef<Path>>(&mut self, path: P) {
        let path = path.as_ref();
        let clip = self.cache.remove(path);
        self.timestamps.remove(path);
        if let Some(clip) = clip {
            if let Some(slot) = self.clips.get_mut(clip.id.0) {
                slot.bytes = Arc::<[u8]>::from(&[][..]);
            }
        }
    }

    pub fn play(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.play_on_bus(AudioBus::Effects, clip, 1.0)
    }

    pub fn play_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
    ) -> Result<(), AssetError> {
        self.play_on_bus_at_speed(bus, clip, volume, 1.0)
    }

    /// [`Self::play_on_bus`] at `speed` times its rate, which moves its pitch
    /// with it: 2.0 is an octave up and twice as fast. For a sound that should
    /// vary each time it plays (a pass-by, footsteps). Clamped to 0.25..=4.
    pub fn play_on_bus_at_speed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        speed: f32,
    ) -> Result<(), AssetError> {
        self.cleanup_sinks();
        if self.handle.is_none() && self.allow_headless_noop {
            self.decode_clip(clip)?;
            return Ok(());
        }
        let sink = self.new_sink(&clip.path)?;
        sink.set_volume(self.final_volume(bus, volume));
        let speed = if speed.is_finite() { speed.clamp(0.25, 4.0) } else { 1.0 };
        if speed != 1.0 {
            sink.set_speed(speed);
        }
        let source = self.decode_clip(clip)?;
        sink.append(source);
        self.active_sinks.borrow_mut().push(ActiveSink {
            bus,
            sink,
            base_volume: volume.max(0.0),
        });
        Ok(())
    }

    /// Play `clip` once from a direction, as [`PlacedSound`] describes it. The
    /// clip is mixed down to one channel first.
    pub fn play_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<(), AssetError> {
        self.cleanup_sinks();
        let source = self.decode_clip(clip)?;
        if self.handle.is_none() && self.allow_headless_noop {
            return Ok(());
        }
        let sink = self.new_sink(&clip.path)?;
        sink.set_volume(self.final_volume(bus, sound.volume));
        if sound.speed.is_finite() && sound.speed != 1.0 {
            sink.set_speed(sound.speed.clamp(0.25, 4.0));
        }
        sink.append(PlacedSource::new(source.convert_samples::<f32>(), sound));
        self.active_sinks.borrow_mut().push(ActiveSink {
            bus,
            sink,
            base_volume: sound.volume.max(0.0),
        });
        Ok(())
    }

    /// Play decoded samples once, for tools that build their own audio (the
    /// editor's loop audition).
    pub fn play_samples_on_bus(
        &self,
        bus: AudioBus,
        channels: u16,
        sample_rate: u32,
        samples: Vec<i16>,
        volume: f32,
    ) -> Result<(), AssetError> {
        self.cleanup_sinks();
        let path = Path::new("<samples>");
        if self.handle.is_none() && self.allow_headless_noop {
            return Ok(());
        }
        let sink = self.new_sink(path)?;
        sink.set_volume(self.final_volume(bus, volume));
        sink.append(rodio::buffer::SamplesBuffer::new(channels.max(1), sample_rate.max(1), samples));
        self.active_sinks.borrow_mut().push(ActiveSink {
            bus,
            sink,
            base_volume: volume.max(0.0),
        });
        Ok(())
    }

    pub fn play_music(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.play_music_with_volume(clip, 1.0)
    }

    pub fn play_music_with_volume(&self, clip: &AudioClip, volume: f32) -> Result<(), AssetError> {
        self.stop_music();

        if self.handle.is_none() && self.allow_headless_noop {
            self.decode_clip(clip)?;
            return Ok(());
        }

        let sink = self.new_sink(&clip.path)?;
        sink.set_volume(self.final_volume(AudioBus::Music, volume));
        sink.append(self.looping_source(clip)?);
        sink.play();
        *self.music_sink.borrow_mut() = Some(ActiveSink {
            bus: AudioBus::Music,
            sink,
            base_volume: volume.max(0.0),
        });
        Ok(())
    }

    /// Stop all music at once: the current track and any still fading out.
    pub fn stop_music(&self) {
        self.stop_current_music();
        for outgoing in self.outgoing_music.borrow_mut().drain(..) {
            outgoing.active.sink.stop();
        }
    }

    /// Stop the current track only. Tracks already fading out finish fading.
    fn stop_current_music(&self) {
        self.cancel_fades_for(FadeTarget::MusicVolume);
        if let Some(active) = self.music_sink.borrow_mut().take() {
            active.sink.stop();
        }
    }

    /// Move the current track to the fading-out list. A silent one just stops.
    fn retire_current_music(&self, duration: f32, easing: Easing) {
        self.cancel_fades_for(FadeTarget::MusicVolume);
        let Some(active) = self.music_sink.borrow_mut().take() else {
            return;
        };
        if active.base_volume <= 0.0 {
            active.sink.stop();
            return;
        }
        let from = active.base_volume;
        self.outgoing_music.borrow_mut().push(OutgoingMusic {
            active,
            fade: ActiveFade {
                target: FadeTarget::MusicVolume,
                from,
                to: 0.0,
                elapsed: 0.0,
                duration: duration.max(0.001),
                easing,
            },
        });
    }

    pub fn pause_music(&self) {
        if let Some(active) = self.music_sink.borrow().as_ref() {
            active.sink.pause();
        }
        for outgoing in self.outgoing_music.borrow().iter() {
            outgoing.active.sink.pause();
        }
    }

    pub fn resume_music(&self) {
        if let Some(active) = self.music_sink.borrow().as_ref() {
            active.sink.play();
        }
        for outgoing in self.outgoing_music.borrow().iter() {
            outgoing.active.sink.play();
        }
    }

    /// Start `clip` looping on `bus`, fading up to `volume` over
    /// `fade_in` seconds (0 starts at full volume). The whole file loops
    /// unless it carries loop points (a `.audio.json` beside it, or points
    /// embedded in the file), with the seam blended so the jump never clicks.
    pub fn play_loop_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        fade_in: f32,
    ) -> Result<LoopId, AssetError> {
        let id = LoopId(self.next_loop.get());
        self.next_loop.set(id.0 + 1);
        if self.handle.is_none() && self.allow_headless_noop {
            self.decode_clip(clip)?;
            return Ok(id);
        }
        let plan = self
            .clips
            .get(clip.id.0)
            .ok_or_else(|| AssetError::audio_message(&clip.path, "invalid audio clip handle"))?
            .bed_plan();
        let sink = self.new_sink(&clip.path)?;
        let target = volume.max(0.0);
        let start = if fade_in > 0.0 { 0.0 } else { target };
        sink.set_volume(self.final_volume(bus, start));
        sink.append(LoopingSource::new(self.decode_clip(clip)?, plan));
        sink.play();
        self.loops.borrow_mut().push(ActiveLoop {
            id,
            active: ActiveSink {
                bus,
                sink,
                base_volume: start,
            },
            fade: (fade_in > 0.0).then(|| ActiveFade {
                target: FadeTarget::LoopVolume(id),
                from: 0.0,
                to: target,
                elapsed: 0.0,
                duration: fade_in,
                easing: Easing::OutQuad,
            }),
            stopping: false,
            steer: None,
        });
        Ok(id)
    }

    /// Loop `clip` from a direction until stopped. Call [`Self::move_loop`]
    /// every frame to carry it along with whatever makes the sound.
    pub fn play_loop_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<LoopId, AssetError> {
        let id = LoopId(self.next_loop.get());
        self.next_loop.set(id.0 + 1);
        let source = self.decode_clip(clip)?;
        if self.handle.is_none() && self.allow_headless_noop {
            return Ok(id);
        }
        let plan = self.clips[clip.id.0].bed_plan();
        let sink = self.new_sink(&clip.path)?;
        let steer = Steer::new(sound);
        let looping = LoopingSource::new(source, plan).convert_samples::<f32>();
        sink.append(PlacedSource::steered(looping, steer.clone()));
        self.loops.borrow_mut().push(ActiveLoop {
            id,
            active: ActiveSink {
                bus,
                sink,
                base_volume: 0.0,
            },
            fade: None,
            stopping: false,
            steer: Some(steer),
        });
        self.move_loop(id, sound);
        Ok(id)
    }

    /// Change where a loop from [`Self::play_loop_placed`] is heard from, and
    /// its volume and speed. A loop that is fading out keeps its fade.
    pub fn move_loop(&self, id: LoopId, sound: &PlacedSound) {
        let mut loops = self.loops.borrow_mut();
        let Some(looped) = loops.iter_mut().find(|l| l.id == id) else {
            return;
        };
        if let Some(steer) = &looped.steer {
            steer.set(sound);
        }
        if sound.speed.is_finite() {
            looped.active.sink.set_speed(sound.speed.clamp(0.25, 4.0));
        }
        if !looped.stopping {
            looped.fade = None;
            looped.active.base_volume = sound.volume.max(0.0);
            let volume = self.final_volume(looped.active.bus, looped.active.base_volume);
            looped.active.sink.set_volume(volume);
        }
    }

    /// Move a loop's volume to `volume` over `duration` seconds. Nothing
    /// happens for a loop that is stopping or stopped.
    pub fn set_loop_volume(&self, id: LoopId, volume: f32, duration: f32, easing: Easing) {
        let mut loops = self.loops.borrow_mut();
        let Some(looped) = loops.iter_mut().find(|l| l.id == id && !l.stopping) else {
            return;
        };
        if duration <= 0.0 {
            looped.fade = None;
            looped.active.base_volume = volume.max(0.0);
            let final_vol = self.final_volume(looped.active.bus, looped.active.base_volume);
            looped.active.sink.set_volume(final_vol);
        } else {
            looped.fade = Some(ActiveFade {
                target: FadeTarget::LoopVolume(id),
                from: looped.active.base_volume,
                to: volume.max(0.0),
                elapsed: 0.0,
                duration,
                easing,
            });
        }
    }

    /// Fade a loop out over `fade_out` seconds, then stop it (0 stops it at
    /// once).
    pub fn stop_loop(&self, id: LoopId, fade_out: f32, easing: Easing) {
        let mut loops = self.loops.borrow_mut();
        if fade_out <= 0.0 {
            loops.retain(|l| {
                if l.id == id {
                    l.active.sink.stop();
                }
                l.id != id
            });
            return;
        }
        if let Some(looped) = loops.iter_mut().find(|l| l.id == id) {
            looped.fade = Some(ActiveFade {
                target: FadeTarget::LoopVolume(id),
                from: looped.active.base_volume,
                to: 0.0,
                elapsed: 0.0,
                duration: fade_out,
                easing,
            });
            looped.stopping = true;
        }
    }

    /// Whether a loop is still playing (fading out counts).
    pub fn loop_playing(&self, id: LoopId) -> bool {
        self.loops.borrow().iter().any(|l| l.id == id)
    }

    pub fn stop_bus(&self, bus: AudioBus) {
        // Music also stops one-shot samples played on the Music bus.
        if bus == AudioBus::Music {
            self.stop_music();
        }

        let mut sinks = self.active_sinks.borrow_mut();
        for active in sinks.iter() {
            if active.bus == bus {
                active.sink.stop();
            }
        }
        sinks.retain(|active| active.bus != bus && !active.sink.empty());
        drop(sinks);
        self.loops.borrow_mut().retain(|l| {
            if l.active.bus == bus {
                l.active.sink.stop();
            }
            l.active.bus != bus
        });
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.master_volume
            .set(if self.silent { 0.0 } else { volume.max(0.0) });
        self.refresh_sink_volumes();
    }

    pub fn master_volume(&self) -> f32 {
        self.master_volume.get()
    }

    pub fn set_bus_volume(&self, bus: AudioBus, volume: f32) {
        self.bus_volumes.borrow_mut().insert(bus, volume.max(0.0));
        self.refresh_sink_volumes();
    }

    pub fn bus_volume(&self, bus: AudioBus) -> f32 {
        *self.bus_volumes.borrow().get(&bus).unwrap_or(&1.0)
    }

    pub fn bus_duck(&self, bus: AudioBus) -> f32 {
        *self.bus_ducks.borrow().get(&bus).unwrap_or(&1.0)
    }

    /// Fade a bus's duck level to `level`. 1.0 is not ducked.
    pub fn duck_bus(&self, bus: AudioBus, level: f32, duration: f32, easing: Easing) {
        self.cancel_fades_for(FadeTarget::BusDuck(bus));
        self.fades.borrow_mut().push(ActiveFade {
            target: FadeTarget::BusDuck(bus),
            from: self.bus_duck(bus),
            to: level.max(0.0),
            elapsed: 0.0,
            duration: duration.max(0.001),
            easing,
        });
    }

    /// Bus volume times its duck: everything on the bus is scaled by this.
    fn bus_gain(&self, bus: AudioBus) -> f32 {
        self.bus_volume(bus) * self.bus_duck(bus)
    }

    pub fn fade_in_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.fade_in_music_with_volume(clip, 1.0, duration, easing)
    }

    pub fn fade_in_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        // Cut the current track, but let tracks already fading out finish.
        self.stop_current_music();
        self.start_music_from_silence(clip, volume, duration, easing)
    }

    /// Start `clip` looping at zero and fade it up to `volume`.
    fn start_music_from_silence(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        if self.handle.is_none() && self.allow_headless_noop {
            self.decode_clip(clip)?;
            return Ok(());
        }

        let sink = self.new_sink(&clip.path)?;
        sink.set_volume(0.0);
        sink.append(self.looping_source(clip)?);
        sink.play();
        *self.music_sink.borrow_mut() = Some(ActiveSink {
            bus: AudioBus::Music,
            sink,
            base_volume: 0.0,
        });

        self.fades.borrow_mut().push(ActiveFade {
            target: FadeTarget::MusicVolume,
            from: 0.0,
            to: volume.max(0.0),
            elapsed: 0.0,
            duration: duration.max(0.001),
            easing,
        });
        Ok(())
    }

    pub fn fade_out_music(&self, duration: f32, easing: Easing) {
        self.retire_current_music(duration, easing);
    }

    pub fn crossfade_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.crossfade_music_with_volume(clip, 1.0, duration, easing)
    }

    pub fn crossfade_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        // The current track joins any already fading out; none is cut.
        self.retire_current_music(duration, easing);
        self.start_music_from_silence(clip, volume, duration, easing)
    }

    pub fn fade_bus_volume(&self, bus: AudioBus, target: f32, duration: f32, easing: Easing) {
        self.cancel_fades_for(FadeTarget::BusVolume(bus));
        let current = self.bus_volume(bus);
        self.fades.borrow_mut().push(ActiveFade {
            target: FadeTarget::BusVolume(bus),
            from: current,
            to: target.max(0.0),
            elapsed: 0.0,
            duration: duration.max(0.001),
            easing,
        });
    }

    pub fn fade_master_volume(&self, target: f32, duration: f32, easing: Easing) {
        self.cancel_fades_for(FadeTarget::MasterVolume);
        let current = self.master_volume();
        self.fades.borrow_mut().push(ActiveFade {
            target: FadeTarget::MasterVolume,
            from: current,
            to: target.max(0.0),
            elapsed: 0.0,
            duration: duration.max(0.001),
            easing,
        });
    }

    pub fn is_fading(&self) -> bool {
        !self.fades.borrow().is_empty() || !self.outgoing_music.borrow().is_empty()
    }

    pub fn update(&self, dt: f32) {
        let mut fades = self.fades.borrow_mut();
        let mut needs_volume_refresh = false;

        for fade in fades.iter_mut() {
            fade.elapsed += dt;
            let value = fade.value();

            match fade.target {
                FadeTarget::MusicVolume => {
                    if let Some(active) = self.music_sink.borrow_mut().as_mut() {
                        active.base_volume = value;
                        let final_vol = self.final_volume(AudioBus::Music, value);
                        active.sink.set_volume(final_vol);
                    }
                }
                FadeTarget::BusVolume(bus) => {
                    self.bus_volumes.borrow_mut().insert(bus, value);
                    needs_volume_refresh = true;
                }
                FadeTarget::BusDuck(bus) => {
                    self.bus_ducks.borrow_mut().insert(bus, value);
                    needs_volume_refresh = true;
                }
                FadeTarget::MasterVolume => {
                    self.master_volume
                        .set(if self.silent { 0.0 } else { value });
                    needs_volume_refresh = true;
                }
                // Loop fades live on the loop itself, never in `fades`.
                FadeTarget::LoopVolume(_) => {}
            }
        }
        fades.retain(|f| !f.is_finished());
        drop(fades);

        // Fading-out tracks run on their own clocks and stop at silence.
        let mut outgoing = self.outgoing_music.borrow_mut();
        for track in outgoing.iter_mut() {
            track.fade.elapsed += dt;
            track.active.base_volume = track.fade.value();
            let final_vol = self.final_volume(AudioBus::Music, track.active.base_volume);
            track.active.sink.set_volume(final_vol);
        }
        outgoing.retain(|track| {
            let done = track.fade.is_finished();
            if done {
                track.active.sink.stop();
            }
            !done
        });
        drop(outgoing);

        let mut loops = self.loops.borrow_mut();
        for looped in loops.iter_mut() {
            if let Some(fade) = looped.fade.as_mut() {
                fade.elapsed += dt;
                looped.active.base_volume = fade.value();
                let final_vol = self.final_volume(looped.active.bus, looped.active.base_volume);
                looped.active.sink.set_volume(final_vol);
                if fade.is_finished() {
                    looped.fade = None;
                }
            }
        }
        loops.retain(|looped| {
            let done = looped.stopping && looped.fade.is_none();
            if done {
                looped.active.sink.stop();
            }
            !done
        });
        drop(loops);

        if needs_volume_refresh {
            self.refresh_sink_volumes();
        }
    }

    fn cancel_fades_for(&self, target: FadeTarget) {
        self.fades.borrow_mut().retain(|f| f.target != target);
    }

    pub fn reload_changed(&mut self) -> Vec<Result<PathBuf, AssetError>> {
        let watched: Vec<(PathBuf, AudioClip)> = self
            .cache
            .iter()
            .map(|(path, clip)| (path.clone(), clip.clone()))
            .collect();
        let mut results = Vec::new();

        for (path, clip) in watched {
            // The loop settings file: picked up on the clip's next play.
            if let Some(slot) = self.clips.get_mut(clip.id.0) {
                let settings_modified = file_modified_time(&audio_loop::settings_path(&path)).ok();
                if settings_modified != slot.settings_modified {
                    slot.settings_modified = settings_modified;
                    slot.loop_settings = audio_loop::read_settings(&path);
                    results.push(Ok(audio_loop::settings_path(&path)));
                }
            }
            let Ok(modified) = file_modified_time(&path) else {
                continue;
            };
            let changed = self
                .timestamps
                .get(&path)
                .map(|known| modified > *known)
                .unwrap_or(true);
            if !changed {
                continue;
            }

            match fs::read(&path) {
                Ok(bytes) => {
                    if let Some(slot) = self.clips.get_mut(clip.id.0) {
                        slot.bytes = Arc::from(bytes.into_boxed_slice());
                        slot.embedded_loop = OnceCell::new();
                        slot.length_frames = OnceCell::new();
                        self.timestamps.insert(path.clone(), modified);
                        results.push(Ok(path));
                    } else {
                        results.push(Err(AssetError::audio_message(
                            &clip.path,
                            "invalid audio clip handle during reload",
                        )));
                    }
                }
                Err(source) => results.push(Err(AssetError::Io { path, source })),
            }
        }

        results
    }

    fn cleanup_sinks(&self) {
        self.active_sinks
            .borrow_mut()
            .retain(|active| !active.sink.empty());
    }

    fn refresh_sink_volumes(&self) {
        self.cleanup_sinks();
        let apply = |active: &ActiveSink| {
            active
                .sink
                .set_volume(self.final_volume(active.bus, active.base_volume));
        };

        if let Some(active) = self.music_sink.borrow().as_ref() {
            apply(active);
        }
        for outgoing in self.outgoing_music.borrow().iter() {
            apply(&outgoing.active);
        }
        for active in self.active_sinks.borrow().iter() {
            apply(active);
        }
        for looped in self.loops.borrow().iter() {
            apply(&looped.active);
        }
    }

    fn final_volume(&self, bus: AudioBus, volume: f32) -> f32 {
        if self.silent {
            return 0.0;
        }
        self.master_volume() * self.bus_gain(bus) * volume.max(0.0)
    }

    fn new_sink(&self, path: &Path) -> Result<Sink, AssetError> {
        if let Some(recorder) = &self.recorder {
            let (sink, sound) = Sink::new_idle();
            recorder.input.add(sound);
            return Ok(sink);
        }
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| AssetError::audio_message(path, "no audio output device available"))?;
        Sink::try_new(handle).map_err(|error| AssetError::audio_message(path, error.to_string()))
    }

    /// A music clip as a source that plays once, then repeats its loop
    /// section. See `audio_loop`.
    fn looping_source(
        &self,
        clip: &AudioClip,
    ) -> Result<LoopingSource<Decoder<Cursor<Vec<u8>>>>, AssetError> {
        let plan = self
            .clips
            .get(clip.id.0)
            .ok_or_else(|| AssetError::audio_message(&clip.path, "invalid audio clip handle"))?
            .loop_plan();
        Ok(LoopingSource::new(self.decode_clip(clip)?, plan))
    }

    fn decode_clip(&self, clip: &AudioClip) -> Result<Decoder<Cursor<Vec<u8>>>, AssetError> {
        let bytes = self
            .clips
            .get(clip.id.0)
            .ok_or_else(|| AssetError::audio_message(&clip.path, "invalid audio clip handle"))?
            .bytes
            .to_vec();
        Decoder::new(Cursor::new(bytes))
            .map_err(|error| AssetError::audio_message(&clip.path, error.to_string()))
    }
}

fn default_bus_volumes() -> HashMap<AudioBus, f32> {
    HashMap::from([
        (AudioBus::Music, 1.0),
        (AudioBus::Effects, 1.0),
        (AudioBus::Ui, 1.0),
        (AudioBus::Ambient, 1.0),
    ])
}

fn file_modified_time(path: &Path) -> Result<SystemTime, std::io::Error> {
    fs::metadata(path)?.modified()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::AudioSystem;

    #[test]
    fn unload_clip_clears_cached_audio_bytes() {
        let mut audio = AudioSystem::new(true);
        let path = PathBuf::from("ui-click.wav");
        let clip = audio.register_clip(path.clone(), Arc::<[u8]>::from(&[1u8, 2, 3][..]));

        assert_eq!(audio.cache.len(), 1);
        assert_eq!(audio.clips[clip.id.0].bytes.len(), 3);

        audio.unload_clip(&path);

        assert!(audio.cache.is_empty());
        assert!(audio.clips[clip.id.0].bytes.is_empty());
    }

    #[test]
    fn a_recording_holds_what_was_played() {
        use super::{AudioBus, FILM_SAMPLE_RATE};
        let mut audio = AudioSystem::recording();
        let mut wav = b"RIFF\x00\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00".to_vec();
        wav.extend(FILM_SAMPLE_RATE.to_le_bytes());
        wav.extend((FILM_SAMPLE_RATE * 2).to_le_bytes());
        wav.extend(b"\x02\x00\x10\x00data");
        wav.extend(9600u32.to_le_bytes());
        wav.extend(16000i16.to_le_bytes().repeat(4800));
        let clip = audio.register_clip(PathBuf::from("tone.wav"), Arc::from(wav.as_slice()));

        assert!(audio.record(1600).iter().all(|sample| *sample == 0.0));
        audio.play_on_bus(AudioBus::Ui, &clip, 0.5).unwrap();
        let loudest = audio.record(9600).into_iter().fold(0.0, f32::max);
        assert!((0.1..0.5).contains(&loudest), "{loudest}");
        audio.record(48_000);
        assert!(audio.record(1600).iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn get_clip_resolves_a_registered_bundle_by_path() {
        let mut audio = AudioSystem::new(true);
        let path = PathBuf::from("sfx/confirm.wav");
        let bytes: Vec<u8> = vec![0u8; 64];
        let _ = audio.register_clip(path.clone(), Arc::from(bytes.as_slice()));

        assert!(audio.get_clip("sfx/confirm.wav").is_some());
        assert!(audio.get_clip("sfx/missing.wav").is_none());
    }
}
