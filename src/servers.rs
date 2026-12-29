use crate::ssh_identity;
use eframe::egui::{
    self, Align2, Button, Color32, Direction, FontId, Frame, Label, Layout, Margin, Rect, RichText,
    Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, vec2,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_int},
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use winit::platform::android::activity::AndroidApp;
use zeroize::Zeroizing;

const ACCENT: Color32 = Color32::from_rgb(255, 193, 142);
const MUTED: Color32 = Color32::from_rgb(173, 169, 179);

#[link(name = "orbts")]
unsafe extern "C" {
    fn OrbPeers(buffer: *mut c_char, length: c_int) -> c_int;
    fn OrbSSHStart(
        id: *const c_char,
        user: *const c_char,
        identity: *const c_char,
        pinned: *const c_char,
        port: c_int,
        password: *const c_char,
        length: c_int,
        install: c_int,
    ) -> c_int;
    fn OrbSSHStatus(buffer: *mut c_char, length: c_int) -> c_int;
    fn OrbSSHTrust(fingerprint: *const c_char);
    fn OrbSSHCancel();
}

#[derive(Clone, Debug, Deserialize)]
struct Peer {
    id: String,
    name: String,
    ip: String,
    online: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Profile {
    username: String,
    port: u16,
    fingerprint: String,
}

struct Form {
    peer: Peer,
    username: String,
    port: String,
    password: Zeroizing<String>,
    reveal: bool,
}

enum Screen {
    List,
    Configure(Form),
    Session(Peer),
}

enum Action {
    Configure(Peer),
    Connect(Peer),
    Submit {
        peer: Peer,
        profile: Profile,
        password: Zeroizing<String>,
        install: bool,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Status {
    state: String,
    fingerprint: String,
    message: String,
}

struct Pending {
    peer: String,
    profile: Profile,
    install: bool,
}

pub(super) struct Servers {
    screen: Screen,
    root: Option<PathBuf>,
    profiles: BTreeMap<String, Profile>,
    profiles_available: bool,
    pending: Option<Pending>,
    status: Status,
    feedback: Option<String>,
}

impl Servers {
    pub(super) fn new(activity: &AndroidApp) -> Self {
        let root = activity.internal_data_path();
        let (profiles, feedback) = match root.as_ref().map(|root| load_profiles(root)) {
            Some(Ok(profiles)) => (profiles, None),
            Some(Err(_)) => (
                BTreeMap::new(),
                Some("Couldn’t read the saved SSH settings.".into()),
            ),
            None => (
                BTreeMap::new(),
                Some("Orb’s private storage is unavailable.".into()),
            ),
        };
        Self {
            screen: Screen::List,
            root,
            profiles_available: feedback.is_none(),
            profiles,
            pending: None,
            status: Status::default(),
            feedback,
        }
    }

    pub fn title(&self) -> &'static str {
        match self.screen {
            Screen::List => "Server",
            Screen::Configure(_) => "Configure SSH",
            Screen::Session(_) => "SSH connection",
        }
    }

    pub fn back(&mut self) -> bool {
        match self.screen {
            Screen::List => true,
            _ => {
                self.cancel();
                self.feedback = None;
                self.screen = Screen::List;
                false
            }
        }
    }

    fn cancel(&mut self) {
        if self.pending.take().is_some() {
            unsafe { OrbSSHCancel() };
        }
        self.status = Status::default();
    }

    fn configure(&mut self, peer: Peer) {
        let profile = self.profiles.get(&peer.id);
        self.feedback = None;
        self.screen = Screen::Configure(Form {
            peer,
            username: profile.map_or_else(String::new, |profile| profile.username.clone()),
            port: profile.map_or(22, |profile| profile.port).to_string(),
            password: Zeroizing::new(String::new()),
            reveal: false,
        });
    }

    fn begin(&mut self, peer: &Peer, mut profile: Profile, password: &[u8], install: bool) {
        if !self.profiles_available {
            self.feedback = Some(
                "Orb couldn’t read the saved SSH settings. No SSH credentials were sent.".into(),
            );
            return;
        }
        let Some(root) = &self.root else {
            self.feedback = Some("Orb’s private storage is unavailable.".into());
            return;
        };
        let path = root.join("orb-ed25519");
        if ssh_identity::ensure_public_key(&path).is_err() {
            self.feedback = Some("Couldn’t load or create Orb’s SSH key in Settings.".into());
            return;
        }
        profile.fingerprint = self
            .profiles
            .get(&peer.id)
            .filter(|saved| saved.port == profile.port)
            .map_or_else(String::new, |saved| saved.fingerprint.clone());

        let start = || {
            let id = CString::new(peer.id.as_str()).ok()?;
            let user = CString::new(profile.username.as_str()).ok()?;
            let identity = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
            let pin = CString::new(profile.fingerprint.as_str()).ok()?;
            let length = c_int::try_from(password.len()).ok()?;
            // The Go bridge copies these inputs and retains no Rust pointer.
            Some(unsafe {
                OrbSSHStart(
                    id.as_ptr(),
                    user.as_ptr(),
                    identity.as_ptr(),
                    pin.as_ptr(),
                    profile.port.into(),
                    password.as_ptr().cast(),
                    length,
                    install.into(),
                )
            })
        };
        if start() == Some(1) {
            self.feedback = None;
            self.status = Status {
                state: "working".into(),
                message: "Connecting…".into(),
                ..Status::default()
            };
            self.pending = Some(Pending {
                peer: peer.id.clone(),
                profile,
                install,
            });
            if !install {
                self.screen = Screen::Session(peer.clone());
            }
        } else {
            self.feedback =
                Some("Couldn’t start SSH. Check that the device is online and try again.".into());
        }
    }

    fn poll(&mut self, ui: &Ui) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        self.status = native_json(OrbSSHStatus).unwrap_or_default();

        match self.status.state.as_str() {
            "installed" | "connected" if !self.status.fingerprint.is_empty() => {
                let changed = pending.profile.fingerprint != self.status.fingerprint
                    || self.profiles.get(&pending.peer).is_none_or(|old| {
                        old.username != pending.profile.username || old.port != pending.profile.port
                    });
                pending
                    .profile
                    .fingerprint
                    .clone_from(&self.status.fingerprint);
                if changed {
                    self.profiles
                        .insert(pending.peer.clone(), pending.profile.clone());
                    if self
                        .root
                        .as_ref()
                        .is_none_or(|root| save_profiles(root, &self.profiles).is_err())
                    {
                        self.feedback = Some(
                            "SSH sign-in worked, but Orb couldn’t save the connection settings."
                                .into(),
                        );
                    }
                }
                if pending.install && self.status.state == "installed" {
                    self.pending = None;
                    self.screen = Screen::List;
                    if self.feedback.is_none() {
                        self.feedback =
                            Some("SSH key installed and key-based sign-in verified.".into());
                    }
                }
            }
            "error" => {
                self.pending = None;
                self.feedback = Some(self.status.message.clone());
            }
            "idle" => {
                self.pending = None;
                self.feedback = Some("The SSH connection ended.".into());
            }
            _ => {}
        }
    }

    pub fn show(&mut self, ui: &mut Ui, tailnet_connected: bool) {
        self.poll(ui);
        if let Some(message) = &self.feedback {
            ui.colored_label(MUTED, message);
            ui.add_space(8.0);
        }
        let mut action = None;
        match &mut self.screen {
            Screen::List => {
                let peers = native_json::<Option<Vec<Peer>>>(OrbPeers)
                    .flatten()
                    .unwrap_or_default();
                if peers.is_empty() {
                    ui.label(if tailnet_connected {
                        "No Tailscale devices are visible to Orb."
                    } else {
                        "Connect to Tailscale in Settings to see your devices."
                    });
                }
                ui.ctx().request_repaint_after(Duration::from_secs(2));
                for peer in peers {
                    match peer_card(ui, &peer) {
                        Some(true) => action = Some(Action::Connect(peer)),
                        Some(false) => action = Some(Action::Configure(peer)),
                        None => {}
                    }
                    ui.add_space(8.0);
                }
            }
            Screen::Configure(form) => {
                device_header(ui, &form.peer);
                ui.add_space(14.0);
                let enabled = self.pending.is_none();
                ui.add_enabled_ui(enabled, |ui| {
                    field(ui, "Username", &mut form.username, "e.g. renz", false);
                    field(ui, "SSH port", &mut form.port, "22", false);
                    field(
                        ui,
                        "Password",
                        &mut form.password,
                        "SSH password",
                        !form.reveal,
                    );
                    ui.checkbox(&mut form.reveal, "Show password");
                    ui.colored_label(MUTED, "Used once to install Orb’s public key.");
                    ui.add_space(8.0);
                    let port = form
                        .port
                        .trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|port| *port > 0);
                    let valid = port.is_some() && !form.username.trim().is_empty();
                    let width = ui.available_width();
                    let install = action_button(
                        ui,
                        width,
                        "Install SSH key",
                        true,
                        valid && !form.password.is_empty(),
                    );
                    let use_key = action_button(ui, width, "Use an installed key", false, valid);
                    if (install || use_key)
                        && let Some(port) = port
                    {
                        action = Some(Action::Submit {
                            peer: form.peer.clone(),
                            profile: Profile {
                                username: form.username.trim().into(),
                                port,
                                fingerprint: String::new(),
                            },
                            password: std::mem::take(&mut form.password),
                            install,
                        });
                        form.reveal = false;
                    }
                });
            }
            Screen::Session(peer) => {
                device_header(ui, peer);
                ui.add_space(12.0);
                if self.status.state == "connected" {
                    ui.label("Connected with Orb’s SSH key.");
                    if ui.button("Disconnect").clicked() {
                        self.cancel();
                        self.screen = Screen::List;
                    }
                }
            }
        }

        match action {
            Some(Action::Configure(peer)) => self.configure(peer),
            Some(Action::Connect(peer)) => {
                if let Some(profile) = self.profiles.get(&peer.id).cloned() {
                    self.begin(&peer, profile, &[], false);
                } else {
                    self.configure(peer);
                }
            }
            Some(Action::Submit {
                peer,
                profile,
                password,
                install,
            }) => {
                self.begin(&peer, profile, password.as_bytes(), install);
            }
            None => {}
        }
        if self.pending.is_some() && self.status.state == "working" {
            ui.colored_label(MUTED, &self.status.message);
            if ui.button("Cancel").clicked() {
                self.cancel();
            }
        }
        if self.pending.is_some() && self.status.state == "verify" {
            self.verify(ui);
        }
    }

    fn verify(&mut self, ui: &Ui) {
        let fingerprint = self.status.fingerprint.clone();
        let modal =
            egui::Modal::new(egui::Id::unique("verify-ssh-fingerprint")).show(ui.ctx(), |ui| {
                ui.set_max_width(280.0);
                ui.strong("Verify SSH host");
                ui.label(
                    "Compare this fingerprint with the one from your server before continuing.",
                );
                ui.add(
                    Label::new(RichText::new(&fingerprint).monospace())
                        .wrap()
                        .selectable(true),
                );
                ui.horizontal_wrapped(|ui| {
                    (
                        ui.button("Cancel").clicked(),
                        ui.button("Trust and continue").clicked(),
                    )
                })
                .inner
            });
        if modal.inner.0 || modal.should_close() {
            self.cancel();
            self.feedback = Some("SSH connection canceled.".into());
        } else if modal.inner.1
            && let Ok(value) = CString::new(fingerprint)
        {
            unsafe { OrbSSHTrust(value.as_ptr()) };
            self.status.state = "working".into();
            self.status.message = "Signing in…".into();
        }
    }
}

fn native_json<T: DeserializeOwned>(
    read: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
) -> Option<T> {
    let mut buf = vec![0u8; 4096];
    loop {
        let count = unsafe { read(buf.as_mut_ptr().cast(), c_int::try_from(buf.len()).ok()?) };
        if count > 0 {
            return serde_json::from_slice(buf.get(..count as usize)?).ok();
        }
        if count >= 0 {
            return None;
        }
        buf.resize(count.unsigned_abs() as usize, 0);
    }
}

fn load_profiles(root: &Path) -> io::Result<BTreeMap<String, Profile>> {
    match fs::read(root.join("ssh-profiles.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

fn save_profiles(root: &Path, profiles: &BTreeMap<String, Profile>) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut staged, profiles)?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    staged.persist(root.join("ssh-profiles.json"))?;
    Ok(())
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, secret: bool) {
    let label = ui.colored_label(MUTED, label);
    let width = ui.available_width();
    ui.add(
        TextEdit::singleline(value)
            .hint_text(RichText::new(hint).color(Color32::from_gray(142)))
            .password(secret)
            .margin(Margin::symmetric(10, 5))
            .desired_width(width)
            .min_size(vec2(0.0, 42.0))
            .align(Align2::LEFT_CENTER),
    )
    .labelled_by(label.id);
    ui.add_space(8.0);
}

fn peer_card(ui: &mut Ui, peer: &Peer) -> Option<bool> {
    Frame::NONE
        .fill(Color32::from_rgb(22, 22, 27))
        .stroke(Stroke::new(1.0, Color32::from_gray(49)))
        .corner_radius(12.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            device_header(ui, peer);
            ui.add_space(8.0);
            let width = (ui.available_width() - 8.0) / 2.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let configure = action_button(ui, width, "Configure", false, true);
                let connect = action_button(ui, width, "Connect", true, peer.online);
                if configure {
                    Some(false)
                } else if connect {
                    Some(true)
                } else {
                    None
                }
            })
            .inner
        })
        .inner
}

fn device_header(ui: &mut Ui, peer: &Peer) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let center = row.left_center() + vec2(12.0, 0.0);
    for y in [-5.0, 5.0] {
        let tray = Rect::from_center_size(center + vec2(0.0, y), vec2(22.0, 8.0));
        ui.painter()
            .rect_stroke(tray, 2.0, Stroke::new(1.2, MUTED), StrokeKind::Inside);
        ui.painter()
            .circle_filled(tray.right_center() - vec2(4.0, 0.0), 1.1, MUTED);
    }
    let status = if peer.online { "Online" } else { "Offline" };
    let right = ui.painter().text(
        row.right_center(),
        Align2::RIGHT_CENTER,
        status,
        FontId::proportional(12.0),
        MUTED,
    );
    ui.painter().circle_filled(
        right.left_center() - vec2(8.0, 0.0),
        3.0,
        if peer.online {
            Color32::from_rgb(121, 205, 152)
        } else {
            Color32::from_gray(130)
        },
    );
    let left = row.left() + 34.0;
    let max = (right.left() - 19.0 - left).max(0.0);
    for (text, y, font, color) in [
        (
            &peer.name,
            -9.0,
            FontId::proportional(16.0),
            ui.visuals().strong_text_color(),
        ),
        (&peer.ip, 9.0, FontId::monospace(11.0), MUTED),
    ] {
        let mut job = egui::text::LayoutJob::simple_singleline(text.clone(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            egui::pos2(left, row.center().y + y - galley.size().y / 2.0),
            galley,
            color,
        );
    }
}

fn action_button(ui: &mut Ui, width: f32, label: &str, primary: bool, enabled: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(1.0), 44.0), Sense::hover());
    let mut button = Button::new(RichText::new(label).color(if primary {
        ACCENT
    } else {
        ui.visuals().strong_text_color()
    }))
    .corner_radius(8.0);
    if primary {
        button = button
            .fill(Color32::from_rgb(56, 42, 38))
            .stroke(Stroke::new(1.0, Color32::from_rgb(100, 73, 63)));
    }
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(Direction::TopDown)),
        |ui| ui.add_enabled(enabled, button),
    )
    .inner
    .clicked()
}
