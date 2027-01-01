use super::{Preview, Source, next_frame, prepare_preview};
use crate::projects::{Stream, decode_image_limited};
use eframe::egui::{
    self, Align2, Button, Color32, FontId, Rect, Sense, Stroke, TextureHandle, Ui, pos2, vec2,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
};

#[derive(Default)]
pub(in crate::projects) struct MediaPlayer {
    active: Option<(String, Playback)>,
    posters: HashMap<String, Option<TextureHandle>>,
    poster_request: Option<(String, Receiver<Option<egui::ColorImage>>)>,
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
    frame: Arc<Mutex<Option<egui::ColorImage>>>,
    texture: Option<TextureHandle>,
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
    frame: Option<[usize; 2]>,
}

impl Player {
    fn start(preview: Preview, ctx: egui::Context) -> Result<Self, String> {
        let mut child = Command::new("python3")
            .args(["-u", "-c", include_str!("inline_media.py")])
            .arg(&*preview.file)
            .arg(preview.kind)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Couldn’t start playback: {error}"))?;
        let input = child.stdin.take().expect("piped media input");
        let output = child.stdout.take().expect("piped media status");
        let (sender, events) = mpsc::channel();
        let frame = Arc::new(Mutex::new(None));
        let latest_frame = frame.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let mut line = String::new();
            loop {
                line.clear();
                if !reader.read_line(&mut line).is_ok_and(|bytes| bytes > 0) {
                    break;
                }
                let Ok(status) = serde_json::from_str::<Status>(&line) else {
                    break;
                };
                if let Some([w, h]) = status.frame {
                    if !(1..=960).contains(&w) || !(1..=540).contains(&h) {
                        break;
                    }
                    let mut pixels = vec![0; w * h * 4];
                    if reader.read_exact(&mut pixels).is_err() {
                        break;
                    }
                    *latest_frame.lock().unwrap() =
                        Some(egui::ColorImage::from_rgba_unmultiplied([w, h], &pixels));
                } else if sender.send(status).is_err() {
                    break;
                }
                ctx.request_repaint();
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
            frame,
            texture: None,
            _preview: preview,
        })
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        let frame = self.frame.lock().unwrap().take();
        if let Some(frame) = frame {
            if let Some(texture) = &mut self.texture {
                texture.set(frame, egui::TextureOptions::LINEAR);
            } else {
                self.texture =
                    Some(ctx.load_texture("inline-video", frame, egui::TextureOptions::LINEAR));
            }
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        let label = if self.status.playing { "Pause" } else { "Play" };
        if ui.button(label).clicked() {
            self.command(json!({"action":"toggle"}));
        }
        if self.status.duration > 0 {
            let duration = self.status.duration;
            let mut position = self.seek.unwrap_or(if self.status.ended {
                duration
            } else {
                self.status.position.min(duration)
            });
            let response = ui.add(
                egui::Slider::new(&mut position, 0..=duration)
                    .show_value(false)
                    .custom_formatter(|value, _| clock(value as u64))
                    .step_by(1.0),
            );
            if response.dragged() {
                self.seek = Some(position);
            } else if response.changed() || response.drag_stopped() {
                self.seek = None;
                self.command(json!({"action":"seek","position":position}));
            }
            ui.weak(format!("{} / {}", clock(position), clock(duration)));
        }
    }

    fn command(&mut self, command: Value) {
        if writeln!(self.input, "{command}").is_err() {
            self.status.error = Some("Couldn’t control playback.".into());
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl MediaPlayer {
    pub(in crate::projects) fn poll(&mut self, ctx: &egui::Context) {
        if let Some((path, reply)) = self.poster_request.as_ref() {
            let result = match reply.try_recv() {
                Ok(image) => Some(image),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(image) = result {
                if self.posters.len() >= 48 {
                    self.posters.clear();
                }
                self.posters.insert(
                    path.clone(),
                    image.map(|image| {
                        ctx.load_texture("video poster", image, egui::TextureOptions::LINEAR)
                    }),
                );
                self.poster_request = None;
            }
        }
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
                    Some(Playback::Failed("Media download was interrupted.".into()))
                }
            },
            Playback::Ready(player) => {
                player.update_texture(ctx);
                loop {
                    match player.events.try_recv() {
                        Ok(status) => {
                            if let Some(error) = status.error {
                                break Some(Playback::Failed(error));
                            }
                            player.status = status;
                        }
                        Err(TryRecvError::Empty) => break None,
                        Err(TryRecvError::Disconnected) => {
                            break Some(Playback::Failed("Playback ended unexpectedly. Check that GStreamer and its codec plugins are installed.".into()));
                        }
                    }
                }
            }
            Playback::Failed(_) => None,
        };
        if let Some(next) = next {
            *playback = next;
        }
    }

    pub(super) fn show_audio(
        &mut self,
        ui: &mut Ui,
        source: &Source,
        directory: &Path,
        extension: &str,
    ) {
        if let Some((_, playback)) = self.active.as_mut().filter(|(key, _)| key == &source.path) {
            match playback {
                Playback::Loading(_) => {
                    ui.weak("Loading audio…");
                    return;
                }
                Playback::Ready(player) => {
                    player.controls(ui);
                    return;
                }
                Playback::Failed(error) => {
                    ui.weak(error);
                }
            }
        }
        if ui.add(Button::new("Play")).clicked() {
            self.start(ui.ctx(), source, directory, extension, "audio");
        }
    }

    pub(super) fn show_video(
        &mut self,
        ui: &mut Ui,
        source: &Source,
        directory: &Path,
        extension: &str,
        connected: bool,
    ) {
        let width = ui.available_width().clamp(1.0, 480.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, width * 9.0 / 16.0), Sense::click());
        if connected
            && ui.is_rect_visible(rect)
            && self.poster_request.is_none()
            && !self.posters.contains_key(&source.path)
            && !self
                .active
                .as_ref()
                .is_some_and(|(path, _)| path == &source.path)
        {
            let (sender, result) = mpsc::channel();
            let source = source.clone();
            let ctx = ui.ctx().clone();
            self.poster_request = Some((source.path.clone(), result));
            std::thread::spawn(move || {
                let image = load_poster(&source);
                let _ = sender.send(image);
                ctx.request_repaint();
            });
        }
        let poster = self.posters.get(&source.path).and_then(Option::as_ref);
        let active = self.active.as_mut().filter(|(key, _)| key == &source.path);
        ui.painter()
            .rect_filled(rect, 5.0, Color32::from_rgb(20, 20, 25));
        if let Some(poster) = poster {
            paint_texture(ui, rect, poster);
        }
        let ready = matches!(active, Some((_, Playback::Ready(_))));
        let label = if ready {
            "Play or pause video"
        } else {
            "Play video"
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let response = response.on_hover_text(label);
        if let Some((_, Playback::Ready(player))) = active {
            if let Some(texture) = &player.texture {
                paint_texture(ui, rect, texture);
            }
            if !player.status.playing || player.texture.is_none() {
                play_icon(ui, rect);
            }
            if response.clicked() {
                player.command(json!({"action":"toggle"}));
            }
            ui.horizontal(|ui| player.controls(ui));
        } else if matches!(active, Some((_, Playback::Loading(_)))) {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Loading video…",
                FontId::proportional(14.0),
                ui.visuals().text_color(),
            );
        } else {
            play_icon(ui, rect);
            if let Some((_, Playback::Failed(error))) = active {
                ui.weak(error);
            }
            if response.clicked() {
                self.start(ui.ctx(), source, directory, extension, "video");
            }
        }
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        source: &Source,
        directory: &Path,
        extension: &str,
        kind: &'static str,
    ) {
        let (sender, result) = mpsc::channel();
        let (ctx, source) = (ctx.clone(), source.clone());
        let directory = directory.join("previews");
        let suffix = format!(".{extension}");
        self.active = Some((source.path.clone(), Playback::Loading(result)));
        std::thread::spawn(move || {
            let _ = sender.send(prepare_preview(&source, &directory, &suffix, kind));
            ctx.request_repaint();
        });
    }
}

fn load_poster(source: &Source) -> Option<egui::ColorImage> {
    let mut stream = Stream::open(
        &source.host,
        json!({"mode":"chat_poster", "url":source.path, "pid":source.pid}),
    )?;
    let response = next_frame(&mut stream).ok()?;
    decode_image_limited(response["image"].as_str()?, 512, 2 * 1024 * 1024, 480).ok()
}

fn paint_texture(ui: &Ui, rect: Rect, texture: &TextureHandle) {
    let size = texture.resolution_vec2();
    let fitted = size * (rect.width() / size.x).min(rect.height() / size.y);
    ui.painter().image(
        texture.id(),
        Rect::from_center_size(rect.center(), fitted),
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn play_icon(ui: &Ui, rect: Rect) {
    let center = rect.center();
    ui.painter()
        .circle_filled(center, 21.0, Color32::from_black_alpha(190));
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            center + vec2(-4.0, -7.0),
            center + vec2(8.0, 0.0),
            center + vec2(-4.0, 7.0),
        ],
        Color32::WHITE,
        Stroke::NONE,
    ));
}

fn clock(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
