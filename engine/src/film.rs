//! Films a headless 3D run: every frame drawn, with the sound the game would
//! have played, as one video.
//!
//! Set `RENGINE_FILM` to the video to write, for example `match.mp4`. Needs
//! `ffmpeg` on the PATH. Headless time moves one fixed step a frame, so the
//! film is smooth however long each frame takes to draw. Pair it with
//! `RENGINE_PLAY_SCRIPT` to press the keys.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::assets::{FILM_CHANNELS, FILM_SAMPLE_RATE};

pub(crate) fn wanted() -> Option<PathBuf> {
    std::env::var_os("RENGINE_FILM").map(PathBuf::from)
}

pub(crate) struct Film {
    path: PathBuf,
    frame_rate: f64,
    pictures: Option<(Child, (u32, u32))>,
    sound: BufWriter<File>,
    frames: u64,
    samples: u64,
}

impl Film {
    pub fn new(path: PathBuf, frame_dt: f32) -> io::Result<Self> {
        if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(folder)?;
        }
        let mut sound = BufWriter::new(File::create(part(&path, "wav"))?);
        sound.write_all(&wav_header(0))?;
        Ok(Self {
            path,
            frame_rate: 1.0 / f64::from(frame_dt),
            pictures: None,
            sound,
            frames: 0,
            samples: 0,
        })
    }

    pub fn add_picture(&mut self, rgba: &[u8], width: u32, height: u32) -> io::Result<()> {
        if self.pictures.is_none() {
            let child = ffmpeg()
                .args(["-f", "rawvideo", "-pix_fmt", "rgba"])
                .args(["-s", &format!("{width}x{height}")])
                .args(["-r", &format!("{:.4}", self.frame_rate), "-i", "-"])
                // Most players only take even sizes and this pixel format.
                .args(["-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2"])
                .args(["-c:v", "libx264", "-preset", "medium", "-crf", "19", "-pix_fmt", "yuv420p"])
                .arg(part(&self.path, "video.mp4"))
                .stdin(Stdio::piped())
                .spawn()?;
            self.pictures = Some((child, (width, height)));
        }
        let (child, size) = self.pictures.as_mut().expect("just started");
        if *size != (width, height) {
            return Err(io::Error::other("the window changed size while filming"));
        }
        child.stdin.as_mut().expect("piped").write_all(rgba)?;
        self.frames += 1;
        Ok(())
    }

    /// How many samples, over all channels, the frames so far still lack.
    pub fn samples_due(&self) -> usize {
        let wanted = self.frames as f64 / self.frame_rate * f64::from(FILM_SAMPLE_RATE);
        (wanted as u64 * u64::from(FILM_CHANNELS)).saturating_sub(self.samples) as usize
    }

    pub fn add_sound(&mut self, samples: &[f32]) -> io::Result<()> {
        for sample in samples {
            let loud = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            self.sound.write_all(&loud.to_le_bytes())?;
        }
        self.samples += samples.len() as u64;
        Ok(())
    }

    /// Joins picture and sound, and deletes the separate parts.
    pub fn finish(mut self) -> io::Result<()> {
        self.sound.seek(SeekFrom::Start(0))?;
        self.sound.write_all(&wav_header(self.samples as u32 * 2))?;
        self.sound.flush()?;
        let Some((mut child, _)) = self.pictures.take() else {
            return Err(io::Error::other("no frame was drawn"));
        };
        drop(child.stdin.take());
        check(child.wait()?)?;
        let (video, sound) = (part(&self.path, "video.mp4"), part(&self.path, "wav"));
        let joined = ffmpeg()
            .arg("-i")
            .arg(&video)
            .arg("-i")
            .arg(&sound)
            .args(["-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
            .arg(&self.path)
            .status()?;
        check(joined)?;
        std::fs::remove_file(video)?;
        std::fs::remove_file(sound)
    }
}

fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-y", "-hide_banner", "-loglevel", "error"]);
    command
}

fn check(status: std::process::ExitStatus) -> io::Result<()> {
    match status.success() {
        true => Ok(()),
        false => Err(io::Error::other(format!("ffmpeg failed: {status}"))),
    }
}

fn part(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(extension)
}

/// 16-bit PCM.
fn wav_header(bytes: u32) -> Vec<u8> {
    let frame = FILM_CHANNELS * 2;
    let mut header = Vec::with_capacity(44);
    header.extend(b"RIFF");
    header.extend((36 + bytes).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(FILM_CHANNELS.to_le_bytes());
    header.extend(FILM_SAMPLE_RATE.to_le_bytes());
    header.extend((FILM_SAMPLE_RATE * u32::from(frame)).to_le_bytes());
    header.extend(frame.to_le_bytes());
    header.extend(16u16.to_le_bytes());
    header.extend(b"data");
    header.extend(bytes.to_le_bytes());
    header
}
