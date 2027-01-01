use eframe::egui::{
    self, Align, Align2, Button, Color32, Context, Key, Layout, Rect, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, pos2, vec2,
};
use serde::{Deserialize, Serialize};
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

#[cfg_attr(target_os = "android", link(name = "orbts"))]
unsafe extern "C" {
    fn OrbDesktopsStatus(id: *const c_char, buf: *mut c_char, size: c_int) -> c_int;
    fn OrbDesktopsRequest(id: *const c_char, request: *const c_char) -> c_int;
    fn OrbViewStart(peer: *const c_char, desktop: *const c_char) -> u64;
    fn OrbViewStop(id: u64);
    fn OrbViewRequest(id: u64, input: *const c_char) -> c_int;
    fn OrbViewRead(id: u64, buf: *mut c_char, size: c_int) -> c_int;
}

#[derive(Deserialize)]
pub(super) struct Desktop {
    pub id: String,
    pub name: String,
    pub state: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Inventory {
    pub state: String,
    pub message: String,
    pub items: Vec<Desktop>,
    supports_resources: bool,
    result: Option<Value>,
}

pub(super) fn request(host: &str, message: &Value) -> bool {
    let Ok(host) = CString::new(host) else {
        return false;
    };
    let Ok(message) = CString::new(message.to_string()) else {
        return false;
    };
    unsafe { OrbDesktopsRequest(host.as_ptr(), message.as_ptr()) == 1 }
}

pub(super) fn inventory(host: &str) -> Option<Inventory> {
    let host = CString::new(host).ok()?;
    crate::servers::native_json(|buf, size| unsafe { OrbDesktopsStatus(host.as_ptr(), buf, size) })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DesktopFilter {
    #[default]
    All,
    Running,
    Stopped,
}

impl DesktopFilter {
    fn includes(self, desktop: &Desktop) -> bool {
        match self {
            Self::All => true,
            Self::Running => desktop.state == "running",
            Self::Stopped => desktop.state != "running",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
struct Limits {
    cpu: f64,
    ram: u64,
    pids: u32,
    fps: u32,
    threaded: bool,
}

const PRESETS: [(&str, Limits); 3] = [
    (
        "Lightweight",
        Limits {
            cpu: 1.0,
            ram: 1024,
            pids: 512,
            fps: 15,
            threaded: false,
        },
    ),
    (
        "Balanced",
        Limits {
            cpu: 2.0,
            ram: 2048,
            pids: 1024,
            fps: 24,
            threaded: false,
        },
    ),
    (
        "Development",
        Limits {
            cpu: 4.0,
            ram: 4096,
            pids: 2048,
            fps: 30,
            threaded: true,
        },
    ),
];

impl Limits {
    fn show(&mut self, ui: &mut Ui, maximum: Option<Self>) {
        let options = PRESETS
            .into_iter()
            .chain(maximum.map(|limits| ("Max", limits)));
        let selected = options
            .clone()
            .find(|(_, limits)| *limits == *self)
            .map_or("Custom", |(label, _)| label);
        egui::ComboBox::from_id_salt("desktop-resource-preset")
            .selected_text(selected)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for (label, limits) in options {
                    ui.selectable_value(self, limits, label);
                }
            });
        if selected == "Max" {
            ui.weak("Allows use of all host CPU and RAM.");
        }
        egui::Grid::new("desktop-resource-fields")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("CPU cores");
                ui.add(
                    egui::DragValue::new(&mut self.cpu)
                        .range(0.25..=1024.0)
                        .speed(0.25)
                        .fixed_decimals(2)
                        .clamp_existing_to_range(false)
                        .custom_formatter(|value, _| {
                            if value == 0.0 {
                                "Unlimited".into()
                            } else {
                                format!("{value:.2}")
                            }
                        }),
                );
                ui.end_row();
                ui.label("RAM · MiB");
                ui.add(
                    egui::DragValue::new(&mut self.ram)
                        .range(512..=1_048_576)
                        .clamp_existing_to_range(false)
                        .custom_formatter(|value, _| {
                            if value == 0.0 {
                                "Unlimited".into()
                            } else {
                                format!("{value:.0}")
                            }
                        }),
                );
                ui.end_row();
                ui.label("Tasks / threads");
                ui.add(
                    egui::DragValue::new(&mut self.pids)
                        .range(256..=65_536)
                        .clamp_existing_to_range(false)
                        .custom_formatter(|value, _| {
                            if value == 0.0 {
                                "Unlimited".into()
                            } else {
                                format!("{value:.0}")
                            }
                        }),
                );
                ui.end_row();
                ui.label("FPS cap");
                ui.add(
                    egui::DragValue::new(&mut self.fps)
                        .range(8..=120)
                        .clamp_existing_to_range(false),
                );
                ui.end_row();
                ui.label("Encoder threads");
                egui::ComboBox::from_id_salt("desktop-resource-encoder")
                    .selected_text(if self.threaded { "Auto" } else { "1 thread" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.threaded, false, "1 thread");
                        ui.selectable_value(&mut self.threaded, true, "Auto");
                    });
                ui.end_row();
            });
    }
}

#[derive(Deserialize)]
struct ResourceOptions {
    limits: Option<Limits>,
    maximum: Option<Limits>,
}

#[derive(Clone, Copy)]
enum FormOperation {
    Loading,
    Saving,
    Restarting,
}

struct DesktopForm {
    host: String,
    name: String,
    edit: Option<String>,
    limits: Limits,
    original: Option<Limits>,
    maximum: Option<Limits>,
    pending: Option<FormOperation>,
    restart_required: bool,
    error: Option<String>,
}

impl DesktopForm {
    fn new(host: String) -> Self {
        Self {
            host,
            name: String::new(),
            edit: None,
            limits: PRESETS[1].1,
            original: None,
            maximum: None,
            pending: None,
            restart_required: false,
            error: None,
        }
    }

    fn load_resources(&mut self) {
        self.maximum = None;
        self.original = None;
        let mut query = json!({"op":"resources"});
        if let Some(id) = &self.edit {
            query["id"] = json!(id);
        }
        self.submit(FormOperation::Loading, query);
    }

    fn submit(&mut self, operation: FormOperation, query: Value) {
        self.error = None;
        if request(&self.host, &query) {
            self.pending = Some(operation);
        } else {
            self.error = Some("Couldn’t reach Orb Desktop. Check SSH and try again.".into());
        }
    }

    fn poll(&mut self, status: Option<&Inventory>) -> bool {
        let Some(operation) = self.pending else {
            return false;
        };
        match status.map(|status| status.state.as_str()) {
            Some("working") => return false,
            Some("ready") => {
                let response = status.and_then(|status| status.result.clone());
                match operation {
                    FormOperation::Loading => {
                        if let Some(options) = response
                            .and_then(|value| serde_json::from_value::<ResourceOptions>(value).ok())
                        {
                            self.maximum = options.maximum;
                            self.original = options.limits;
                            if let Some(limits) = self.original {
                                self.limits = limits;
                            } else if self.edit.is_some() {
                                self.error =
                                    Some("The desktop did not report its resource limits.".into());
                            }
                        } else {
                            self.error =
                                Some("Orb Desktop did not return its resource options.".into());
                        }
                    }
                    FormOperation::Saving => {
                        self.restart_required = response.as_ref().is_some_and(|result| {
                            result["restart_required"].as_bool() == Some(true)
                        });
                        if !self.restart_required {
                            return true;
                        }
                    }
                    FormOperation::Restarting => return true,
                }
            }
            Some("error") => self.error = status.map(|status| status.message.clone()),
            _ => {
                self.error = Some("SSH disconnected before Orb could confirm the operation.".into())
            }
        }
        self.pending = None;
        false
    }
}

#[derive(Default)]
pub(super) struct Desktops {
    pub viewer: Option<Viewer>,
    form: Option<DesktopForm>,
    hosts_seen: BTreeSet<String>,
    message: Option<String>,
    query: String,
    filter: DesktopFilter,
}

pub(super) fn search_id() -> egui::Id {
    egui::Id::unique("desktop-list-search")
}

impl Desktops {
    pub fn has_modal(&self) -> bool {
        self.form.is_some()
    }

    pub fn show(&mut self, ui: &mut Ui, safe: Rect, hosts: Vec<(String, String)>) -> bool {
        if hosts.is_empty() && self.form.is_none() {
            self.hosts_seen.clear();
            ui.label("Connect to a server over SSH to manage its desktops.");
            return ui
                .add(Button::new("Open Servers").corner_radius(0))
                .clicked();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(400));
        ui.set_width(ui.available_width());
        self.hosts_seen
            .retain(|id| hosts.iter().any(|(host, _)| host == id));
        let inventory: Vec<_> = hosts
            .iter()
            .map(|(host, name)| {
                let mut status = inventory(host).unwrap_or_default();
                if ui.is_enabled()
                    && !self.form.as_ref().is_some_and(|form| form.host == *host && form.pending.is_some())
                    && (self.hosts_seen.insert(host.clone()) || status.state == "idle")
                    && status.state != "working"
                    && request(host, &json!({"op":"list"}))
                {
                    status.state = "working".into();
                }
                (host, name, status)
            })
            .collect();

        // The snapshot predates any requests started by this frame's controls.
        if let Some(form) = &mut self.form {
            let status = inventory.iter().find(|(host, _, _)| **host == form.host);
            if form.poll(status.map(|(_, _, status)| status)) {
                self.form = None;
            }
        }

        let changed =
            crate::servers::status_search(ui, &mut self.query, search_id(), "Search desktops…");
        let (controls, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let add = Rect::from_min_size(controls.right_top() - vec2(32.0, 0.0), vec2(32.0, 32.0));
        let mut filters = ui.new_child(
            UiBuilder::new()
                .max_rect(controls.with_max_x(add.left() - 6.0))
                .layout(Layout::top_down(Align::Min)),
        );
        let changed = crate::servers::status_segments(
            &mut filters,
            &mut self.filter,
            &[
                (DesktopFilter::All, "All"),
                (DesktopFilter::Running, "Running"),
                (DesktopFilter::Stopped, "Stopped"),
            ],
        ) || changed;
        let default_host = inventory
            .iter()
            .find(|(_, _, status)| status.state == "ready");
        let add_button = desktop_icon_button(
            ui,
            add,
            "new-desktop",
            "New desktop",
            default_host.is_some(),
        );
        let color = if add_button.enabled() {
            ACCENT
        } else {
            ui.visuals().weak_text_color()
        };
        let center = add.center();
        for axis in [vec2(5.0, 0.0), vec2(0.0, 5.0)] {
            ui.painter()
                .line_segment([center - axis, center + axis], Stroke::new(1.5, color));
        }
        if add_button.clicked()
            && let Some((host, _, status)) = default_host
        {
            ui.memory_mut(|memory| memory.surrender_focus(search_id()));
            let mut form = DesktopForm::new((*host).clone());
            if status.supports_resources {
                form.load_resources();
            }
            self.form = Some(form);
        }
        ui.add_space(5.0);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("desktop-cards")
            .auto_shrink([false, true]);
        if changed {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            if let Some(message) = &self.message {
                ui.colored_label(ACCENT, message);
            }
            let query = self.query.trim().to_lowercase();
            let filtering = !query.is_empty() || self.filter != DesktopFilter::All;
            let mut shown = false;
            for (host, name, status) in &inventory {
                let host_matches = name.to_lowercase().contains(&query);
                let items: Vec<_> = status
                    .items
                    .iter()
                    .filter(|desktop| {
                        self.filter.includes(desktop)
                            && (host_matches || desktop.name.to_lowercase().contains(&query))
                    })
                    .collect();
                let busy = matches!(status.state.as_str(), "" | "idle" | "working");
                if filtering
                    && items.is_empty()
                    && !(host_matches && (busy || status.state == "error"))
                {
                    continue;
                }
                if shown {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                }
                shown = true;
                ui.push_id(*host, |ui| {
                    host_header(ui, host, name, busy);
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
                    for desktop in items {
                        let running = desktop.state == "running";
                        let action =
                            desktop_card(ui, ui.available_width(), host, desktop, running, !busy);
                        if action == Some(DesktopAction::EditLimits) {
                            ui.memory_mut(|memory| memory.surrender_focus(search_id()));
                            let mut form = DesktopForm::new((*host).clone());
                            form.name.clone_from(&desktop.name);
                            form.edit = Some(desktop.id.clone());
                            if status.supports_resources {
                                form.load_resources();
                            }
                            self.form = Some(form);
                        } else if action == Some(DesktopAction::Open) {
                            if running {
                                match Viewer::open(host, name, desktop, ui.ctx()) {
                                    Some(viewer) => {
                                        self.viewer = Some(viewer);
                                        self.message = None;
                                    }
                                    None => {
                                        self.message = Some(
                                            "Couldn’t open the desktop. Check the SSH connection."
                                                .into(),
                                        )
                                    }
                                }
                            } else if !request(host, &json!({"op":"start","id":desktop.id})) {
                                self.message = Some(
                                    "Couldn’t start the desktop. Refresh and try again.".into(),
                                );
                            }
                        }
                        ui.add_space(6.0);
                    }
                });
            }
            if !shown {
                ui.weak("No desktops match your search or filter.");
            }
        });
        if let Some(form) = &mut self.form
            && desktop_modal(ui, safe, form, &inventory)
        {
            self.form = None;
        }
        false
    }
}

fn host_header(ui: &mut Ui, host: &str, name: &str, busy: bool) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let refresh = Rect::from_center_size(row.right_center() - vec2(15.0, 0.0), vec2(30.0, 30.0));
    let name_rect = Rect::from_min_max(row.min, pos2(refresh.left() - 6.0, row.bottom()));
    let mut title = ui.new_child(
        UiBuilder::new()
            .max_rect(name_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    title.set_clip_rect(ui.clip_rect().intersect(name_rect));
    title
        .add(egui::Label::new(RichText::new(name).strong()).truncate())
        .on_hover_text(name);
    let refresh_button = desktop_icon_button(ui, refresh, "refresh-desktops", "Refresh desktops", !busy);
    let color = if refresh_button.enabled() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    crate::projects::paint_refresh(ui, refresh.center(), color);
    if refresh_button.clicked() {
        request(host, &json!({"op":"list"}));
    }
}

fn desktop_icon_button(
    ui: &mut Ui,
    rect: Rect,
    id_salt: impl egui::AsIdSalt,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let child = UiBuilder::new().max_rect(rect);
    let action = ui.new_child(if enabled { child } else { child.disabled() });
    let response = action.interact(rect, action.scope_id().with(id_salt), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    let fill = Color32::from_gray(if response.hovered() || response.has_focus() {
        45
    } else {
        34
    });
    ui.painter().rect(
        rect,
        0,
        fill,
        Stroke::new(1.0, Color32::from_gray(55)),
        egui::StrokeKind::Inside,
    );
    response.on_hover_text(label)
}

fn desktop_modal(
    ui: &Ui,
    safe: Rect,
    form: &mut DesktopForm,
    hosts: &[(&String, &String, Inventory)],
) -> bool {
    let current = hosts.iter().find(|(id, _, _)| *id == &form.host);
    let ctx = ui.ctx();
    let id = egui::Id::unique("desktop-resource-modal");
    let width = (safe.width() - 42.0).clamp(140.0, 370.0);
    let mut close = false;
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, safe.center() - ctx.content_rect().center()))
        .frame(crate::projects::square_popup_frame(ui).inner_margin(13))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.heading(if form.edit.is_some() { "Edit resource limits" } else { "New desktop" });
            ui.separator();
            egui::ScrollArea::vertical().max_height((safe.height() - 170.0).max(100.0))
                .auto_shrink([false, true]).show(ui, |ui| {
                if form.edit.is_some() {
                    ui.label(&form.name);
                    if let Some((_, label, _)) = current { ui.weak(label.as_str()); }
                } else {
                    ui.weak("Server");
                    let label = current.map_or("Choose a server", |(_, name, _)| name.as_str());
                    let button = ui.add_enabled(form.pending.is_none() && !hosts.is_empty(),
                        Button::new(label).corner_radius(0).right_text("⌄").min_size(vec2(width, 34.0)).truncate());
                    egui::Popup::menu(&button).width(width).frame(crate::projects::square_popup_frame(ui)).show(|ui| {
                        egui::ScrollArea::vertical().max_height(132.0).show(ui, |ui| {
                            for (host, name, status) in hosts {
                                if ui.add_enabled(status.state == "ready",
                                    Button::new(name.as_str()).selected(form.host == **host).corner_radius(0)).clicked()
                                {
                                    form.host.clone_from(host);
                                    form.error = None;
                                    form.maximum = None;
                                    if status.supports_resources {
                                        form.load_resources();
                                    }
                                    ui.close();
                                }
                            }
                        });
                    });
                    ui.weak("Desktop name");
                    ui.add_enabled(form.pending.is_none(), egui::TextEdit::singleline(&mut form.name)
                        .hint_text("e.g. Studio").desired_width(ui.available_width()));
                }
                let status = hosts.iter().find(|(id, _, _)| *id == &form.host).map(|(_, _, status)| status);
                let supports = status.is_some_and(|status| status.supports_resources);
                if supports && (form.edit.is_none() || form.original.is_some()) {
                    ui.separator();
                    ui.weak("Resource limits");
                    ui.add_enabled_ui(form.pending.is_none() && !form.restart_required, |ui| {
                        form.limits.show(ui, form.maximum);
                    });
                } else if status.is_some() && !supports {
                    ui.weak("Update Orb Desktop on this server to manage resource limits.");
                }
                if let Some(error) = &form.error {
                    ui.colored_label(ACCENT, error);
                    if supports && form.pending.is_none()
                        && (form.maximum.is_none() || form.edit.is_some() && form.original.is_none())
                        && ui.button("Retry loading limits").clicked()
                    {
                        form.load_resources();
                    }
                }
                if form.pending.is_some() {
                    ui.weak(status.map_or("Contacting Orb Desktop…", |status| status.message.as_str()));
                }
                if form.restart_required {
                    ui.label("Limits saved. Restart this desktop to apply the FPS or encoder changes.");
                }
            });
            let status = hosts.iter().find(|(id, _, _)| *id == &form.host).map(|(_, _, status)| status);
            let ready = status.is_some_and(|status| status.state == "ready" || status.state == "error" && form.error.is_some());
            let name = form.name.trim();
            let valid = (1..=48).contains(&name.len())
                && name.as_bytes()[0].is_ascii_alphanumeric()
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._ -".contains(&byte));
            let duplicate = status.is_some_and(|status| status.items.iter().any(|desktop| desktop.name == name));
            if form.edit.is_none() {
                if duplicate {
                    ui.colored_label(ACCENT, "A desktop with that name already exists on this server.");
                } else if !valid && !name.is_empty() {
                    ui.colored_label(ACCENT, "Use 1–48 letters, numbers, spaces, dots, dashes, or underscores. Start with a letter or number.");
                }
            }
            ui.separator();
            ui.allocate_ui_with_layout(vec2(width, 32.0), Layout::right_to_left(Align::Center), |ui| {
                let enabled = form.pending.is_none() && ready;
                if form.restart_required {
                    if ui.add_enabled(enabled, Button::new("Restart desktop")).clicked() {
                        form.submit(FormOperation::Restarting, json!({"op":"restart","id":form.edit}));
                    }
                } else if let Some(edit) = &form.edit {
                    if ui.add_enabled(enabled && form.original.is_some_and(|old| old != form.limits),
                                      Button::new("Save limits")).clicked() {
                        form.submit(FormOperation::Saving, json!({"op":"configure","id":edit,"original":form.original,"limits":form.limits}));
                    }
                } else if ui.add_enabled(enabled && valid && !duplicate,
                           Button::new("Create").fill(ACCENT)).clicked() {
                    let mut query = json!({"op":"create","name":form.name.trim()});
                    if status.is_some_and(|status| status.supports_resources) {
                        query["limits"] = json!(form.limits);
                    }
                    form.submit(FormOperation::Saving, query);
                }
                let cancel = if form.restart_required { "Later" } else if form.pending.is_some() { "Hide" } else { "Cancel" };
                if ui.button(cancel).clicked() { close = true; }
            });
        });
    let back =
        ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::BrowserBack));
    if back && modal.any_popup_open {
        egui::Popup::close_all(ctx);
    }
    close || modal.should_close() || (back && !modal.any_popup_open)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopAction {
    Open,
    EditLimits,
}

fn desktop_card(
    ui: &mut Ui,
    width: f32,
    host: &str,
    desktop: &Desktop,
    running: bool,
    enabled: bool,
) -> Option<DesktopAction> {
    let (card, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect(
        card,
        0.0,
        Color32::from_rgb(22, 22, 27),
        Stroke::new(1.0, Color32::from_gray(49)),
        egui::StrokeKind::Inside,
    );
    let row = card.shrink(10.0);
    paint_monitor(
        ui,
        row.left_center() + vec2(11.0, 0.0),
        ui.visuals().weak_text_color(),
    );
    let button = Rect::from_center_size(row.right_center() - vec2(34.0, 0.0), vec2(68.0, 38.0));
    let options = Rect::from_min_size(button.left_top() - vec2(38.0, 0.0), vec2(32.0, 38.0));
    let label_area = Rect::from_min_max(
        row.min + vec2(31.0, 0.0),
        pos2(options.left() - 10.0, row.bottom()),
    );
    let mut labels = ui.new_child(
        UiBuilder::new()
            .id_salt((host, &desktop.id, "labels"))
            .max_rect(label_area)
            .layout(Layout::top_down(Align::Min)),
    );
    labels.set_clip_rect(ui.clip_rect().intersect(label_area));
    labels
        .add(egui::Label::new(RichText::new(&desktop.name).strong()).truncate())
        .on_hover_text(&desktop.name);
    labels.colored_label(
        if running {
            GREEN
        } else {
            ui.visuals().weak_text_color()
        },
        if running {
            "● Running"
        } else {
            "○ Stopped"
        },
    );
    let button_ui = UiBuilder::new()
        .id_salt((host, &desktop.id, "action"))
        .max_rect(button);
    let mut button_ui = ui.new_child(if enabled {
        button_ui
    } else {
        button_ui.disabled()
    });
    let label = if running { "Open" } else { "Start" };
    let open = button_ui
        .place(
            button,
            Button::new(RichText::new(label).color(ACCENT)).corner_radius(0),
        )
        .clicked();
    let options = desktop_icon_button(
        ui,
        options,
        ("desktop-options", &desktop.id),
        "Desktop options",
        enabled,
    );
    for x in [-5.0, 0.0, 5.0] {
        ui.painter()
            .circle_filled(options.rect.center() + vec2(x, 0.0), 1.1, ACCENT);
    }
    let edit = egui::Popup::menu(&options)
        .frame(crate::projects::square_popup_frame(ui))
        .show(|ui| {
            let clicked = ui.button("Edit resource limits").clicked();
            if clicked {
                ui.close();
            }
            clicked
        })
        .is_some_and(|popup| popup.inner);
    if edit {
        Some(DesktopAction::EditLimits)
    } else if open {
        Some(DesktopAction::Open)
    } else {
        None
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
    pub(super) fn open(peer: &str, host: &str, desktop: &Desktop, ctx: &Context) -> Option<Self> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Shape};

    #[test]
    fn rendering_new_desktop_does_not_poll_the_previous_list_response() {
        let ctx = Context::default();
        let safe = Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 720.0));
        let host = "host".to_owned();
        let label = "Host".to_owned();
        let stale = Inventory {
            state: "ready".into(),
            supports_resources: true,
            ..Inventory::default()
        };
        let snapshots = [(&host, &label, stale)];
        let mut form = DesktopForm::new(host.clone());
        form.pending = Some(FormOperation::Loading);
        let _ = ctx.run_ui(
            RawInput { screen_rect: Some(safe), ..Default::default() },
            |ui| assert!(!desktop_modal(ui, safe, &mut form, &snapshots)),
        );
        assert!(matches!(form.pending, Some(FormOperation::Loading)));
        assert!(form.error.is_none());

        let maximum = Limits { cpu: 12.0, ram: 15671, pids: 65536, fps: 120, threaded: true };
        let response = Inventory {
            result: Some(json!({"limits":null, "maximum":maximum})),
            state: "ready".into(),
            ..Inventory::default()
        };
        assert!(!form.poll(Some(&response)));
        assert_eq!(form.maximum, Some(maximum));
        assert!(form.error.is_none());
    }

    #[test]
    fn options_menu_selects_the_clicked_desktop_on_a_shared_host() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 320.0));
        let desktops = [
            Desktop {
                id: "first".into(),
                name: "First".into(),
                state: "stopped".into(),
            },
            Desktop {
                id: "second".into(),
                name: "Second".into(),
                state: "running".into(),
            },
        ];
        let draw = |events| {
            let mut buttons = Vec::new();
            let mut selected = None;
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for desktop in &desktops {
                            let row = ui.available_rect_before_wrap();
                            buttons.push(pos2(row.right() - 100.0, row.top() + 30.0));
                            if desktop_card(
                                ui,
                                row.width(),
                                "shared-host",
                                desktop,
                                desktop.state == "running",
                                true,
                            ) == Some(DesktopAction::EditLimits)
                            {
                                selected = Some(desktop.id.as_str());
                            }
                        }
                    });
                },
            );
            let edit = output.shapes.into_iter().find_map(|clip| match clip.shape {
                Shape::Text(text) if text.galley.text() == "Edit resource limits" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            (buttons, edit, selected)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (buttons, _, _) = draw(vec![]);
        for (pos, desktop) in buttons.into_iter().zip(&desktops) {
            draw(vec![Event::PointerMoved(pos), button(pos, true)]);
            draw(vec![button(pos, false)]);
            let (_, edit, _) = draw(vec![]);
            let edit = edit.expect("the clicked desktop opens a visible options menu");
            draw(vec![Event::PointerMoved(edit), button(edit, true)]);
            let (_, _, selected) = draw(vec![button(edit, false)]);
            assert_eq!(selected, Some(desktop.id.as_str()));
            assert!(draw(vec![]).1.is_none());
        }
    }
}
