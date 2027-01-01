use crate::{save_json, ssh_identity, tailnet::State as TailnetState};
use eframe::egui::{
    self, Align, Align2, Button, Color32, Direction, FontId, Frame, Label, Layout, Margin, Rect,
    RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, vec2,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CString, c_char, c_int},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const ACCENT: Color32 = Color32::from_rgb(255, 193, 142);
const CONNECTED: Color32 = Color32::from_rgb(121, 205, 152);
const MUTED: Color32 = Color32::from_rgb(173, 169, 179);

#[cfg_attr(target_os = "android", link(name = "orbts"))]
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
    fn OrbSSHStatus(id: *const c_char, buffer: *mut c_char, length: c_int) -> c_int;
    fn OrbSSHTrust(id: *const c_char, fingerprint: *const c_char);
    fn OrbSSHCancel(id: *const c_char);
    fn OrbDesktopAction(id: *const c_char, action: *const c_char) -> c_int;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Peer {
    id: String,
    name: String,
    ip: String,
    #[serde(default, skip_serializing)]
    online: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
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

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SavedScreen {
    List,
    Configure(Peer),
    Session(Peer),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ServerFilter {
    All,
    #[default]
    Connected,
    Online,
    Offline,
}

impl ServerFilter {
    fn includes(self, peer: &Peer, connected: bool) -> bool {
        match self {
            Self::All => true,
            Self::Connected => connected,
            Self::Online => !connected && peer.online,
            Self::Offline => !connected && !peer.online,
        }
    }
}

pub(super) fn server_search_id() -> egui::Id {
    egui::Id::unique("server-list-search")
}

enum Action {
    Configure(Peer),
    Connect(Peer),
    OpenSession(Peer),
    Disconnect(String),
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
    retryable: bool,
    fingerprint: String,
    message: String,
    vitals: Option<Vitals>,
    vitals_unavailable: bool,
    desktop: Option<DesktopStatus>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DesktopStatus {
    state: String,
    version: String,
    message: String,
    ready: bool,
}

struct Session {
    peer: Peer,
    profile: Profile,
    status: Status,
    history: History,
}

pub(super) struct Servers {
    screen: Screen,
    root: Option<PathBuf>,
    profiles: BTreeMap<String, Profile>,
    profiles_available: bool,
    sessions: BTreeMap<String, Session>,
    remembered: BTreeMap<String, Peer>,
    resume_legacy: bool,
    retry_after: BTreeMap<String, Option<Instant>>,
    feedback: Option<String>,
    query: String,
    filter: ServerFilter,
}

impl Servers {
    pub(super) fn new(root: Option<PathBuf>) -> Self {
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
        let saved_path = root.as_ref().map(|path| path.join("ssh-connections.json"));
        let resume_legacy = saved_path.as_ref().is_some_and(|path| !path.exists());
        let remembered = saved_path
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let filter = if cfg!(target_os = "linux") && profiles.is_empty() {
            ServerFilter::All
        } else {
            ServerFilter::default()
        };
        Self {
            screen: Screen::List,
            root,
            profiles_available: feedback.is_none(),
            profiles,
            sessions: BTreeMap::new(),
            remembered,
            resume_legacy,
            retry_after: BTreeMap::new(),
            feedback,
            query: String::new(),
            filter,
        }
    }

    pub(super) fn saved_screen(&self) -> SavedScreen {
        let saved_peer = |peer: &Peer| Peer {
            online: false,
            ..peer.clone()
        };
        match &self.screen {
            Screen::List => SavedScreen::List,
            Screen::Configure(form) => SavedScreen::Configure(saved_peer(&form.peer)),
            Screen::Session(peer) => SavedScreen::Session(saved_peer(peer)),
        }
    }

    pub(super) fn restore_screen(&mut self, screen: &SavedScreen) {
        match screen {
            SavedScreen::List => self.screen = Screen::List,
            SavedScreen::Configure(peer) => self.configure(peer.clone()),
            SavedScreen::Session(peer) => {
                if self.resume_legacy
                    && self
                        .profiles
                        .get(&peer.id)
                        .is_some_and(|profile| !profile.fingerprint.is_empty())
                {
                    self.remembered.insert(peer.id.clone(), peer.clone());
                    self.save_connections();
                }
                self.screen = Screen::Session(peer.clone());
            }
        }
    }

    pub fn title(&self) -> &'static str {
        match self.screen {
            Screen::List => "Server",
            Screen::Configure(_) => "Configure SSH",
            Screen::Session(_) => "SSH connection",
        }
    }

    fn displayed_peer(&self) -> Option<&str> {
        match &self.screen {
            Screen::List => None,
            Screen::Configure(form) => Some(&form.peer.id),
            Screen::Session(peer) => Some(&peer.id),
        }
    }

    pub fn is_nested(&self) -> bool {
        self.displayed_peer().is_some()
    }

    pub fn back(&mut self) {
        let Some(id) = self.displayed_peer().map(str::to_owned) else {
            return;
        };
        if !self.remembered.contains_key(&id)
            && self
                .sessions
                .get(&id)
                .is_some_and(|session| session.status.state != "connected")
        {
            self.cancel(&id);
        }
        self.feedback = None;
        self.screen = Screen::List;
    }

    fn cancel(&mut self, id: &str) {
        if self.sessions.remove(id).is_some()
            && let Ok(id) = CString::new(id)
        {
            unsafe { OrbSSHCancel(id.as_ptr()) };
        }
    }

    fn disconnect(&mut self, id: &str) {
        self.cancel(id);
        self.retry_after.remove(id);
        if self.remembered.remove(id).is_some() {
            self.save_connections();
        }
    }

    fn save_connections(&mut self) {
        if self.root.as_ref().is_none_or(|root| {
            save_json(&root.join("ssh-connections.json"), &self.remembered).is_err()
        }) {
            self.feedback = Some("Orb couldn’t save the SSH reconnect preference.".into());
        }
    }

    pub(super) fn connected_hosts(&self) -> Vec<(String, String)> {
        self.sessions
            .values()
            .filter(|session| session.status.state == "connected")
            .map(|session| (session.peer.id.clone(), session.peer.name.clone()))
            .collect()
    }

    pub(super) fn project_connection(&self, host: &str) -> Option<&str> {
        self.sessions
            .get(host)
            .map(|session| session.status.state.as_str())
    }

    pub(super) fn remembers_host(&self, host: &str) -> bool {
        self.remembered.contains_key(host)
    }

    pub(super) fn has_connections(&self) -> bool {
        !self.sessions.is_empty() || !self.remembered.is_empty()
    }

    pub(super) fn project_connections_pending(&self) -> bool {
        self.sessions
            .values()
            .any(|session| session.status.state == "working")
            || (!self.remembered.is_empty()
                && known_peers().iter().any(|peer| {
                    peer.online
                        && self.remembered.contains_key(&peer.id)
                        && !self.sessions.contains_key(&peer.id)
                        && !self.retry_after.get(&peer.id).is_some_and(Option::is_none)
                }))
    }

    pub(super) fn tick(&mut self, ctx: &egui::Context, tailnet_connected: bool) {
        self.poll(ctx);
        if self.remembered.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        if !tailnet_connected {
            return;
        }
        let now = Instant::now();
        for peer in known_peers() {
            if !peer.online
                || !self.remembered.contains_key(&peer.id)
                || self.sessions.contains_key(&peer.id)
                || self
                    .retry_after
                    .get(&peer.id)
                    .is_some_and(|retry| retry.is_none_or(|at| at > now))
                || matches!(&self.screen, Screen::Configure(form) if form.peer.id == peer.id)
            {
                continue;
            }
            let Some(profile) = self
                .profiles
                .get(&peer.id)
                .cloned()
                .filter(|profile| !profile.fingerprint.is_empty())
            else {
                self.retry_after.insert(peer.id, None);
                continue;
            };
            self.retry_after
                .insert(peer.id.clone(), Some(now + Duration::from_secs(20)));
            self.begin(&peer, profile, &[], false, true);
        }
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

    fn begin(
        &mut self,
        peer: &Peer,
        mut profile: Profile,
        password: &[u8],
        install: bool,
        background: bool,
    ) {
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
        if background && !path.is_file() {
            self.retry_after.insert(peer.id.clone(), None);
            return;
        }
        if !background && ssh_identity::ensure_public_key(&path).is_err() {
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
            if !background {
                self.feedback = None;
            }
            self.sessions.insert(
                peer.id.clone(),
                Session {
                    peer: peer.clone(),
                    profile,
                    status: Status {
                        state: "working".into(),
                        message: "Connecting…".into(),
                        ..Status::default()
                    },
                    history: History::default(),
                },
            );
            if !install && !background {
                self.screen = Screen::Session(peer.clone());
            }
        } else if !background {
            self.feedback =
                Some("Couldn’t start SSH. Check that the device is online and try again.".into());
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let displayed = self.displayed_peer().map(str::to_owned);
        let mut completed = Vec::new();
        let mut profiles_changed = false;
        let mut connections_changed = false;
        for (id, session) in &mut self.sessions {
            let Ok(id_c) = CString::new(id.as_str()) else {
                continue;
            };
            ctx.request_repaint_after(Duration::from_millis(
                if session.status.state == "connected" {
                    750
                } else {
                    250
                },
            ));
            let Some(status) =
                native_json(|buf, size| unsafe { OrbSSHStatus(id_c.as_ptr(), buf, size) })
            else {
                continue;
            };
            session.status = status;
            if let Some(reading) = &session.status.vitals {
                session.history.record(reading);
            }
            match session.status.state.as_str() {
                "installed" | "connected" => {
                    if !session.status.fingerprint.is_empty() {
                        session
                            .profile
                            .fingerprint
                            .clone_from(&session.status.fingerprint);
                        if self.profiles.get(id) != Some(&session.profile) {
                            self.profiles.insert(id.clone(), session.profile.clone());
                            profiles_changed = true;
                        }
                    }
                    if session.status.state == "connected"
                        && !session.profile.fingerprint.is_empty()
                    {
                        self.retry_after.remove(id);
                        if !self.remembered.contains_key(id) {
                            self.remembered.insert(
                                id.clone(),
                                Peer {
                                    online: false,
                                    ..session.peer.clone()
                                },
                            );
                            connections_changed = true;
                        }
                    }
                    if session.status.state == "installed" {
                        completed.push(id.clone());
                        if displayed.as_ref() == Some(id) {
                            self.screen = Screen::List;
                            self.feedback =
                                Some("SSH key installed and key-based sign-in verified.".into());
                        }
                    }
                }
                "error" | "idle" => {
                    completed.push(id.clone());
                    if self.remembered.contains_key(id) {
                        let retry = (session.status.state == "idle" || session.status.retryable)
                            .then(|| Instant::now() + Duration::from_secs(10));
                        if retry.is_none() || !self.retry_after.contains_key(id) {
                            self.retry_after.insert(id.clone(), retry);
                        }
                    }
                    let message = if session.status.message.is_empty() {
                        "The SSH connection ended."
                    } else {
                        &session.status.message
                    };
                    self.feedback = Some(format!("{} · {message}", session.peer.name));
                }
                _ => {}
            }
        }
        for id in completed {
            self.cancel(&id);
        }
        if profiles_changed
            && self
                .root
                .as_ref()
                .is_none_or(|root| save_profiles(root, &self.profiles).is_err())
        {
            self.feedback =
                Some("SSH sign-in worked, but Orb couldn’t save the connection settings.".into());
        }
        if connections_changed {
            self.save_connections();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        tailnet: &TailnetState,
        #[cfg(target_os = "android")] activity: &crate::OrbPlatform,
    ) -> bool {
        let tailnet_connected = *tailnet == TailnetState::Connected;
        if let Some(message) = &self.feedback {
            ui.colored_label(MUTED, message);
            ui.add_space(8.0);
        }
        let mut action = None;
        match &mut self.screen {
            Screen::List => {
                let changed = server_filters(ui, &mut self.query, &mut self.filter);
                let snapshot = tailnet_connected.then(peer_snapshot).flatten();
                let ready = snapshot.is_some();
                let peers = snapshot.unwrap_or_default();
                let connected = self
                    .sessions
                    .values()
                    .filter(|session| session.status.state == "connected");
                let query = self.query.trim().to_lowercase();
                let matches = |peer: &Peer, connected| {
                    self.filter.includes(peer, connected) && name_or_ip_matches(peer, &query)
                };
                let no_servers = peers.is_empty()
                    && self.remembered.is_empty()
                    && connected.clone().next().is_none();
                let notice = !tailnet_connected || !ready || no_servers;
                let mut rows = egui::ScrollArea::vertical()
                    .id_salt("server-list-cards")
                    .max_height(ui.available_height().max(0.0))
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, false]);
                if changed {
                    rows = rows.vertical_scroll_offset(0.0);
                }
                let open_settings = rows
                    .show(ui, |ui| {
                        if notice && server_notice(ui, tailnet, ready) {
                            return true;
                        }
                        let mut has_connected = false;
                        for session in connected.filter(|session| matches(&session.peer, true)) {
                            action =
                                peer_card(ui, &session.peer, true, None, true).or(action.take());
                            ui.add_space(8.0);
                            has_connected = true;
                        }
                        let mut has_available = false;
                        let mut show_available = |ui: &mut Ui, peer: &Peer, reconnect, enabled| {
                            if has_connected && !has_available {
                                ui.separator();
                                ui.add_space(6.0);
                            }
                            action =
                                peer_card(ui, peer, false, reconnect, enabled).or(action.take());
                            ui.add_space(8.0);
                            has_available = true;
                        };
                        for (id, saved) in &self.remembered {
                            if self
                                .sessions
                                .get(id)
                                .is_some_and(|session| session.status.state == "connected")
                            {
                                continue;
                            }
                            let visible = peers.iter().find(|peer| &peer.id == id);
                            let mut peer = visible.unwrap_or(saved).clone();
                            peer.online = visible.is_some_and(|peer| peer.online);
                            if !matches(&peer, false) {
                                continue;
                            }
                            let label = if self.retry_after.get(id).is_some_and(Option::is_none) {
                                "Reconnect paused"
                            } else if self.sessions.contains_key(id) {
                                "Reconnecting"
                            } else {
                                "Waiting to reconnect"
                            };
                            show_available(ui, &peer, Some(label), true);
                        }
                        for peer in peers.iter().filter(|peer| {
                            !self.remembered.contains_key(&peer.id)
                                && self
                                    .sessions
                                    .get(&peer.id)
                                    .is_none_or(|session| session.status.state != "connected")
                                && matches(peer, false)
                        }) {
                            show_available(ui, peer, None, !self.sessions.contains_key(&peer.id));
                        }
                        if !has_connected && !has_available && !no_servers {
                            let message =
                                if self.filter == ServerFilter::Connected && query.is_empty() {
                                    "No active SSH connections. Select All to see your servers."
                                } else {
                                    "No servers match your search or filter."
                                };
                            ui.colored_label(MUTED, message);
                        }
                        false
                    })
                    .inner;
                if open_settings {
                    return true;
                }
                ui.ctx().request_repaint_after(Duration::from_secs(2));
            }
            Screen::Configure(form) => {
                refresh_peer(ui, &mut form.peer);
                device_header(ui, &form.peer, false);
                ui.add_space(14.0);
                let enabled = !self.sessions.contains_key(&form.peer.id);
                ui.add_enabled_ui(enabled, |ui| {
                    #[cfg(target_os = "android")]
                    let read_clipboard = || read_ssh_clipboard(activity).ok().flatten();
                    #[cfg(target_os = "android")]
                    let paste = Some(&read_clipboard as &dyn Fn() -> Option<String>);
                    #[cfg(target_os = "linux")]
                    let paste = None;
                    field(ui, "Username", &mut form.username, "e.g. renz", false, paste);
                    field(ui, "SSH port", &mut form.port, "22", false, paste);
                    field(
                        ui,
                        "Password",
                        &mut form.password,
                        "SSH password",
                        !form.reveal,
                        paste,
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
                let session = self.sessions.get(&peer.id);
                let connected = session.filter(|session| session.status.state == "connected");
                if session.is_none() {
                    refresh_peer(ui, peer);
                }
                device_header(ui, peer, connected.is_some());
                if let Some(session) = connected {
                    ui.add_space(8.0);
                    if action_button(ui, ui.available_width(), "Disconnect", false, true) {
                        action = Some(Action::Disconnect(peer.id.clone()));
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    show_desktop(ui, &peer.id, session.status.desktop.as_ref());
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    show_vitals(ui, &session.status, &session.history);
                } else if session.is_none() {
                    ui.add_space(8.0);
                    ui.colored_label(
                        MUTED,
                        if !tailnet_connected {
                            "Connect to Tailscale in Settings to reconnect."
                        } else if !peer.online {
                            "This server is currently unavailable."
                        } else {
                            "SSH is disconnected."
                        },
                    );
                    let width = (ui.available_width() - 8.0) / 2.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if action_button(ui, width, "Configure", false, true) {
                            action = Some(Action::Configure(peer.clone()));
                        }
                        if action_button(
                            ui,
                            width,
                            "Reconnect",
                            true,
                            tailnet_connected && peer.online,
                        ) {
                            action = Some(Action::Connect(peer.clone()));
                        }
                    });
                }
            }
        }

        match action {
            Some(Action::Configure(peer)) => self.configure(peer),
            Some(Action::OpenSession(peer)) => self.screen = Screen::Session(peer),
            Some(Action::Disconnect(id)) => {
                self.feedback = None;
                self.disconnect(&id);
                self.screen = Screen::List;
            }
            Some(Action::Connect(peer)) => {
                if let Some(profile) = self.profiles.get(&peer.id).cloned() {
                    self.begin(&peer, profile, &[], false, false);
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
                self.begin(&peer, profile, password.as_bytes(), install, false);
            }
            None => {}
        }
        let Some(id) = self.displayed_peer().map(str::to_owned) else {
            return false;
        };
        if let Some(session) = self.sessions.get(&id) {
            match session.status.state.as_str() {
                "working" => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                        ui.colored_label(MUTED, &session.status.message);
                    });
                    if ui.add(Button::new("Cancel").corner_radius(0)).clicked() {
                        self.feedback = Some("SSH connection canceled.".into());
                        self.disconnect(&id);
                    }
                }
                "verify" if ui.is_enabled() => {
                    self.verify(ui, &id, session.status.fingerprint.clone());
                }
                _ => {}
            }
        }
        false
    }

    fn verify(&mut self, ui: &Ui, id: &str, fingerprint: String) {
        let modal = egui::Modal::new(egui::Id::unique("verify-ssh-fingerprint"))
            .frame(Frame::popup(ui.style()).corner_radius(0))
            .show(ui.ctx(), |ui| {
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
                        ui.add(Button::new("Cancel").corner_radius(0)).clicked(),
                        ui.add(Button::new("Trust and continue").corner_radius(0))
                            .clicked(),
                    )
                })
                .inner
            });
        if modal.inner.0 || modal.should_close() {
            self.cancel(id);
            self.feedback = Some("SSH connection canceled.".into());
        } else if modal.inner.1
            && let (Ok(id_c), Ok(value)) = (CString::new(id), CString::new(fingerprint))
        {
            unsafe { OrbSSHTrust(id_c.as_ptr(), value.as_ptr()) };
            if let Some(session) = self.sessions.get_mut(id) {
                session.status.state = "working".into();
                session.status.message = "Signing in…".into();
            }
        }
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        for id in self.sessions.keys() {
            if let Ok(id) = CString::new(id.as_str()) {
                unsafe { OrbSSHCancel(id.as_ptr()) };
            }
        }
    }
}

fn refresh_peer(ui: &Ui, peer: &mut Peer) {
    ui.ctx().request_repaint_after(Duration::from_secs(2));
    peer.online = false;
    if let Some(current) = known_peers()
        .into_iter()
        .find(|current| current.id == peer.id)
    {
        *peer = current;
    }
}

fn known_peers() -> Vec<Peer> {
    peer_snapshot().unwrap_or_default()
}

pub(super) fn peer_snapshot() -> Option<Vec<Peer>> {
    native_json::<Option<Vec<Peer>>>(|buf, size| unsafe { OrbPeers(buf, size) }).flatten()
}

fn name_or_ip_matches(peer: &Peer, query: &str) -> bool {
    query.is_empty()
        || peer.name.to_lowercase().contains(query)
        || peer.ip.to_lowercase().contains(query)
}

fn server_filters(ui: &mut Ui, query: &mut String, filter: &mut ServerFilter) -> bool {
    let changed = status_search(ui, query, server_search_id(), "Search servers…");
    status_segments(
        ui,
        filter,
        &[
            (ServerFilter::All, "All"),
            (ServerFilter::Connected, "Connected"),
            (ServerFilter::Online, "Online"),
            (ServerFilter::Offline, "Offline"),
        ],
    ) || changed
}

pub(super) fn status_search(ui: &mut Ui, query: &mut String, id: egui::Id, hint: &str) -> bool {
    let width = ui.available_width();
    let border = Stroke::new(1.0, Color32::from_gray(55));
    Frame::NONE
        .fill(Color32::from_rgb(25, 25, 28))
        .stroke(border)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width((width - 18.0).max(1.0));
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(vec2(17.0, 28.0), Sense::hover());
                let center = icon.center() - vec2(1.0, 1.0);
                let stroke = Stroke::new(1.4, ACCENT);
                ui.painter().circle_stroke(center, 5.0, stroke);
                ui.painter()
                    .line_segment([center + vec2(3.5, 3.5), center + vec2(7.5, 7.5)], stroke);
                let clear = !query.is_empty();
                let input_width = ui.available_width()
                    - if clear {
                        24.0 + ui.spacing().item_spacing.x
                    } else {
                        0.0
                    };
                let field = ui.add(
                    TextEdit::singleline(query)
                        .id(id)
                        .hint_text(hint)
                        .frame(Frame::NONE)
                        .align(Align2::LEFT_CENTER)
                        .desired_width(input_width.max(1.0))
                        .min_size(vec2(0.0, 28.0)),
                );
                if clear
                    && ui
                        .add_sized([24.0, 28.0], Button::new("×").frame(false))
                        .on_hover_text("Clear search")
                        .clicked()
                {
                    query.clear();
                    field.request_focus();
                    return true;
                }
                field.changed()
            })
            .inner
        })
        .inner
}

pub(super) fn status_segments<T: Copy + PartialEq>(
    ui: &mut Ui,
    filter: &mut T,
    options: &[(T, &str)],
) -> bool {
    let border = Stroke::new(1.0, Color32::from_gray(55));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let previous = *filter;
    let segment_width = rect.width() / options.len() as f32;
    for (index, &(segment, label)) in options.iter().enumerate() {
        let cell = Rect::from_min_size(
            rect.min + vec2(index as f32 * segment_width, 0.0),
            vec2(segment_width, rect.height()),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("status-filter", index)),
            Sense::click(),
        );
        if response.clicked() {
            *filter = segment;
        }
        let selected = *filter == segment;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, response.enabled(), selected, label)
        });
        let (fill, text) = if selected {
            (ACCENT, Color32::from_rgb(37, 26, 21))
        } else if response.hovered() || response.has_focus() {
            (Color32::from_gray(45), Color32::from_gray(224))
        } else {
            (Color32::from_gray(34), Color32::from_gray(205))
        };
        ui.painter()
            .rect(cell, 0.0, fill, border, StrokeKind::Inside);
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(11.5),
            text,
        );
    }
    ui.add_space(5.0);
    previous != *filter
}

fn server_notice(ui: &mut Ui, state: &TailnetState, peers_ready: bool) -> bool {
    let (title, detail, loading, settings) = match state {
        TailnetState::Connecting => (
            "Connecting to Tailscale",
            "Orb will show your servers once the connection is ready.",
            true,
            false,
        ),
        TailnetState::Reconnecting => (
            "Reconnecting to Tailscale",
            "Waiting for Tailscale to respond.",
            true,
            false,
        ),
        TailnetState::Stopping => (
            "Disconnecting from Tailscale",
            "Waiting for the connection to close.",
            true,
            false,
        ),
        TailnetState::Offline => (
            "No network connection",
            "Orb will try again when your network returns.",
            false,
            false,
        ),
        TailnetState::Login => (
            "Sign in to Tailscale",
            "Finish signing in to see your servers.",
            false,
            true,
        ),
        TailnetState::Approval => (
            "Tailscale approval required",
            "Approve this device in the Tailscale admin console.",
            false,
            true,
        ),
        TailnetState::Error => (
            "Couldn’t connect to Tailscale",
            "Try connecting again in Settings.",
            false,
            true,
        ),
        TailnetState::Disconnected => (
            "Tailscale is disconnected",
            "Connect to Tailscale to see your servers.",
            false,
            true,
        ),
        TailnetState::Connected if !peers_ready => (
            "Loading servers",
            "Retrieving devices from Tailscale.",
            true,
            false,
        ),
        TailnetState::Connected => (
            "No servers found",
            "No other devices are visible to Orb on this tailnet.",
            false,
            false,
        ),
    };
    let width = ui.available_width();
    let open_settings = Frame::NONE
        .fill(Color32::from_rgb(22, 22, 27))
        .stroke(Stroke::new(1.0, Color32::from_gray(49)))
        .corner_radius(0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width((width - 26.0).max(1.0));
            ui.horizontal(|ui| {
                if loading {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                }
                ui.label(RichText::new(title).strong());
            });
            ui.colored_label(MUTED, detail);
            if settings {
                ui.add_space(6.0);
                action_button(ui, 128.0, "Open Settings", false, true)
            } else {
                false
            }
        })
        .inner;
    ui.add_space(10.0);
    open_settings
}

pub(super) fn native_json<T: DeserializeOwned>(
    read: impl Fn(*mut c_char, c_int) -> c_int,
) -> Option<T> {
    let mut buf = vec![0u8; 4096];
    loop {
        let count = read(buf.as_mut_ptr().cast(), c_int::try_from(buf.len()).ok()?);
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
    save_json(&root.join("ssh-profiles.json"), profiles)
}

#[cfg(target_os = "android")]
fn read_ssh_clipboard(activity: &crate::OrbPlatform) -> jni::errors::Result<Option<String>> {
    use jni::{jni_sig, jni_str, objects::{JObject, JString}};

    let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
    let raw = activity.activity_as_ptr() as jni::sys::jobject;
    vm.attach_current_thread(|env| {
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        let text = env.call_method(
            activity,
            jni_str!("readSshClipboardText"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?.l()?;
        if text.is_null() {
            return Ok(None);
        }
        Ok(Some(env.cast_local::<JString>(text)?.try_to_string(env)?))
    })
}

fn field(
    ui: &mut Ui,
    name: &str,
    value: &mut String,
    hint: &str,
    secret: bool,
    paste: Option<&dyn Fn() -> Option<String>>,
) {
    let label = if let Some(read_clipboard) = paste {
        ui.horizontal(|ui| {
            let label = ui.colored_label(MUTED, name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add_sized([62.0, 30.0], Button::new("Paste").corner_radius(0));
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), format!("Paste {name}"))
                });
                if button.clicked() && let Some(text) = read_clipboard() {
                    use zeroize::Zeroize;
                    value.zeroize();
                    *value = text;
                }
            });
            label
        }).inner
    } else {
        ui.colored_label(MUTED, name)
    };
    let width = ui.available_width();
    Frame::NONE
        .fill(Color32::from_rgb(25, 25, 28))
        .stroke(Stroke::new(1.0, Color32::from_gray(55)))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(value)
                    .hint_text(RichText::new(hint).color(Color32::from_gray(142)))
                    .password(secret)
                    .margin(Margin::symmetric(10, 5))
                    .desired_width((width - 2.0).max(1.0))
                    .min_size(vec2(0.0, 40.0))
                    .align(Align2::LEFT_CENTER)
                    .frame(Frame::NONE),
            )
            .labelled_by(label.id);
        });
    ui.add_space(8.0);
}

fn peer_card(
    ui: &mut Ui,
    peer: &Peer,
    connected: bool,
    reconnect: Option<&str>,
    enabled: bool,
) -> Option<Action> {
    Frame::NONE
        .fill(Color32::from_rgb(22, 22, 27))
        .stroke(Stroke::new(1.0, Color32::from_gray(49)))
        .corner_radius(0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            device_header_with_status(ui, peer, connected, reconnect);
            ui.add_space(8.0);
            let width = (ui.available_width() - 8.0) / 2.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (left, right) = if connected {
                    ("Vitals", "Disconnect")
                } else if reconnect.is_some() {
                    ("Details", "Disconnect")
                } else {
                    ("Configure", "Connect")
                };
                let left_clicked = action_button(ui, width, left, false, enabled);
                let right_clicked = action_button(
                    ui,
                    width,
                    right,
                    true,
                    enabled && (connected || reconnect.is_some() || peer.online),
                );
                if left_clicked {
                    Some(if connected || reconnect.is_some() {
                        Action::OpenSession(peer.clone())
                    } else {
                        Action::Configure(peer.clone())
                    })
                } else if right_clicked {
                    Some(if connected || reconnect.is_some() {
                        Action::Disconnect(peer.id.clone())
                    } else {
                        Action::Connect(peer.clone())
                    })
                } else {
                    None
                }
            })
            .inner
        })
        .inner
}

fn device_header(ui: &mut Ui, peer: &Peer, connected: bool) {
    device_header_with_status(ui, peer, connected, None);
}

fn device_header_with_status(ui: &mut Ui, peer: &Peer, connected: bool, reconnect: Option<&str>) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let center = row.left_center() + vec2(12.0, 0.0);
    for y in [-5.0, 5.0] {
        let tray = Rect::from_center_size(center + vec2(0.0, y), vec2(22.0, 8.0));
        ui.painter()
            .rect_stroke(tray, 2.0, Stroke::new(1.2, MUTED), StrokeKind::Inside);
        ui.painter()
            .circle_filled(tray.right_center() - vec2(4.0, 0.0), 1.1, MUTED);
    }
    let status = if connected {
        "SSH connected"
    } else if let Some(status) = reconnect {
        status
    } else if peer.online {
        "Online"
    } else {
        "Offline"
    };
    let status_position = row.right_center()
        + vec2(
            0.0,
            if connected || reconnect.is_some() {
                9.0
            } else {
                0.0
            },
        );
    let right = ui.painter().text(
        status_position,
        Align2::RIGHT_CENTER,
        status,
        FontId::proportional(12.0),
        if connected { CONNECTED } else { MUTED },
    );
    ui.painter().circle_filled(
        right.left_center() - vec2(8.0, 0.0),
        3.0,
        if connected || peer.online {
            CONNECTED
        } else {
            Color32::from_gray(130)
        },
    );
    let left = row.left() + 34.0;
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
        let end = if (connected || reconnect.is_some()) && y < 0.0 {
            row.right()
        } else {
            right.left() - 19.0
        };
        job.wrap = egui::text::TextWrapping::truncate_at_width((end - left).max(0.0));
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
    .corner_radius(0);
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

#[derive(Deserialize)]
struct Vitals {
    sampled: i64,
    cpu: Option<f32>,
    #[serde(default)]
    cpu_available: bool,
    ram: Option<Capacity>,
    gpu: Option<f32>,
    gpu_temp: Option<f32>,
    disk: Option<Capacity>,
    network: Option<NetworkRates>,
    #[serde(default)]
    network_available: bool,
    uptime: Option<f64>,
}

#[derive(Deserialize)]
struct Capacity {
    used: f64,
    total: f64,
}

#[derive(Deserialize)]
struct NetworkRates {
    receive: f64,
    send: f64,
}

#[derive(Default)]
struct History {
    sampled: Option<i64>,
    cpu: VecDeque<f32>,
    gpu: VecDeque<f32>,
}

impl History {
    fn record(&mut self, vitals: &Vitals) {
        if self.sampled == Some(vitals.sampled) {
            return;
        }
        self.sampled = Some(vitals.sampled);
        for (series, value) in [(&mut self.cpu, vitals.cpu), (&mut self.gpu, vitals.gpu)] {
            if let Some(value) = value {
                if series.len() == 24 {
                    series.pop_front();
                }
                series.push_back(value);
            }
        }
    }
}

fn show_desktop(ui: &mut Ui, peer: &str, status: Option<&DesktopStatus>) {
    ui.label(RichText::new("Orb Desktop").size(18.0).strong());
    let request = |action| {
        if let (Ok(peer), Ok(action)) = (CString::new(peer), CString::new(action)) {
            unsafe { OrbDesktopAction(peer.as_ptr(), action.as_ptr()) };
        }
    };
    let Some(status) = status else {
        ui.colored_label(MUTED, "Checking Orb Desktop…");
        if ui.is_enabled() {
            request("check");
        }
        return;
    };
    let (label, action) = match status.state.as_str() {
        "missing" => ("Install Orb Desktop", "install"),
        "installed" => {
            ui.colored_label(
                MUTED,
                format!(
                    "v{} · {}",
                    status.version,
                    if status.ready {
                        "Ready"
                    } else {
                        "Service unavailable"
                    }
                ),
            );
            ("Update Orb Desktop", "update")
        }
        "installing" | "updating" | "checking" => {
            ui.spinner();
            ui.colored_label(
                MUTED,
                match status.state.as_str() {
                    "installing" => "Installing Orb Desktop…",
                    "updating" => "Checking for an update and applying it if available…",
                    _ => "Checking Orb Desktop…",
                },
            );
            return;
        }
        _ => ("Check again", "check"),
    };
    if !status.message.is_empty() {
        ui.colored_label(MUTED, &status.message);
    }
    if action_button(ui, ui.available_width(), label, true, true) {
        request(action);
    }
}

fn show_vitals(ui: &mut Ui, status: &Status, history: &History) {
    let vitals = status.vitals.as_ref();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Vitals").size(18.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if vitals.is_some() && !status.vitals_unavailable {
                ui.colored_label(MUTED, "Refreshes every 5 s");
            }
        });
    });
    ui.add_space(6.0);
    if status.vitals_unavailable {
        ui.colored_label(MUTED, "Vitals are unavailable on this server.");
        return;
    }
    let Some(vitals) = vitals else {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
            ui.colored_label(MUTED, "Reading server vitals…");
        });
        return;
    };

    let width = ui.available_width();
    let half = (width - 8.0) * 0.5;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        metric_card(ui, half, "CPU", |ui| {
            let value = vitals.cpu.map_or_else(
                || {
                    if vitals.cpu_available {
                        "Measuring…".into()
                    } else {
                        "Unavailable".into()
                    }
                },
                |cpu| format!("{cpu:.0}%"),
            );
            metric_value(ui, &value);
            sparkline(ui, &history.cpu, ACCENT);
        });
        metric_card(ui, half, "RAM", |ui| {
            capacity_value(ui, vitals.ram.as_ref())
        });
    });
    ui.add_space(6.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(gpu) = vitals.gpu {
            metric_card(ui, half, "GPU", |ui| {
                let value = vitals.gpu_temp.map_or_else(
                    || format!("{gpu:.0}%"),
                    |temp| format!("{gpu:.0}% · {temp:.0} °C"),
                );
                metric_value(ui, &value);
                sparkline(ui, &history.gpu, Color32::from_rgb(181, 159, 227));
            });
        }
        let disk_width = if vitals.gpu.is_some() { half } else { width };
        metric_card(ui, disk_width, "Storage · /", |ui| {
            capacity_value(ui, vitals.disk.as_ref())
        });
    });
    ui.add_space(6.0);
    metric_card(ui, width, "Network", |ui| {
        if let Some(network) = &vitals.network {
            ui.label(
                RichText::new(format!(
                    "Down {}/s  ·  Up {}/s",
                    byte_size(network.receive),
                    byte_size(network.send),
                ))
                .size(15.0)
                .strong(),
            );
        } else if vitals.network_available {
            ui.colored_label(MUTED, "Waiting for rate…");
        } else {
            ui.colored_label(MUTED, "Unavailable");
        }
    });
    ui.add_space(6.0);
    metric_card(ui, width, "Uptime", |ui| {
        if let Some(uptime) = vitals.uptime {
            let minutes = uptime as u64 / 60;
            metric_value(
                ui,
                &format!(
                    "{}d {}h {}m",
                    minutes / 1440,
                    minutes / 60 % 24,
                    minutes % 60
                ),
            );
        } else {
            ui.colored_label(MUTED, "Unavailable");
        }
    });
}

fn metric_card(ui: &mut Ui, width: f32, label: &str, content: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(Color32::from_rgb(22, 22, 27))
        .stroke(Stroke::new(1.0, Color32::from_gray(49)))
        .corner_radius(0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.set_width((width - 22.0).max(1.0));
                ui.colored_label(MUTED, label);
                content(ui);
            });
        });
}

fn metric_value(ui: &mut Ui, value: &str) {
    ui.add(Label::new(RichText::new(value).size(17.0).strong()).truncate());
}

fn capacity_value(ui: &mut Ui, capacity: Option<&Capacity>) {
    if let Some(capacity) = capacity {
        let (unit, suffix) = byte_unit(capacity.total);
        let amount = |bytes: f64| {
            let value = bytes / unit;
            if value >= 100.0 || value.fract() == 0.0 {
                format!("{value:.0}")
            } else {
                format!("{value:.1}")
            }
        };
        ui.add(
            Label::new(
                RichText::new(format!(
                    "{} / {} {suffix}",
                    amount(capacity.used),
                    amount(capacity.total),
                ))
                .size(13.0)
                .strong(),
            )
            .wrap(),
        );
    } else {
        metric_value(ui, "Unavailable");
    }
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 15.0), Sense::hover());
    let track = Rect::from_center_size(track.center(), vec2(track.width(), 5.0));
    ui.painter().rect_filled(track, 0.0, Color32::from_gray(52));
    if let Some(capacity) = capacity.filter(|capacity| capacity.total > 0.0) {
        let fraction = (capacity.used / capacity.total).clamp(0.0, 1.0) as f32;
        let fill = Rect::from_min_size(track.min, vec2(track.width() * fraction, track.height()));
        ui.painter().rect_filled(fill, 0.0, CONNECTED);
    }
}

fn byte_unit(bytes: f64) -> (f64, &'static str) {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    if bytes >= TIB {
        (TIB, "TiB")
    } else if bytes >= GIB {
        (GIB, "GiB")
    } else if bytes >= MIB {
        (MIB, "MiB")
    } else {
        (KIB, "KiB")
    }
}

fn byte_size(bytes: f64) -> String {
    let (unit, suffix) = byte_unit(bytes);
    let digits = usize::from(suffix != "KiB");
    format!("{:.*} {suffix}", digits, bytes / unit)
}

fn sparkline(ui: &mut Ui, series: &VecDeque<f32>, color: Color32) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 15.0), Sense::hover());
    if series.len() < 2 {
        return;
    }
    let points = series
        .iter()
        .enumerate()
        .map(|(index, reading)| {
            egui::pos2(
                area.left() + area.width() * index as f32 / (series.len() - 1) as f32,
                area.bottom() - area.height() * (reading / 100.0),
            )
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(1.25, color)));
}

#[cfg(test)]
#[test]
fn ssh_paste_reads_only_the_clicked_field_and_keeps_password_masked() {
    let ctx = egui::Context::default();
    let mut username = String::from("fixture-user");
    let mut password = String::new();
    let reads = std::cell::Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Some("dummy paste text".into())
    };
    let mut draw = |events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 640.0))),
                events,
                ..Default::default()
            },
            |ui| {
                field(ui, "Username", &mut username, "", false, Some(&read));
                field(ui, "Password", &mut password, "", true, Some(&read));
            },
        )
    };
    let first = draw(vec![]);
    assert_eq!(reads.get(), 0);
    let pos = first.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Paste" => {
            Some(text.pos + text.galley.size() * 0.5)
        }
        _ => None,
    }).last().expect("password paste button");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(vec![egui::Event::PointerMoved(pos), button(true)]);
    draw(vec![button(false)]);
    let output = draw(vec![]);
    assert_eq!(reads.get(), 1);
    assert_eq!(username, "fixture-user");
    assert_eq!(password, "dummy paste text");
    assert!(!output.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Text(text) if text.galley.text().contains("dummy paste text")
    )));
}
