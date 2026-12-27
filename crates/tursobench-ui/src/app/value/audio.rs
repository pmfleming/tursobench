use super::view::{LOAD, View};
use crate::app::App;
use eframe::egui;
use std::{
    io::{Seek as _, Write as _},
    process::{Command, Stdio},
    sync::{Arc, mpsc},
    time::Duration,
};
use tursobench_blob::Kind;

/// Formats the Linux playback backend can open from the value viewer.
pub(super) fn playable(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Named(value) if matches!(value.extension, "wav" | "flac" | "ogg" | "mp3" | "aiff")
    )
}

/// Playback follows an individual value, including its workspace and result revision.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Clip {
    workspace: u64,
    document: u64,
    row: usize,
    col: usize,
    from: (Option<tursobench_core::Ticket>, u64),
}

pub(in crate::app) struct Audio {
    clip: Clip,
    drawn: u64,
    /// Waiting for the viewer to load the bytes until the worker starts.
    run: Option<Run>,
}

impl Audio {
    fn poll(&mut self, view: &mut View, ctx: &egui::Context) -> Result<bool, String> {
        self.drawn = ctx.cumulative_pass_nr();
        if let Some(run) = &self.run {
            return match run.outcome.try_recv() {
                Ok(result) => result.map(|()| false),
                Err(mpsc::TryRecvError::Empty) => Ok(true),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("Audio playback stopped unexpectedly".into())
                }
            };
        }
        if let Some(bytes) = view.whole() {
            let mut command = Command::new("pw-play");
            command.arg("-").stdout(Stdio::null()).stderr(Stdio::null());
            self.run = Some(
                Run::start(command, bytes, ctx.clone())
                    .map_err(|error| format!("Could not start the playback worker: {error}"))?,
            );
        } else if view.expired || view.stalled {
            return Ok(false);
        } else if view.want.is_none() {
            view.want_whole();
        }
        Ok(true)
    }
}

impl App {
    fn audio_clip(&self) -> Option<Clip> {
        let document = &self.database.document;
        let view = document.tools.values.view.as_ref()?;
        Some(Clip {
            workspace: self.database.id,
            document: document.id,
            row: view.row,
            col: view.col,
            from: view.from,
        })
    }

    pub(super) fn value_audio_active(&self) -> bool {
        self.value_audio
            .as_ref()
            .is_some_and(|audio| Some(audio.clip) == self.audio_clip())
    }

    pub(super) fn stop_value_audio(&mut self) {
        if self.value_audio_active() {
            self.value_audio = None;
        }
    }

    pub(in crate::app) fn toggle_value_audio(&mut self, ctx: &egui::Context) {
        let Some(clip) = self.audio_clip() else {
            return;
        };
        if self.value_audio_active() {
            self.value_audio = None;
            return;
        }
        let Some(view) = self.value_view() else {
            return;
        };
        if view.source.len() > LOAD {
            view.message = "Audio playback is limited to 16 MiB · save to file instead".into();
            return;
        }
        if view.whole().is_none() {
            if view.expired || view.source.handle().is_none() {
                view.message = "The audio is no longer held · refresh to read it again".into();
                return;
            }
            // A click can retry a read that failed. The viewer still owns the request.
            view.stalled = false;
        }
        view.message.clear();
        // Replacing a different clip also stops it.
        self.value_audio = Some(Audio {
            clip,
            drawn: ctx.cumulative_pass_nr(),
            run: None,
        });
        self.poll_value_audio(ctx);
    }

    pub(super) fn poll_value_audio(&mut self, ctx: &egui::Context) {
        let Some(clip) = self.audio_clip() else {
            return;
        };
        let Some(audio) = self.value_audio.as_mut().filter(|audio| audio.clip == clip) else {
            return;
        };
        let Some(view) = self.database.document.tools.values.view.as_mut() else {
            return;
        };
        match audio.poll(view, ctx) {
            Ok(true) => {}
            Ok(false) => self.value_audio = None,
            Err(error) => {
                view.message = error;
                self.value_audio = None;
            }
        }
    }

    /// The workspace swaps documents while drawing its tiles. The value that
    /// actually appeared in this pass owns playback, regardless of focus.
    pub(in crate::app) fn stop_hidden_value_audio(&mut self, ctx: &egui::Context) {
        self.value_audio
            .take_if(|audio| audio.drawn != ctx.cumulative_pass_nr());
    }
}

struct Run {
    /// Closing the sender stops the player. The worker reaps it before returning.
    worker: Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>,
    outcome: mpsc::Receiver<Result<(), String>>,
}

impl Run {
    fn start(command: Command, bytes: Arc<[u8]>, ctx: egui::Context) -> std::io::Result<Self> {
        let (stop, canceled) = mpsc::channel();
        let (finished, outcome) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("value-audio".into())
            .spawn(move || {
                let _ = finished.send(play(command, &bytes, canceled));
                ctx.request_repaint();
            })?;
        Ok(Self {
            worker: Some((stop, worker)),
            outcome,
        })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Some((stop, worker)) = self.worker.take() {
            drop(stop);
            let _ = worker.join();
        }
    }
}

/// A seekable, unnamed file lets the decoder read the exact bytes without
/// creating a named copy of the recording or sending anything to a shell.
fn play(mut command: Command, bytes: &[u8], canceled: mpsc::Receiver<()>) -> Result<(), String> {
    if canceled.try_recv() != Err(mpsc::TryRecvError::Empty) {
        return Ok(());
    }
    let mut file =
        tempfile::tempfile().map_err(|error| format!("Could not prepare audio: {error}"))?;
    file.write_all(bytes)
        .and_then(|()| file.rewind())
        .map_err(|error| format!("Could not prepare audio: {error}"))?;
    if canceled.try_recv() != Err(mpsc::TryRecvError::Empty) {
        return Ok(());
    }

    let mut child = command.stdin(Stdio::from(file)).spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "Audio playback needs pw-play from PipeWire".into()
        } else {
            format!("Could not open the audio player: {error}")
        }
    })?;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                return Err(
                    "Could not play audio · check the sound file and PipeWire output".into(),
                );
            }
            Err(error) => break Err(format!("Could not check audio playback: {error}")),
            Ok(None) => {}
        }
        if canceled.recv_timeout(Duration::from_millis(50)) != Err(mpsc::RecvTimeoutError::Timeout)
        {
            break Ok(());
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Arc, Command, Duration, Run, Stdio, egui, mpsc, play};
    use std::{fs, time::Instant};

    #[test]
    fn the_player_receives_exact_seekable_bytes() {
        let output = tempfile::NamedTempFile::new().unwrap();
        let bytes = b"RIFF\x04\x00\x00\x00WAVE";
        let mut command = Command::new("cat");
        command.stdout(Stdio::from(output.reopen().unwrap()));
        let (_stop, canceled) = mpsc::channel();

        assert_eq!(play(command, bytes, canceled), Ok(()));
        assert_eq!(fs::read(output.path()).unwrap(), bytes);
    }

    #[test]
    fn stopping_kills_and_reaps_the_player() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo $$ > \"$1\"; exec sleep 30", "player"])
            .arg(&ready);
        let run = Run::start(command, Arc::from([]), egui::Context::default()).unwrap();

        let started = Instant::now();
        let mut pid = String::new();
        // The shell creates the file before it writes the process ID.
        while !pid.ends_with('\n') && started.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
            pid = fs::read_to_string(&ready).unwrap_or_default();
        }
        let stopped = Instant::now();
        drop(run);
        assert!(stopped.elapsed() < Duration::from_secs(2));

        if cfg!(target_os = "linux") {
            assert!(!std::path::Path::new("/proc").join(pid.trim()).exists());
        }
    }
}
