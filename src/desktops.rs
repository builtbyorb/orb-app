use eframe::egui::{
    self, Align, Align2, Button, Color32, Context, Frame, Key, Layout, Margin, Rect, RichText,
    Sense, Stroke, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, pos2, vec2,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    ffi::{CString, c_char, c_int},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

const ACCENT: Color32 = Color32::from_rgb(255, 193, 142);
const GREEN: Color32 = Color32::from_rgb(121, 205, 152);
const MAX_FRAME: usize = 8 * 1024 * 1024 + 1;

#[link(name = "orbts")]
unsafe extern "C" {
    fn OrbDesktopsStatus(id: *const c_char, buf: *mut c_char, size: c_int) -> c_int;
    fn OrbDesktopsRequest(id: *const c_char, request: *const c_char) -> c_int;
    fn OrbViewStart(peer: *const c_char, desktop: *const c_char) -> u64;
    fn OrbViewStop(id: u64);
    fn OrbViewRequest(id: u64, input: *const c_char) -> c_int;
    fn OrbViewRead(id: u64, buf: *mut c_char, size: c_int) -> c_int;
}

#[derive(Deserialize)]
struct Desktop {
    id: String,
    name: String,
    state: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Inventory {
    state: String,
    message: String,
    items: Vec<Desktop>,
}

fn request(host: &str, message: &Value) -> bool {
    let Ok(host) = CString::new(host) else {
        return false;
    };
    let Ok(message) = CString::new(message.to_string()) else {
        return false;
    };
    unsafe { OrbDesktopsRequest(host.as_ptr(), message.as_ptr()) == 1 }
}

fn inventory(host: &str) -> Option<Inventory> {
    let host = CString::new(host).ok()?;
    crate::servers::native_json(|buf, size| unsafe { OrbDesktopsStatus(host.as_ptr(), buf, size) })
}

#[derive(Default)]
pub(super) struct Desktops {
    pub viewer: Option<Viewer>,
    form: Option<(String, String)>,
    hosts_seen: BTreeSet<String>,
    message: Option<String>,
}

impl Desktops {
    pub fn show(&mut self, ui: &mut Ui, hosts: Vec<(String, String)>) -> bool {
        if hosts.is_empty() {
            self.hosts_seen.clear();
            ui.label("Connect to a server over SSH to manage its desktops.");
            return ui.button("Open Servers").clicked();
        }
        // Keep the list responsive as remembered SSH sessions reconnect.
        ui.ctx().request_repaint_after(Duration::from_millis(400));
        self.hosts_seen
            .retain(|id| hosts.iter().any(|(host, _)| host == id));
        if let Some(message) = &self.message {
            ui.colored_label(ACCENT, message);
        }
        for (index, (host, name)) in hosts.iter().enumerate() {
            if index > 0 {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
            }
            let status = inventory(host).unwrap_or_default();
            if ui.is_enabled()
                && (self.hosts_seen.insert(host.clone()) || status.state == "idle")
                && (status.state != "working")
            {
                request(host, &json!({"op":"list"}));
            }
            let busy =
                status.state == "working" || status.state == "idle" || status.state.is_empty();
            let (header, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            let create = Rect::from_min_size(
                pos2(header.right() - 103.0, header.top() + 2.0),
                vec2(103.0, 40.0),
            );
            let refresh =
                Rect::from_min_size(pos2(create.left() - 36.0, create.top()), vec2(30.0, 40.0));
            let name_rect =
                Rect::from_min_max(header.min, pos2(refresh.left() - 6.0, header.bottom()));
            ui.put(
                name_rect,
                egui::Label::new(RichText::new(name).size(16.0).strong()).truncate(),
            )
            .on_hover_text(name);
            let create_ui = UiBuilder::new().max_rect(create);
            let create_ui = if status.state == "ready" {
                create_ui
            } else {
                create_ui.disabled()
            };
            if ui
                .scope_builder(create_ui, |ui| {
                    ui.put(
                        create,
                        Button::new(RichText::new("+ New desktop").size(12.0)),
                    )
                    .clicked()
                })
                .inner
            {
                self.form = Some((host.clone(), String::new()));
            }
            let refresh_ui = UiBuilder::new().max_rect(refresh);
            let refresh_ui = if busy {
                refresh_ui.disabled()
            } else {
                refresh_ui
            };
            let response = ui
                .scope_builder(refresh_ui, |ui| {
                    ui.interact(refresh, ui.scope_id().with(host), Sense::click())
                })
                .inner;
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, !busy, "Refresh desktops")
            });
            if response.hovered() {
                ui.painter()
                    .rect_filled(refresh, 6.0, Color32::from_gray(42));
            }
            let center = refresh.center();
            let stroke = Stroke::new(
                1.4,
                if busy {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().text_color()
                },
            );
            let arc = (0..15)
                .map(|step| {
                    let angle = 0.42 + step as f32 * 5.1 / 14.0;
                    center + vec2(angle.cos(), angle.sin()) * 6.0
                })
                .collect::<Vec<_>>();
            let tip = *arc.last().unwrap();
            ui.painter().add(egui::Shape::line(arc, stroke));
            ui.painter()
                .line_segment([tip, tip - vec2(4.0, 0.0)], stroke);
            ui.painter()
                .line_segment([tip, tip - vec2(0.0, 4.0)], stroke);
            if response.clicked() {
                request(host, &json!({"op":"list"}));
            }
            if let Some((id, text)) = &mut self.form
                && id == host
            {
                let close = ui
                    .horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(text)
                                .desired_width(120.0)
                                .hint_text("Desktop name"),
                        );
                        let valid = !text.trim().is_empty() && text.trim().len() <= 48;
                        let create = ui
                            .add_enabled(valid && !busy, Button::new("Create"))
                            .clicked();
                        let cancel = ui.button("Cancel").clicked();
                        cancel
                            || (create && request(host, &json!({"op":"create","name":text.trim()})))
                    })
                    .inner;
                if close {
                    self.form = None;
                }
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                    ui.weak(if status.message.is_empty() {
                        "Loading desktops…"
                    } else {
                        &status.message
                    });
                });
            } else if status.state == "error" {
                ui.colored_label(ACCENT, &status.message);
            } else if status.items.is_empty() {
                ui.weak("No desktops on this server.");
            }
            for desktop in status.items {
                let running = desktop.state == "running";
                Frame::NONE
                    .fill(Color32::from_rgb(22, 22, 27))
                    .stroke(Stroke::new(1.0, Color32::from_gray(49)))
                    .corner_radius(10.0)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (icon, _) =
                                ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                            paint_monitor(ui, icon.center(), ui.visuals().weak_text_color());
                            let text_width = (ui.available_width() - 77.0).max(32.0);
                            ui.allocate_ui_with_layout(
                                vec2(text_width, 36.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(&desktop.name).strong())
                                            .truncate(),
                                    );
                                    ui.colored_label(
                                        if running {
                                            GREEN
                                        } else {
                                            ui.visuals().weak_text_color()
                                        },
                                        if running { "Running" } else { "Stopped" },
                                    );
                                },
                            );
                            let label = if running { "Open" } else { "Start" };
                            if ui
                                .add_enabled(
                                    !busy,
                                    Button::new(RichText::new(label).color(ACCENT))
                                        .min_size(vec2(61.0, 38.0)),
                                )
                                .clicked()
                            {
                                if running {
                                    match Viewer::open(host, name, &desktop, ui.ctx()) {
                                        Some(viewer) => {
                                            self.viewer = Some(viewer);
                                            self.message = None;
                                        }
                                        None => self.message = Some(
                                            "Couldn’t open the desktop. Check the SSH connection."
                                                .into(),
                                        ),
                                    }
                                } else {
                                    request(host, &json!({"op":"start","id":desktop.id}));
                                }
                            }
                        });
                    });
                ui.add_space(6.0);
            }
        }
        false
    }
}

pub(super) fn paint_monitor(ui: &Ui, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    ui.painter().rect_stroke(
        Rect::from_center_size(center - vec2(0.0, 2.0), vec2(17.0, 12.0)),
        1.0,
        stroke,
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .line_segment([center + vec2(0.0, 4.0), center + vec2(0.0, 8.0)], stroke);
    ui.painter()
        .line_segment([center + vec2(-4.0, 8.0), center + vec2(4.0, 8.0)], stroke);
}

type FrameReply = Result<Option<egui::ColorImage>, String>;

pub(super) struct Viewer {
    id: u64,
    pub name: String,
    pub host: String,
    tx: SyncSender<Vec<Value>>,
    rx: Receiver<FrameReply>,
    waiting: bool,
    texture: Option<TextureHandle>,
    error: Option<String>,
    last: Instant,
    events: Vec<Value>,
    keyboard: bool,
    focus_keyboard: bool,
    input: String,
    trackpad: bool,
    pub fullscreen: bool,
    zoom: f32,
    pan: Vec2,
    cursor: Vec2,
    drag_start: Option<Vec2>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { OrbViewStop(self.id) };
    }
}

impl Viewer {
    fn open(peer: &str, host: &str, desktop: &Desktop, ctx: &Context) -> Option<Self> {
        let peer = CString::new(peer).ok()?;
        let desktop_id = CString::new(desktop.id.as_str()).ok()?;
        let id = unsafe { OrbViewStart(peer.as_ptr(), desktop_id.as_ptr()) };
        if id == 0 {
            return None;
        }
        let (tx, jobs) = mpsc::sync_channel(1);
        let (send, rx) = mpsc::sync_channel(1);
        let context = ctx.clone();
        thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            for events in jobs {
                let reply = read_frame(id, events, &mut buffer);
                let failed = reply.is_err();
                if send.send(reply).is_err() {
                    return;
                }
                context.request_repaint();
                if failed {
                    return;
                }
            }
        });
        Some(Self {
            id,
            name: desktop.name.clone(),
            host: host.into(),
            tx,
            rx,
            waiting: false,
            texture: None,
            error: None,
            last: Instant::now(),
            events: Vec::new(),
            keyboard: false,
            focus_keyboard: false,
            input: String::new(),
            trackpad: true,
            fullscreen: false,
            zoom: 1.0,
            pan: Vec2::ZERO,
            cursor: Vec2::splat(0.5),
            drag_start: None,
        })
    }

    fn update(&mut self, ui: &mut Ui) {
        if self.waiting {
            match self.rx.try_recv() {
                Ok(Ok(frame)) => {
                    self.waiting = false;
                    if let Some(frame) = frame {
                        if let Some(texture) = &mut self.texture {
                            texture.set(frame, TextureOptions::LINEAR);
                        } else {
                            self.texture = Some(ui.ctx().load_texture(
                                "Orb desktop",
                                frame,
                                TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
                Ok(Err(error)) => {
                    self.error = Some(error);
                    self.waiting = false;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("The desktop stream closed.".into());
                    self.waiting = false;
                }
            }
        }
        if self.error.is_some() {
            return;
        }
        let interval = Duration::from_millis(140);
        if self.texture.is_some() && self.events.is_empty() && self.last.elapsed() < interval {
            ui.ctx()
                .request_repaint_after(interval.saturating_sub(self.last.elapsed()));
            return;
        }
        self.last = Instant::now();
        self.waiting = self.tx.try_send(std::mem::take(&mut self.events)).is_ok();
        if !self.waiting {
            self.error = Some("The desktop stream closed.".into());
        }
    }

    pub fn connected(&self) -> bool {
        self.texture.is_some() && self.error.is_none()
    }

    pub fn show(&mut self, ui: &mut Ui, area: Rect) {
        self.update(ui);
        let dock = 52.0;
        let keyboard = if self.keyboard { 80.0 } else { 0.0 };
        let view_bottom = if self.fullscreen {
            area.bottom()
        } else {
            area.bottom() - dock - keyboard
        };
        let viewport =
            Rect::from_min_max(area.min, pos2(area.right(), view_bottom.max(area.top())));
        ui.painter()
            .rect_filled(viewport, 0.0, Color32::from_gray(12));
        if let Some(error) = &self.error {
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(viewport.shrink(16.0))
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.colored_label(ACCENT, error);
                    ui.weak("Go back and open the desktop again.");
                },
            );
        } else if self.texture.is_some() {
            self.viewport(ui, viewport);
        } else {
            ui.put(viewport, egui::Spinner::new().color(ACCENT));
        }

        if self.fullscreen {
            let exit = Rect::from_min_size(area.min + vec2(8.0, 8.0), vec2(46.0, 40.0));
            if ui.put(exit, Button::new("Exit")).clicked() {
                self.fullscreen = false;
            }
            return;
        }

        if self.keyboard {
            let panel = Rect::from_min_max(
                viewport.left_bottom(),
                pos2(area.right(), area.bottom() - dock),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(panel.shrink(6.0))
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.horizontal(|ui| {
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.input)
                                .desired_width((ui.available_width() - 65.0).max(64.0))
                                .char_limit(4096)
                                .hint_text("Type into desktop…"),
                        );
                        if std::mem::take(&mut self.focus_keyboard) {
                            response.request_focus();
                        }
                        if (ui.button("Send").clicked()
                            || response.lost_focus()
                                && ui.input(|input| input.key_pressed(Key::Enter)))
                            && !self.input.is_empty()
                        {
                            let text = std::mem::take(&mut self.input);
                            self.push(json!(["type", text]));
                        }
                    });
                    ui.horizontal(|ui| {
                        for (label, key) in [
                            ("Esc", "Escape"),
                            ("Tab", "Tab"),
                            ("Backspace", "BackSpace"),
                            ("Enter", "Return"),
                        ] {
                            if ui.button(label).clicked() {
                                self.push(json!(["key", key]));
                            }
                        }
                    });
                },
            );
        }
        let toolbar = Rect::from_min_max(pos2(area.left(), area.bottom() - dock), area.max);
        ui.painter()
            .rect_filled(toolbar, 0.0, Color32::from_rgb(22, 22, 27));
        let width = toolbar.width() / 4.0;
        let clicked = |ui: &mut Ui, index: f32, label, active| {
            let cell =
                Rect::from_min_size(toolbar.min + vec2(width * index, 0.0), vec2(width, dock))
                    .shrink(4.0);
            let response = ui.interact(cell, ui.scope_id().with(label), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            if active || response.hovered() {
                ui.painter()
                    .rect_filled(cell, 7.0, Color32::from_rgb(55, 42, 38));
            }
            let color = if active {
                ACCENT
            } else {
                ui.visuals().text_color()
            };
            let center = pos2(cell.center().x, cell.top() + 12.0);
            let stroke = Stroke::new(1.3, color);
            match index as usize {
                0 => {
                    ui.painter().rect_stroke(
                        Rect::from_center_size(center, vec2(17.0, 10.0)),
                        2.0,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                    for x in [-4.0, 0.0, 4.0] {
                        ui.painter()
                            .circle_filled(center + vec2(x, 0.0), 0.8, color);
                    }
                }
                1 => {
                    ui.painter().rect_stroke(
                        Rect::from_center_size(center, vec2(10.0, 15.0)),
                        4.0,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                    ui.painter()
                        .line_segment([center + vec2(0.0, -4.0), center], stroke);
                }
                2 | 3 => {
                    let size = if index == 2.0 { 5.0 } else { 7.0 };
                    for (x, y) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                        let corner = center + vec2(x, y) * size;
                        ui.painter()
                            .line_segment([corner, corner - vec2(x * 4.0, 0.0)], stroke);
                        ui.painter()
                            .line_segment([corner, corner - vec2(0.0, y * 4.0)], stroke);
                    }
                }
                _ => {}
            }
            ui.painter().text(
                pos2(cell.center().x, cell.bottom() - 5.0),
                Align2::CENTER_BOTTOM,
                label,
                egui::FontId::proportional(11.0),
                color,
            );
            response.clicked()
        };
        if clicked(ui, 0.0, "Keyboard", self.keyboard) {
            self.keyboard = !self.keyboard;
            self.focus_keyboard = self.keyboard;
        }
        if clicked(ui, 1.0, "Trackpad", self.trackpad) {
            self.trackpad = !self.trackpad;
        }
        if clicked(ui, 2.0, "Fit", false) {
            self.fit();
        }
        if clicked(ui, 3.0, "Fullscreen", false) {
            self.fullscreen = true;
        }
    }

    fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn push(&mut self, event: Value) {
        if self.events.len() < 24 && self.error.is_none() {
            if event[0] == "move" && self.events.last().is_some_and(|e| e[0] == "move") {
                self.events.pop();
            }
            self.events.push(event);
        }
    }

    fn viewport(&mut self, ui: &mut Ui, viewport: Rect) {
        let Some(texture) = &self.texture else {
            return;
        };
        if !viewport.is_positive() {
            return;
        }
        let response = ui.interact(
            viewport,
            ui.scope_id().with("orb-remote-desktop"),
            Sense::click_and_drag(),
        );
        let native = texture.resolution_vec2();
        let pinch = ui.input(|input| input.zoom_delta());
        self.zoom = (self.zoom * pinch).clamp(1.0, 5.0);
        let fitted = native * (viewport.size() / native).min_elem() * self.zoom;
        let bounds = (fitted - viewport.size()).max(Vec2::ZERO) * 0.5;
        if !self.trackpad && self.zoom > 1.0 && response.dragged() {
            self.pan = (self.pan + response.drag_delta()).clamp(-bounds, bounds);
        }
        let image = Rect::from_center_size(viewport.center() + self.pan, fitted);
        ui.painter_at(viewport).image(
            texture.id(),
            image,
            Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        if self.trackpad {
            if response.dragged() && (pinch - 1.0).abs() < 0.001 {
                self.cursor =
                    (self.cursor + response.drag_delta() / fitted).clamp(Vec2::ZERO, Vec2::ONE);
                self.move_pointer(native * self.cursor, native);
            }
            let cursor = image.min + fitted * self.cursor;
            ui.painter_at(viewport)
                .circle_stroke(cursor, 4.0, Stroke::new(1.4, Color32::WHITE));
        } else if self.zoom == 1.0 {
            if response.drag_started() {
                self.drag_start = ui
                    .input(|input| input.pointer.press_origin())
                    .filter(|point| image.contains(*point))
                    .map(|point| (point - image.min) / fitted * native);
            }
            if response.drag_stopped()
                && let Some(start) = self.drag_start.take()
                && let Some(point) = response.interact_pointer_pos()
            {
                let [x, y] = pixel(start, native);
                let [a, b] = pixel((point - image.min) / fitted * native, native);
                self.push(json!(["drag", x, y, a, b]));
            }
        }
        if (response.clicked() || response.secondary_clicked())
            && let Some(point) = response.interact_pointer_pos()
        {
            if self.trackpad {
                self.move_pointer(native * self.cursor, native);
            } else if image.contains(point) {
                self.move_pointer((point - image.min) / fitted * native, native);
            } else {
                return;
            }
            self.push(json!([
                "click",
                if response.secondary_clicked() { 3 } else { 1 }
            ]));
        }
    }

    fn move_pointer(&mut self, point: Vec2, size: Vec2) {
        let [x, y] = pixel(point, size);
        self.push(json!(["move", x, y]));
    }
}

fn pixel(point: Vec2, size: Vec2) -> [i32; 2] {
    let clamped = point.clamp(Vec2::ZERO, size - Vec2::ONE);
    [clamped.x as i32, clamped.y as i32]
}

fn read_frame(id: u64, events: Vec<Value>, buffer: &mut Vec<u8>) -> FrameReply {
    let request =
        CString::new(json!({"events":events}).to_string()).map_err(|_| "Invalid input")?;
    // Start can fail if the SSH channel reported an error before the first frame request.
    let accepted = unsafe { OrbViewRequest(id, request.as_ptr()) } == 1;
    let deadline = Instant::now() + Duration::from_secs(if accepted { 27 } else { 1 });
    let data = loop {
        let count = unsafe { OrbViewRead(id, buffer.as_mut_ptr().cast(), buffer.len() as c_int) };
        if count > 0 {
            break &buffer[..count as usize];
        }
        if count == -1 {
            return Err("The desktop viewer disconnected.".into());
        }
        if count < 0 {
            let needed = count.unsigned_abs() as usize;
            if needed > MAX_FRAME {
                return Err("The desktop frame is too large.".into());
            }
            buffer.resize(needed, 0);
        } else if Instant::now() >= deadline {
            return Err("The desktop did not send a frame in time.".into());
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    };
    match data.split_first() {
        Some((b'J', jpeg)) => {
            let mut reader = image::ImageReader::with_format(
                std::io::Cursor::new(jpeg),
                image::ImageFormat::Jpeg,
            );
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(4096);
            limits.max_image_height = Some(4096);
            limits.max_alloc = Some(96 * 1024 * 1024);
            reader.limits(limits);
            let pixels = reader
                .decode()
                .map_err(|_| "Invalid desktop frame.")?
                .into_rgb8();
            Ok(Some(egui::ColorImage::from_rgb(
                [pixels.width() as usize, pixels.height() as usize],
                &pixels,
            )))
        }
        Some((b'S', _)) => Ok(None),
        Some((b'E', detail)) => Err(String::from_utf8_lossy(detail).into_owned()),
        _ => Err("Invalid desktop frame.".into()),
    }
}
