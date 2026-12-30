use crate::OrbPlatform;
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, Ui, vec2};
#[cfg(target_os = "android")]
use eframe::egui::{Frame, Margin, Stroke};
#[cfg(target_os = "android")]
use jni::{jni_sig, jni_str, objects::JObject};
use serde::Deserialize;
use std::{
    ffi::{CString, c_char, c_int},
    fs, io,
    path::PathBuf,
    time::Duration,
};

#[cfg_attr(target_os = "android", link(name = "orbts"))]
unsafe extern "C" {
    fn OrbStart(root: *const c_char) -> c_int;
    fn OrbStop();
    fn OrbStatus(buffer: *mut c_char, length: c_int) -> c_int;
    fn OrbRequestLogin();
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Status {
    state: State,
    ip: String,
    login: String,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    #[default]
    Disconnected,
    Connecting,
    Offline,
    Reconnecting,
    Login,
    Approval,
    Connected,
    Stopping,
    Error,
}

impl State {
    fn label(&self) -> &'static str {
        match self {
            Self::Disconnected => "Not connected",
            Self::Connecting => "Connecting…",
            Self::Offline => "No network",
            Self::Reconnecting => "Reconnecting…",
            Self::Login => "Sign-in required",
            Self::Approval => "Awaiting approval",
            Self::Connected => "Connected",
            Self::Stopping => "Disconnecting…",
            Self::Error => "Couldn’t connect",
        }
    }
}

#[cfg(target_os = "android")]
const NODE_NAME: &str = "orb-android";
#[cfg(target_os = "linux")]
const NODE_NAME: &str = "orb-linux";

#[derive(Default)]
pub(super) struct Tailnet {
    root: Option<PathBuf>,
    enabled: bool,
    status: Status,
    open_login: bool,
    request_sent: bool,
    confirm_forget: bool,
    forgetting: bool,
    error: Option<&'static str>,
}

impl Tailnet {
    pub fn new(activity: &OrbPlatform) -> Self {
        let root = activity.internal_data_path();
        let enabled = root
            .as_ref()
            .is_some_and(|path| path.join("tailnet-enabled").is_file());
        let mut tailnet = Self {
            root,
            enabled,
            ..Self::default()
        };
        if enabled {
            tailnet.start();
        }
        tailnet
    }

    fn start(&mut self) {
        self.error = None;
        let Some(root) = self.root.as_ref() else {
            self.error = Some("Orb’s private storage is unavailable.");
            return;
        };
        let path = root.join("tailnet");
        let Ok(path) = CString::new(path.as_os_str().as_encoded_bytes()) else {
            self.error = Some("Orb’s private storage path is invalid.");
            return;
        };
        // The Go bridge copies the path before starting its worker.
        if unsafe { OrbStart(path.as_ptr()) } == 1 {
            self.status.state = State::Connecting;
        } else {
            self.error = Some("Couldn’t start Tailscale. Try again.");
        }
    }

    fn connect(&mut self) {
        self.open_login = true;
        self.request_sent = false;
        let Some(root) = &self.root else {
            self.error = Some("Orb’s private storage is unavailable.");
            return;
        };
        if fs::write(root.join("tailnet-enabled"), []).is_err() {
            self.error = Some("Couldn’t save your connection preference.");
            return;
        }
        self.enabled = true;
        self.start();
    }

    fn disconnect(&mut self) -> bool {
        let Some(root) = &self.root else {
            self.error = Some("Orb’s private storage is unavailable.");
            return false;
        };
        if let Err(error) = fs::remove_file(root.join("tailnet-enabled"))
            && error.kind() != io::ErrorKind::NotFound
        {
            self.error = Some("Couldn’t save your connection preference.");
            return false;
        }
        self.enabled = false;
        self.open_login = false;
        self.error = None;
        unsafe { OrbStop() };
        true
    }

    fn forget(&mut self) {
        self.forgetting = self.disconnect();
    }

    pub fn poll(&mut self, ctx: &egui::Context, activity: &OrbPlatform, settings_open: bool) {
        if !settings_open && !self.open_login && !self.forgetting {
            return;
        }
        let mut buffer = [0u8; 4096];
        // The native bridge writes at most buffer.len() bytes and retains no reference.
        let count = unsafe { OrbStatus(buffer.as_mut_ptr().cast(), buffer.len() as c_int) };
        if count > 0
            && let Ok(status) = serde_json::from_slice(&buffer[..count as usize])
        {
            self.status = status;
        }
        if self.forgetting && matches!(self.status.state, State::Disconnected | State::Error) {
            self.forgetting = false;
            if let Some(root) = &self.root
                && let Err(error) = fs::remove_dir_all(root.join("tailnet"))
                && error.kind() != io::ErrorKind::NotFound
            {
                self.error = Some("Couldn’t clear the saved Tailscale device.");
            }
        }
        if self.status.state == State::Connected {
            self.open_login = false;
            self.error = None;
        } else if self.status.state == State::Error || self.error.is_some() {
            self.open_login = false;
        }
        if self.open_login && self.status.state == State::Login {
            if self
                .status
                .login
                .starts_with("https://login.tailscale.com/")
            {
                self.open_login = false;
                if !matches!(open_login(activity, &self.status.login), Ok(true)) {
                    self.error = Some("Couldn’t open Tailscale sign-in. Tap Sign in to retry.");
                }
            } else if !self.request_sent {
                self.request_sent = true;
                unsafe { OrbRequestLogin() };
            }
        }
        if settings_open || self.open_login || self.forgetting {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    pub(super) fn state(&self) -> &State {
        &self.status.state
    }

    pub fn connected(&self) -> bool {
        self.status.state == State::Connected
    }

    pub fn show(&mut self, ui: &mut Ui) {
        #[cfg(target_os = "android")]
        let accent = Color32::from_rgb(255, 193, 142);
        #[cfg(target_os = "android")]
        let frame = Frame::NONE
            .fill(Color32::from_rgb(22, 22, 27))
            .stroke(Stroke::new(1.0, Color32::from_gray(49)))
            .corner_radius(12.0)
            .inner_margin(Margin::same(16));
        #[cfg(target_os = "linux")]
        let frame = crate::linux::settings::panel();
        frame.show(ui, |ui| {
            #[cfg(target_os = "android")]
            {
                let state = &self.status.state;
                let status_color = if *state == State::Connected {
                    Color32::from_rgb(135, 212, 164)
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.horizontal(|ui| {
                    let (mark, _) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
                    for y in 0..3 {
                        for x in 0..3 {
                            let dot = mark.center()
                                + vec2((x as f32 - 1.0) * 6.0, (y as f32 - 1.0) * 6.0);
                            let gray = if y == 1 || (y == 2 && x == 1) {
                                205
                            } else {
                                87
                            };
                            ui.painter()
                                .circle_filled(dot, 2.0, Color32::from_gray(gray));
                        }
                    }
                    ui.label(RichText::new("Tailscale").size(19.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(state.label()).size(12.0).color(status_color));
                        let (dot, _) =
                            ui.allocate_exact_size(vec2(7.0, 12.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0, status_color);
                    });
                });

                ui.add_space(6.0);
                let description = match state {
                    State::Connected => format!("{NODE_NAME} · {}", self.status.ip),
                    State::Offline => "Orb will reconnect when your network returns.".into(),
                    State::Approval => {
                        format!("Approve {NODE_NAME} in the Tailscale admin console.")
                    }
                    _ => "Connect Orb to your devices.".into(),
                };
                ui.weak(description);
                if let Some(error) = self.error {
                    ui.colored_label(accent, error);
                }
                ui.add_space(10.0);

                self.connection_action(ui);
            }
            #[cfg(target_os = "linux")]
            {
                ui.set_min_width(ui.available_width());
                if ui.available_width() >= 480.0 {
                    ui.horizontal(|ui| {
                        self.linux_details(ui);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            self.connection_action(ui)
                        });
                    });
                } else {
                    self.linux_details(ui);
                    ui.add_space(8.0);
                    self.connection_action(ui);
                }
            }
            #[cfg(target_os = "linux")]
            if self.status.state == State::Login
                && self
                    .status
                    .login
                    .starts_with("https://login.tailscale.com/")
                && ui.small_button("Copy sign-in link").clicked()
            {
                ui.ctx().copy_text(self.status.login.clone());
            }
            if self.enabled
                && matches!(self.status.state, State::Login | State::Error)
                && ui.small_button("Disconnect").clicked()
            {
                self.disconnect();
            }
            let saved = self
                .root
                .as_ref()
                .is_some_and(|root| root.join("tailnet/tailscaled.state").is_file());
            if saved && !self.forgetting && ui.small_button("Forget device").clicked() {
                self.confirm_forget = true;
            }
        });
        if self.confirm_forget {
            let modal = egui::Modal::new(egui::Id::unique("forget-tailnet")).show(ui.ctx(), |ui| {
                ui.set_max_width(260.0);
                ui.strong("Forget this device?");
                ui.label(
                    "Orb will clear its saved Tailscale identity. You’ll need to sign in again.",
                );
                ui.horizontal(|ui| {
                    (
                        ui.button("Cancel").clicked(),
                        ui.button("Forget device").clicked(),
                    )
                })
                .inner
            });
            if modal.inner.1 {
                self.forget();
            }
            if modal.inner.0 || modal.inner.1 || modal.should_close() {
                self.confirm_forget = false;
            }
        }
    }
    #[cfg(target_os = "linux")]
    fn linux_details(&self, ui: &mut Ui) {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
                for row in -1..=1 {
                    for column in -1..=1 {
                        ui.painter().circle_filled(
                            icon.center() + vec2(column as f32 * 5.0, row as f32 * 5.0),
                            1.5,
                            crate::SIDEBAR_TEXT,
                        );
                    }
                }
                ui.label(RichText::new("Tailscale").size(22.0).strong());
            });
            ui.label("Dedicated Orb device");
            ui.horizontal_wrapped(|ui| {
                let status_color = if self.connected() {
                    Color32::from_rgb(135, 212, 164)
                } else {
                    crate::SIDEBAR_MUTED
                };
                ui.colored_label(status_color, self.status.state.label());
                ui.separator();
                ui.label(NODE_NAME);
                if self.connected() {
                    ui.monospace(&self.status.ip);
                }
            });
            if self.status.state == State::Approval {
                ui.label(format!(
                    "Approve {NODE_NAME} in the Tailscale admin console."
                ));
            }
            if let Some(error) = self.error {
                ui.colored_label(crate::SIDEBAR_ACCENT, error);
            }
        });
    }

    fn connection_action(&mut self, ui: &mut Ui) {
        let state = self.status.state;
        let label = match state {
            State::Login => "Sign in to Tailscale",
            State::Error => "Retry connection",
            State::Disconnected => "Connect to Tailscale",
            State::Stopping => "Disconnecting…",
            _ => "Disconnect",
        };
        #[cfg(target_os = "android")]
        let button = Button::new(RichText::new(label).color(crate::SIDEBAR_ACCENT).strong())
            .min_size(vec2(ui.available_width(), 44.0))
            .corner_radius(9.0);
        #[cfg(target_os = "linux")]
        let button = Button::new(
            RichText::new(label)
                .color(Color32::from_rgb(31, 23, 19))
                .strong(),
        )
        .fill(crate::SIDEBAR_ACCENT)
        .min_size(vec2(164.0_f32.min(ui.available_width()), 38.0))
        .corner_radius(9.0);
        if ui
            .add_enabled(state != State::Stopping && !self.forgetting, button)
            .clicked()
        {
            match state {
                State::Login => {
                    self.open_login = true;
                    self.request_sent = false;
                    self.error = None;
                }
                State::Disconnected | State::Error => self.connect(),
                _ => {
                    self.disconnect();
                }
            }
        }
    }
}

#[cfg(target_os = "android")]
fn open_login(activity: &OrbPlatform, url: &str) -> jni::errors::Result<bool> {
    // The running NativeActivity owns the borrowed VM and activity references.
    let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
    let raw = activity.activity_as_ptr() as jni::sys::jobject;
    vm.attach_current_thread(|env| {
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        let url = env.new_string(url)?;
        env.call_method(
            activity,
            jni_str!("openTailnetLogin"),
            jni_sig!("(Ljava/lang/String;)Z"),
            &[(&url).into()],
        )?
        .z()
    })
}

#[cfg(target_os = "linux")]
fn open_login(_: &OrbPlatform, url: &str) -> io::Result<bool> {
    let mut browser = std::process::Command::new("xdg-open").arg(url).spawn()?;
    std::thread::spawn(move || {
        let _ = browser.wait();
    });
    Ok(true)
}
