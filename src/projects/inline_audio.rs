use super::{Preview, prepare_preview};
use eframe::egui::{self, Button, Ui};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub(in crate::projects) struct Audio {
    active: Option<(String, Playback)>,
}

enum Playback {
    Loading(Receiver<Result<Preview, String>>),
    Ready(Player),
    Failed(String),
}

struct Player {
    child: Child,
    input: ChildStdin,
    events: Receiver<Status>,
    status: Status,
    seek: Option<u64>,
    _preview: Preview,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Status {
    playing: bool,
    ended: bool,
    position: u64,
    duration: u64,
    error: Option<String>,
}

impl Player {
    fn start(preview: Preview, ctx: egui::Context) -> Result<Self, String> {
        let mut child = Command::new("python3")
            .args(["-u", "-c", include_str!("inline_audio.py")])
            .arg(&*preview.file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Couldn’t start audio playback: {error}"))?;
        let input = child.stdin.take().expect("piped audio input");
        let output = child.stdout.take().expect("piped audio status");
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(status) = serde_json::from_str(&line) {
                    if sender.send(status).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            }
            drop(sender);
            ctx.request_repaint();
        });
        Ok(Self {
            child,
            input,
            events,
            status: Status {
                playing: true,
                ..Default::default()
            },
            seek: None,
            _preview: preview,
        })
    }

    fn command(&mut self, command: Value) {
        if writeln!(self.input, "{command}").is_err() {
            self.status.error = Some("Couldn’t control audio playback.".into());
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Audio {
    pub(in crate::projects) fn poll(&mut self, ctx: &egui::Context) {
        let Some((_, playback)) = self.active.as_mut() else {
            return;
        };
        let next = match playback {
            Playback::Loading(result) => match result.try_recv() {
                Ok(result) => Some(
                    match result.and_then(|preview| Player::start(preview, ctx.clone())) {
                        Ok(player) => Playback::Ready(player),
                        Err(error) => Playback::Failed(error),
                    },
                ),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Playback::Failed("Audio download was interrupted.".into()))
                }
            },
            Playback::Ready(player) => loop {
                match player.events.try_recv() {
                    Ok(status) => {
                        if let Some(error) = status.error {
                            break Some(Playback::Failed(error));
                        }
                        player.status = status;
                    }
                    Err(TryRecvError::Empty) => break None,
                    Err(TryRecvError::Disconnected) => {
                        break Some(Playback::Failed("Audio playback ended unexpectedly. Check that GStreamer and its audio plugins are installed.".into()));
                    }
                }
            },
            Playback::Failed(_) => None,
        };
        if let Some(next) = next {
            *playback = next;
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        host: &str,
        path: &str,
        directory: &Path,
        extension: &str,
    ) {
        if let Some((_, playback)) = self.active.as_mut().filter(|(key, _)| key == path) {
            match playback {
                Playback::Loading(_) => {
                    ui.weak("Loading audio…");
                    return;
                }
                Playback::Ready(player) => {
                    let label = if player.status.playing {
                        "Pause"
                    } else {
                        "Play"
                    };
                    if ui.button(label).clicked() {
                        player.command(json!({"action":"toggle"}));
                    }
                    if player.status.duration > 0 {
                        let duration = player.status.duration;
                        let mut position = player.seek.unwrap_or(if player.status.ended {
                            duration
                        } else {
                            player.status.position.min(duration)
                        });
                        let response = ui.add(
                            egui::Slider::new(&mut position, 0..=duration)
                                .show_value(false)
                                .custom_formatter(|value, _| clock(value as u64))
                                .step_by(1.0),
                        );
                        if response.dragged() {
                            player.seek = Some(position);
                        } else if response.changed() || response.drag_stopped() {
                            player.seek = None;
                            player.command(json!({"action":"seek","position":position}));
                        }
                        ui.weak(format!("{} / {}", clock(position), clock(duration)));
                    }
                    return;
                }
                Playback::Failed(error) => {
                    ui.weak(error);
                }
            }
        }
        if ui.add(Button::new("Play")).clicked() {
            let (tx, result) = mpsc::channel();
            let (ctx, host, url) = (ui.ctx().clone(), host.to_owned(), path.to_owned());
            let directory = directory.join("previews");
            let suffix = format!(".{extension}");
            self.active = Some((path.to_owned(), Playback::Loading(result)));
            std::thread::spawn(move || {
                let _ = tx.send(prepare_preview(&host, &url, &directory, &suffix, "audio"));
                ctx.request_repaint();
            });
        }
    }
}

fn clock(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
