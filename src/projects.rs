mod attachments;
mod commands;
mod image_gallery;
#[cfg(target_os = "linux")]
mod linux_input;
mod preferences;

#[cfg(target_os = "android")]
use crate::OrbPlatform;
use crate::{
    NavigationIcon, SIDEBAR_ACCENT, desktops, navigation_button, navigation_button_with_radius,
    paint_navigation_icon, save_json,
};
use base64::Engine;
use eframe::egui::{
    self, Align, Button, Color32, Frame, Layout, Rect, RichText, Stroke, Ui, UiBuilder, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::{CString, c_char, c_int},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg_attr(target_os = "android", link(name = "orbts"))]
unsafe extern "C" {
    fn OrbProjectStart(peer: *const c_char, request: *const c_char) -> u64;
    fn OrbProjectStop(id: u64);
    fn OrbProjectSend(id: u64, request: *const c_char) -> c_int;
    fn OrbProjectSendFiles(id: u64, request: *const c_char, paths: *const c_char) -> c_int;
    fn OrbProjectRead(id: u64, buffer: *mut c_char, capacity: c_int) -> c_int;
}

pub(super) struct Stream(u64, Vec<u8>);

impl Stream {
    pub(super) fn open(host: &str, request: Value) -> Option<Self> {
        let host = CString::new(host).ok()?;
        let request = CString::new(request.to_string()).ok()?;
        let id = unsafe { OrbProjectStart(host.as_ptr(), request.as_ptr()) };
        (id != 0).then(|| Self(id, vec![0; 4096]))
    }

    // Ok(None) means the worker is still connected and no frame is ready.
    pub(super) fn read(&mut self) -> Result<Option<Value>, ()> {
        loop {
            match unsafe {
                OrbProjectRead(self.0, self.1.as_mut_ptr().cast(), self.1.len() as c_int)
            } {
                -1 => return Err(()),
                0 => return Ok(None),
                n if n > 0 => {
                    return serde_json::from_slice(&self.1[..n as usize])
                        .map(Some)
                        .map_err(|_| ());
                }
                n => self.1.resize(n.unsigned_abs() as usize, 0),
            }
        }
    }

    fn send(&self, request: &Value) -> bool {
        CString::new(request.to_string())
            .is_ok_and(|cmd| unsafe { OrbProjectSend(self.0, cmd.as_ptr()) == 1 })
    }
    fn send_files(&self, request: &Value, files: &[PathBuf]) -> bool {
        if files.is_empty() {
            return self.send(request);
        }
        let request = CString::new(request.to_string());
        let files = CString::new(json!(files).to_string());
        matches!((request, files), (Ok(request), Ok(files))
            if unsafe { OrbProjectSendFiles(self.0, request.as_ptr(), files.as_ptr()) == 1 })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { OrbProjectStop(self.0) }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Project {
    pid: String,
    root: String,
    name: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Selection {
    host: String,
    label: String,
    project: Project,
}

impl Selection {
    fn key(&self) -> String {
        format!("{}/{}", self.host, self.project.pid)
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Permission {
    Workspace,
    Full,
    #[default]
    #[serde(rename = "read", other)]
    Read,
}

impl Permission {
    fn label(self) -> &'static str {
        match self {
            Self::Read => "Read only",
            Self::Workspace => "Workspace",
            Self::Full => "Full access",
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct Draft {
    text: String,
    attachments: Vec<Attachment>,
    references: Vec<commands::Reference>,
    model: String,
    effort: String,
    desktop: Option<String>,
    permission: Permission,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Attachment {
    id: String,
    name: String,
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thumbnail: Option<String>,
}

impl Attachment {
    fn path(&self, directory: &std::path::Path) -> Option<PathBuf> {
        // Only app-created, single-component attachment IDs are valid.
        (self.id.len() == 36 && self.id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
            .then(|| directory.join(&self.id))
    }
}

#[cfg(target_os = "android")]
#[derive(Deserialize)]
struct PickedAttachments {
    key: String,
    files: Vec<Attachment>,
    failed: usize,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    active: Option<Selection>,
    #[cfg(target_os = "linux")]
    open_projects: Vec<Selection>,
    drafts: BTreeMap<String, Draft>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pending_preferences: BTreeMap<String, preferences::Patch>,
}

#[derive(Default)]
struct Catalog {
    installed: bool,
    repair: bool,
    stream: Option<Stream>,
    items: Vec<Project>,
    error: Option<String>,
    expanded: Option<bool>,
    search_expanded: Option<bool>,
    activity: HashMap<String, ProjectActivity>,
    recent: HashMap<String, u64>,
    activity_stream: Option<Stream>,
    next_activity: Option<Instant>,
    next_home_catalog: Option<Instant>,
    activity_known: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProjectActivity {
    Working,
    Queued,
}

impl Catalog {
    fn request(&mut self, host: &str, mode: &str) {
        self.next_home_catalog = Some(Instant::now() + Duration::from_secs(15));
        self.stream = Stream::open(host, json!({"mode":mode}));
        self.error = self
            .stream
            .is_none()
            .then(|| "Couldn’t reach this server over SSH.".into());
    }

    fn poll(&mut self) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        match stream.read() {
            Ok(None) => return,
            Ok(Some(event)) => {
                self.error = event["error"].as_str().map(str::to_owned);
                if let Some(installed) = event["installed"].as_bool() {
                    self.installed = installed;
                    self.repair = event["repair"].as_bool().unwrap_or(false);
                }
                if let Ok(items) = serde_json::from_value(event["projects"].clone()) {
                    self.items = items;
                    self.sort_projects();
                }
            }
            Err(()) => self.error = Some("Couldn’t load projects over SSH.".into()),
        }
        self.stream = None;
    }

    fn poll_activity(&mut self, host: &str) {
        if !self.installed {
            self.activity.clear();
            self.activity_stream = None;
            self.next_activity = None;
            self.activity_known = false;
            return;
        }
        if self.activity_stream.is_none()
            && self.next_activity.is_none_or(|next| Instant::now() >= next)
        {
            self.activity_stream = Stream::open(host, json!({"mode":"activity"}));
            self.next_activity = Some(Instant::now() + Duration::from_secs(4));
            if self.activity_stream.is_none() {
                self.activity.clear();
                self.activity_known = false;
            }
        }
        let update = match self.activity_stream.as_mut().map(Stream::read) {
            Some(Ok(Some(event))) => {
                if let Ok(recent) = serde_json::from_value(event["recent"].clone())
                    && self.recent != recent
                {
                    self.recent = recent;
                    self.sort_projects();
                }
                serde_json::from_value(event["activity"].clone()).ok()
            }
            Some(Err(())) => None,
            _ => return,
        };
        self.activity_stream = None;
        self.activity_known = update.is_some();
        self.activity = update.unwrap_or_default();
    }

    fn sort_projects(&mut self) {
        self.items.sort_by_cached_key(|project| {
            (
                std::cmp::Reverse(self.recent.get(&project.pid).copied()),
                project.name.to_lowercase(),
            )
        });
    }
}

struct FolderDialog {
    host: String,
    listing: Option<FolderListing>,
    browse: Option<Stream>,
    request: Option<Stream>,
    edit: Option<FolderEdit>,
    error: Option<String>,
    show_hidden: bool,
}

#[derive(Deserialize)]
struct FolderListing {
    path: String,
    folders: Vec<String>,
}

enum FolderAction {
    Create,
    Rename(String),
    Delete(String),
}

struct FolderEdit {
    action: FolderAction,
    name: String,
    recursive: bool,
}

impl FolderDialog {
    fn navigate(&mut self, path: Option<&str>) {
        self.browse = Stream::open(&self.host, json!({"mode":"browse","root":path}));
        self.error = self
            .browse
            .is_none()
            .then(|| "Couldn’t reach this server over SSH.".into());
    }

    fn poll_listing(&mut self) {
        let Some(browse) = &mut self.browse else {
            return;
        };
        self.error = match browse.read() {
            Ok(None) => return,
            Ok(Some(event)) if event["error"].is_string() => {
                event["error"].as_str().map(str::to_owned)
            }
            Ok(Some(event)) => match serde_json::from_value::<FolderListing>(event) {
                Ok(listing) => {
                    self.listing = Some(listing);
                    None
                }
                Err(error) => Some(format!("Couldn’t list this folder. {error}")),
            },
            Err(()) => Some("The folder listing was interrupted. Try again.".into()),
        };
        self.browse = None;
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Message {
    id: String,
    role: String,
    text: String,
    title: String,
    status: String,
    files: Option<Vec<Media>>,
    #[serde(skip)]
    measured_height: Option<f32>,
    #[serde(skip)]
    formatted: Option<ChatMarkdown>,
}

struct ChatMarkdown {
    text: String,
    images: Vec<String>,
    attachments: Vec<String>,
}

#[derive(Deserialize)]
struct Media {
    id: String,
    name: String,
    mime: Option<String>,
    #[serde(default)]
    thumbnail: Option<String>,
    #[serde(default)]
    worker: bool,
}

impl Media {
    fn archived_image(&self) -> bool {
        self.worker
            && self
                .mime
                .as_deref()
                .is_some_and(|mime| mime.starts_with("image/"))
    }
}

type ImageFrames = Vec<(egui::ColorImage, Duration)>;

struct ImageRequest {
    id: String,
    approved_path: Option<String>,
}

impl ImageRequest {
    fn automatic(id: &str) -> Self {
        Self { id: id.to_owned(), approved_path: None }
    }

    fn payload(&self, pid: &str) -> Value {
        if let Some(path) = &self.approved_path {
            json!({"mode":"chat_external_image","path":path})
        } else if absolute_image_path(&self.id) {
            json!({"mode":"chat_artifact","url":self.id,"pid":pid})
        } else {
            json!({"mode":"chat_media","pid":pid,"id":self.id})
        }
    }
}

enum ImageLoadError {
    Message(String),
    ApprovalRequired(String),
}

struct ImageTransfer {
    id: String,
    result: std::sync::mpsc::Receiver<Result<ImageFrames, ImageLoadError>>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    efforts: Vec<String>,
    effort: Option<String>,
    #[serde(default)]
    preferred: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectLink {
    StartingNetwork,
    NetworkUnavailable,
    ConnectingSsh,
    SshUnavailable,
    Connected,
}

impl ProjectLink {
    fn from_host(
        servers: &crate::servers::Servers,
        network: crate::tailnet::State,
        host: &str,
    ) -> Self {
        use crate::tailnet::State;
        match (network, servers.project_connection(host)) {
            (_, Some("connected")) => Self::Connected,
            (State::Connecting | State::Reconnecting, _) => Self::StartingNetwork,
            (State::Connected, Some("working")) => Self::ConnectingSsh,
            (State::Connected, None) if servers.remembers_host(host) => Self::ConnectingSsh,
            (State::Connected, _) => Self::SshUnavailable,
            _ => Self::NetworkUnavailable,
        }
    }
}

#[derive(Default)]
struct PromptSuggestion {
    finished: bool,
    stream: Option<Stream>,
    hint: String,
}

fn suggestion_context(messages: &[Message]) -> Vec<Value> {
    let mut context = Vec::with_capacity(6);
    let mut last_role = "";
    for row in messages.iter().rev() {
        let role = row.role.as_str();
        if context.is_empty() && role == "error" {
            break;
        }
        if row.text.trim().is_empty() || !matches!(role, "user" | "assistant") {
            continue;
        }
        if role == "assistant" && (last_role == "assistant" || row.status == "running") {
            continue;
        }
        if context.is_empty() && role != "assistant" {
            break;
        }
        let limit = if role == "assistant" { 1200 } else { 600 };
        let offset = row
            .text
            .char_indices()
            .rev()
            .nth(limit - 1)
            .map_or(0, |(index, _)| index);
        context.push(json!({"role":role, "text":&row.text[offset..]}));
        if context.len() == 6 {
            break;
        }
        last_role = role;
    }
    if !context.iter().any(|row| row["role"] == "user") {
        context.clear();
    }
    context.reverse();
    context
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageWindow {
    used_percent: i32,
    window_duration_mins: Option<u64>,
}

impl UsageWindow {
    fn remaining(&self) -> i32 {
        100 - self.used_percent.clamp(0, 100)
    }

    fn period(&self, compact: bool) -> String {
        match self.window_duration_mins {
            Some(minutes) if minutes > 0 && minutes % 1440 == 0 => {
                let unit = if compact { "d" } else { "-day" };
                format!("{}{unit}", minutes / 1440)
            }
            Some(minutes) if minutes > 0 && minutes % 60 == 0 => format!("{}h", minutes / 60),
            Some(minutes) if minutes > 0 => format!("{minutes}m"),
            _ => String::new(),
        }
    }
}

struct Chat {
    selected: Selection,
    stream: Option<Stream>,
    models_stream: Option<Stream>,
    models_error: Option<String>,
    usage_stream: Option<Stream>,
    usage_refresh_at: Instant,
    usage_windows: Option<Vec<UsageWindow>>,
    tool: Option<(String, bool, Stream)>,
    models: Vec<Model>,
    messages: Vec<Message>,
    positions: HashMap<String, usize>,
    replay_started: bool,
    layout_width: f32,
    link: ProjectLink,
    last_join_frame: Option<Instant>,
    connection_error: Option<String>,
    running: bool,
    turn: Option<String>,
    queue: Vec<Message>,
    markdown: egui_commonmark::CommonMarkCache,
    joined: bool,
    error: Option<String>,
    retry_at: Instant,
    seq: u64,
    pending: Option<(u64, String, Vec<String>)>,
    attempt: Option<(String, bool, Vec<String>, String)>,
    attachment_dir: Option<PathBuf>,
    #[cfg(target_os = "linux")]
    inline_media: attachments::MediaPlayer,
    pick_files: bool,
    viewer_wait: Option<(String, Instant)>,
    inventory_requested: bool,
    jump_to_latest: bool,
    image: Option<image_gallery::Gallery>,
    archived_images: HashMap<String, Result<image_gallery::Preview, ImageLoadError>>,
    image_transfer: Option<ImageTransfer>,
    thumbnails: HashMap<String, Option<egui::TextureHandle>>,
    suggestion: PromptSuggestion,
    commands: commands::Commands,
}

impl Chat {
    fn new(selected: Selection, attachment_dir: Option<PathBuf>) -> Self {
        Self {
            selected,
            stream: None,
            models_stream: None,
            models_error: None,
            usage_stream: None,
            usage_refresh_at: Instant::now(),
            usage_windows: None,
            tool: None,
            models: Vec::new(),
            messages: Vec::new(),
            positions: HashMap::new(),
            replay_started: false,
            layout_width: 0.0,
            link: ProjectLink::StartingNetwork,
            last_join_frame: None,
            connection_error: None,
            running: false,
            turn: None,
            queue: Vec::new(),
            markdown: egui_commonmark::CommonMarkCache::default(),
            joined: false,
            error: None,
            retry_at: Instant::now(),
            seq: 1,
            pending: None,
            attempt: None,
            attachment_dir,
            #[cfg(target_os = "linux")]
            inline_media: attachments::MediaPlayer::default(),
            pick_files: false,
            viewer_wait: None,
            inventory_requested: false,
            jump_to_latest: false,
            image: None,
            archived_images: HashMap::new(),
            image_transfer: None,
            thumbnails: HashMap::new(),
            suggestion: PromptSuggestion::default(),
            commands: commands::Commands::default(),
        }
    }

    fn open(&self, mode: &str) -> Option<Stream> {
        Stream::open(
            &self.selected.host,
            json!({"mode":mode,"root":self.selected.project.root,"pid":self.selected.project.pid}),
        )
    }

    fn refresh_models(&mut self) {
        self.models_stream = self.open("models");
        self.models_error = self
            .models_stream
            .is_none()
            .then(|| "Couldn’t contact the Codex host.".into());
    }

    fn poll_usage(&mut self) {
        if !self.joined {
            return;
        }
        if self.usage_stream.is_none() && Instant::now() >= self.usage_refresh_at {
            self.usage_stream = self.open("usage");
            if self.usage_stream.is_none() {
                self.usage_windows = Some(Vec::new());
                self.usage_refresh_at = Instant::now() + Duration::from_secs(300);
            }
        }
        let windows = match self.usage_stream.as_mut().map(Stream::read) {
            Some(Ok(Some(event))) => {
                serde_json::from_value::<Vec<UsageWindow>>(event["windows"].clone())
                    .unwrap_or_default()
            }
            Some(Err(())) => Vec::new(),
            _ => return,
        };
        self.usage_stream = None;
        self.usage_refresh_at =
            Instant::now() + Duration::from_secs(if windows.is_empty() { 300 } else { 120 });
        self.usage_windows = Some(windows);
    }

    fn model(&self, model: &str) -> Option<&Model> {
        if model.is_empty() {
            self.models.iter().find(|model| model.preferred)
        } else {
            self.models.iter().find(|candidate| candidate.id == model)
        }
    }

    fn send(&mut self, mut request: Value) -> Option<u64> {
        self.seq += 1;
        request["seq"] = json!(self.seq);
        if self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.send(&request))
        {
            Some(self.seq)
        } else {
            self.error = Some("Chat connection is busy or reconnecting. Try again.".into());
            None
        }
    }

    fn remove_local_attachment(&self, file: &Attachment) {
        if let Some(path) = self
            .attachment_dir
            .as_deref()
            .and_then(|dir| file.path(dir))
        {
            let _ = fs::remove_file(path);
        }
    }

    fn can_submit(&self, draft: &Draft) -> bool {
        self.joined
            && commands::goal_draft(&draft.text).is_none()
            && self.pending.is_none()
            && (!draft.text.trim().is_empty() || !draft.attachments.is_empty())
    }

    fn submit(&mut self, draft: &Draft, steer: bool) {
        if !self.can_submit(draft) {
            return;
        }
        let files: Option<Vec<PathBuf>> = draft
            .attachments
            .iter()
            .map(|file| {
                self.attachment_dir
                    .as_deref()
                    .and_then(|dir| file.path(dir))
            })
            .collect();
        let Some(files) = files else {
            self.error =
                Some("An attachment is unavailable. Remove it and select it again.".into());
            return;
        };
        let ids: Vec<_> = draft
            .attachments
            .iter()
            .map(|file| file.id.clone())
            .collect();
        if !self.attempt.as_ref().is_some_and(|(text, mode, files, _)| {
            text == &draft.text && *mode == steer && files == &ids
        }) {
            let Some(id) = new_id() else {
                self.error = Some("Couldn’t generate a message ID.".into());
                return;
            };
            self.attempt = Some((draft.text.clone(), steer, ids.clone(), id));
        }
        let id = &self.attempt.as_ref().unwrap().3;
        self.seq += 1;
        let request = json!({
            "op":"submit", "steer":steer, "turn":self.turn, "seq":self.seq,
            "upload":!files.is_empty(),
            "job":{"item":{"id":id,"text":draft.text,"files":draft.attachments,"refs":[],
                    "settings":{"model": nonempty(&draft.model),"effort":nonempty(&draft.effort),
                                "permission":draft.permission}},
                "desktop":draft.desktop,
                "orbDesktop":draft.permission == Permission::Full && draft.desktop.is_some(),
                "input":commands::message_input(draft)}
        });
        if self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.send_files(&request, &files))
        {
            self.error = None;
            self.pending = Some((self.seq, draft.text.clone(), ids));
        } else {
            self.error = Some("Chat connection is busy or reconnecting. Try again.".into());
        }
    }

    fn disconnect(&mut self) {
        self.stream = None;
        self.models_stream = None;
        self.usage_stream = None;
        self.usage_refresh_at = Instant::now();
        self.usage_windows = None;
        self.tool = None;
        self.pending = None;
        self.running = false;
        self.turn = None;
        self.joined = false;
        self.suggestion = PromptSuggestion::default();
        self.commands.reset_connection();
        self.last_join_frame = None;
        self.replay_started = false;
        self.inventory_requested = false;
    }

    fn request_image(&mut self, ctx: &egui::Context, request: ImageRequest) {
        let host = self.selected.host.clone();
        let payload = request.payload(&self.selected.project.pid);
        let ctx = ctx.clone();
        let (tx, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(load_chat_image(&host, payload));
            ctx.request_repaint();
        });
        self.image_transfer = Some(ImageTransfer { id: request.id, result });
    }

    fn poll_image(&mut self, ctx: &egui::Context) {
        let Some(transfer) = &self.image_transfer else {
            return;
        };
        let result = match transfer.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(ImageLoadError::Message("Image preview was interrupted.".into()))
            }
        };
        let transfer = self.image_transfer.take().unwrap();
        let result = result.map(|frames| image_gallery::Preview::new(ctx, &transfer.id, frames));
        if self.archived_images.len() >= 16 && !self.archived_images.contains_key(&transfer.id) {
            self.archived_images.clear();
        }
        self.archived_images.insert(transfer.id, result);
    }

    fn poll(&mut self, draft: &mut Draft, link: ProjectLink) {
        self.link = link;
        if link != ProjectLink::Connected {
            self.disconnect();
            return;
        }
        if self.stream.is_none() && Instant::now() >= self.retry_at {
            self.stream = self.open("chat");
            self.last_join_frame = self.stream.as_ref().map(|_| Instant::now());
            self.retry_at = Instant::now() + Duration::from_secs(3);
        }
        for _ in 0..32 {
            match self.stream.as_mut().map(Stream::read) {
                Some(Ok(Some(event))) => {
                    if !self.joined {
                        self.last_join_frame = Some(Instant::now());
                    }
                    if !self.joined && event["error"].is_string() {
                        self.connection_error = event["error"].as_str().map(str::to_owned);
                        self.disconnect();
                        self.retry_at = Instant::now() + Duration::from_secs(3);
                        break;
                    }
                    self.event(draft, event);
                }
                Some(Err(())) => {
                    self.connection_error = Some("The Codex connection closed.".into());
                    self.disconnect();
                    self.retry_at = Instant::now() + Duration::from_secs(3);
                    break;
                }
                _ => break,
            }
        }
        if !self.joined
            && self
                .last_join_frame
                .is_some_and(|at| at.elapsed() > Duration::from_secs(25))
        {
            self.connection_error = Some("Codex took too long to respond.".into());
            self.disconnect();
            self.retry_at = Instant::now() + Duration::from_secs(3);
        }
        if let Some(stream) = &mut self.models_stream {
            match stream.read() {
                Ok(Some(event)) => {
                    match serde_json::from_value(event["models"].clone()) {
                        Ok(models) => {
                            self.models = models;
                            self.models_error = None;
                        }
                        Err(_) => {
                            self.models_error = Some(
                                event["error"]
                                    .as_str()
                                    .unwrap_or("The host didn’t return a model list.")
                                    .to_owned(),
                            );
                        }
                    }
                    self.models_stream = None;
                }
                Err(()) => {
                    self.models_stream = None;
                    self.models_error = Some("Couldn’t load models from the Codex host.".into());
                }
                Ok(None) => {}
            }
        }
        if let Some((id, opens, stream)) = &mut self.tool {
            let mut event = match stream.read() {
                Ok(None) => return,
                Ok(Some(event)) => event,
                Err(()) => json!({"error":"Desktop action interrupted."}),
            };
            let id = id.clone();
            if *opens
                && event.get("result").is_some()
                && let Some(desktop) = &draft.desktop
            {
                self.viewer_wait =
                    Some((desktop.clone(), Instant::now() + Duration::from_secs(60)));
            }
            self.tool = None;
            event["op"] = json!("answer");
            event["request"] = json!(id);
            self.send(event);
        }
    }

    fn poll_suggestion(&mut self, draft: &Draft) {
        if !self.joined
            || self.running
            || !self.queue.is_empty()
            || self.pending.is_some()
            || !draft.text.is_empty()
            || !draft.attachments.is_empty()
        {
            self.suggestion = PromptSuggestion::default();
            return;
        }
        if let Some(stream) = &mut self.suggestion.stream {
            match stream.read() {
                Ok(None) => return,
                Ok(Some(response)) => {
                    if let Some(text) = response["suggestion"].as_str()
                        && text.chars().count() <= 180
                    {
                        self.suggestion.hint =
                            text.split_whitespace().collect::<Vec<_>>().join(" ");
                    }
                }
                Err(()) => {}
            }
            self.suggestion.stream = None;
        }
        if !self.suggestion.finished || self.models_stream.is_some() {
            return;
        }
        self.suggestion.finished = false;
        let rows = suggestion_context(&self.messages);
        if rows.is_empty() {
            return;
        }
        let Some(model) = self
            .models
            .iter()
            .find(|m| {
                m.id.split(['-', '.'])
                    .any(|segment| matches!(segment, "mini" | "luna"))
            })
            .or_else(|| self.model(""))
            .or_else(|| self.models.first())
        else {
            return;
        };
        let effort = ["minimal", "low", "none"]
            .into_iter()
            .find(|effort| model.efforts.iter().any(|entry| entry == effort))
            .or(model.effort.as_deref());
        self.suggestion.stream = Stream::open(
            &self.selected.host,
            json!({
                "mode":"suggest", "root":self.selected.project.root, "rows":rows,
                "model":model.id, "effort":effort,
            }),
        );
    }

    fn suggested_prompt(&self, draft: &Draft) -> Option<&str> {
        nonempty(&self.suggestion.hint).filter(|_| {
            draft.text.is_empty()
                && draft.attachments.is_empty()
                && !self.running
                && self.queue.is_empty()
                && self.pending.is_none()
                && self.joined
        })
    }

    fn event(&mut self, draft: &mut Draft, event: Value) {
        match event["type"].as_str() {
            Some("rows" | "history") => {
                if event["type"] == "history" && !self.replay_started {
                    self.replay_started = true;
                    self.messages.clear();
                    self.positions.clear();
                }
                let Ok(rows) = serde_json::from_value::<Vec<Message>>(event["rows"].clone()) else {
                    return;
                };
                for row in rows {
                    if let Some(&position) = self.positions.get(&row.id) {
                        self.messages[position] = row;
                    } else {
                        self.positions.insert(row.id.clone(), self.messages.len());
                        self.messages.push(row);
                    }
                }
            }
            Some("state") => {
                let was_running = self.running;
                self.running = event["running"].as_bool().unwrap_or(false);
                self.turn = event["turn"].as_str().map(str::to_owned);
                self.queue = serde_json::from_value(event["queue"].clone()).unwrap_or_default();
                if self.running || !self.queue.is_empty() {
                    self.suggestion = PromptSuggestion::default();
                } else if was_running {
                    self.suggestion.finished = true;
                }
            }
            Some("tool") => self.accept_tool(draft, &event),
            Some("desktop-open") => {
                if let Some(id) = &draft.desktop
                    && event["desktop"].as_str() == Some(id)
                {
                    self.viewer_wait = Some((id.clone(), Instant::now() + Duration::from_secs(60)));
                }
            }
            _ => {
                let seq = event["seq"].as_u64();
                let error = event["error"].as_str();
                if seq == Some(1) && error.is_none() {
                    self.joined = true;
                    self.connection_error = None;
                    self.error = None;
                    if self.models.is_empty() {
                        self.refresh_models();
                    }
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(sent, _, _)| Some(*sent) == seq)
                {
                    let (_, text, files) = self.pending.take().unwrap();
                    if error.is_none() {
                        if draft.text == text {
                            draft.text.clear();
                            draft.references.clear();
                            self.commands.edited("", None);
                        }
                        draft.attachments.retain(|file| {
                            let accepted = files.contains(&file.id);
                            if accepted {
                                self.remove_local_attachment(file);
                            }
                            !accepted
                        });
                    }
                    self.attempt = None;
                }
                if let Some(error) = error {
                    self.error = Some(error.to_owned());
                }
            }
        }
    }

    fn accept_tool(&mut self, draft: &Draft, event: &Value) {
        let Some(id) = event["request"].as_str() else {
            return;
        };
        let desktop = draft.desktop.as_deref();
        if event["tool"] == "pip_desktop"
            && event["permission"] == "full"
            && draft.permission == Permission::Full
            && self.tool.is_none()
            && desktop.is_some()
            && desktop == event["desktop"].as_str()
            && let Some(stream) = Stream::open(
                &self.selected.host,
                json!({
                    "mode":"tool","root":self.selected.project.root,"desktop":desktop,"args":event["args"]
                }),
            )
        {
            self.tool = Some((id.into(), event["args"]["action"] == "open", stream));
            return;
        }
        self.send(json!({"op":"answer","request":id,
            "error":"Orb desktop actions require Full access and a matching desktop selected in this chat."}));
    }
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

fn new_id() -> Option<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(super) struct Projects {
    path: Option<PathBuf>,
    saved: Saved,
    catalog: BTreeMap<String, Catalog>,
    chat: Option<Chat>,
    preferences: BTreeMap<String, preferences::Sync>,
    folder: Option<FolderDialog>,
    query: String,
    save_error: bool,
    attachment_dir: Option<PathBuf>,
    #[cfg(target_os = "android")]
    composer: crate::composer_input::NativeComposer,
    #[cfg(target_os = "linux")]
    picker: linux_input::Picker,
    #[cfg(target_os = "linux")]
    desktop_sidebar_open: bool,
    composer_rect: Option<(Rect, bool)>,
}

impl Projects {
    pub fn new(root: Option<PathBuf>) -> Self {
        let attachment_dir = root.as_ref().map(|root| root.join("chat-attachments"));
        let path = root.map(|root| root.join("projects.json"));
        let saved: Saved = path
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        #[cfg(target_os = "linux")]
        let mut saved = saved;
        #[cfg(target_os = "linux")]
        if let Some(active) = &saved.active
            && !saved
                .open_projects
                .iter()
                .any(|tab| tab.key() == active.key())
        {
            saved.open_projects.push(active.clone());
        }
        let chat = saved
            .active
            .clone()
            .map(|selection| Chat::new(selection, attachment_dir.clone()));
        Self {
            path,
            saved,
            chat,
            preferences: BTreeMap::new(),
            catalog: BTreeMap::new(),
            folder: None,
            query: String::new(),
            save_error: false,
            attachment_dir,
            #[cfg(target_os = "android")]
            composer: crate::composer_input::NativeComposer::default(),
            #[cfg(target_os = "linux")]
            picker: linux_input::Picker::default(),
            #[cfg(target_os = "linux")]
            desktop_sidebar_open: false,
            composer_rect: None,
        }
    }

    #[cfg(target_os = "android")]
    pub fn begin_composer_frame(&mut self, activity: &OrbPlatform) {
        self.composer_rect = None;
        while let Ok(Some(result)) = self.composer.take_attachments(activity) {
            let Ok(picked) = serde_json::from_str::<PickedAttachments>(&result) else {
                continue;
            };
            if !picked.files.is_empty() {
                self.saved
                    .drafts
                    .entry(picked.key.clone())
                    .or_default()
                    .attachments
                    .extend(picked.files);
                self.save();
            }
            if picked.failed > 0
                && let Some(chat) = &mut self.chat
                && chat.selected.key() == picked.key
            {
                chat.error = Some(format!("Couldn’t read {} selected file(s).", picked.failed));
            }
        }
        if let Ok(Some(edit)) = self.composer.take_edit(activity) {
            let draft = self.saved.drafts.entry(edit.key.clone()).or_default();
            let changed = draft.text != edit.text;
            if changed {
                draft.text = edit.text;
                draft.references.retain(|entry| entry.retained(&draft.text));
            }
            if let Some(chat) = &mut self.chat
                && chat.selected.key() == edit.key
            {
                chat.commands.edited(&draft.text, edit.cursor);
            }
            if changed {
                self.save();
            }
        }
        if let Ok(Some(action)) = self.composer.take_hint_action(activity)
            && let Some((key, action)) = action.split_once('\n')
            && let Some(chat) = &mut self.chat
            && chat.selected.key() == key
        {
            if action == "dismiss" {
                chat.suggestion = PromptSuggestion::default();
            } else {
                chat.commands.native_action(action);
            }
        }
    }

    #[cfg(target_os = "android")]
    pub fn finish_composer_frame(&mut self, ctx: &egui::Context, activity: &OrbPlatform) {
        attachments::open_android(ctx, activity);
        let result = if let Some((rect, covered)) = self.composer_rect
            && let Some(chat) = &mut self.chat
        {
            let key = chat.selected.key();
            let draft = &self.saved.drafts[&key];
            let pick_files = std::mem::take(&mut chat.pick_files);
            let font_size = egui::TextStyle::Body
                .resolve(&ctx.style_of(ctx.theme()))
                .size;
            let requested_cursor = chat.commands.requested_cursor.take();
            self.composer.show(
                activity,
                &key,
                &draft.text,
                if covered {
                    ""
                } else {
                    chat.suggested_prompt(draft).unwrap_or("")
                },
                rect,
                ctx.pixels_per_point(),
                font_size,
                pick_files,
                covered,
                chat.commands.mode(),
                requested_cursor,
            )
        } else {
            self.composer.hide(activity)
        };
        if let Err(error) = result {
            eprintln!("Orb couldn’t update the Android composer: {error}");
        }
    }

    #[cfg(target_os = "linux")]
    pub fn begin_linux_frame(&mut self, ctx: &egui::Context) {
        self.composer_rect = None;
        if let Some((key, result)) = self.picker.poll() {
            match result {
                Ok(Some(attachment)) => {
                    self.saved
                        .drafts
                        .entry(key)
                        .or_default()
                        .attachments
                        .push(attachment);
                    self.save();
                }
                Ok(None) => {}
                Err(error) => {
                    if let Some(chat) = &mut self.chat
                        && chat.selected.key() == key
                    {
                        chat.error = Some(error);
                    }
                }
            }
        }
        if let Some(chat) = &mut self.chat
            && std::mem::take(&mut chat.pick_files)
        {
            if let Some(directory) = self.attachment_dir.clone() {
                self.picker.start(ctx, chat.selected.key(), directory);
            } else {
                chat.error = Some("Orb’s attachment storage is unavailable.".into());
            }
        }
    }

    fn save(&mut self) {
        self.save_error = self
            .path
            .as_ref()
            .is_some_and(|path| save_json(path, &self.saved).is_err());
    }

    fn select(&mut self, selected: Option<Selection>) {
        #[cfg(target_os = "linux")]
        if let Some(selection) = &selected {
            let key = selection.key();
            if let Some(tab) = self
                .saved
                .open_projects
                .iter_mut()
                .find(|tab| tab.key() == key)
            {
                *tab = selection.clone();
            } else {
                self.saved.open_projects.push(selection.clone());
            }
        }
        self.chat = selected
            .clone()
            .map(|selection| Chat::new(selection, self.attachment_dir.clone()));
        self.saved.active = selected;
        self.save();
    }

    #[cfg(target_os = "linux")]
    pub(super) fn tabs(&self) -> impl ExactSizeIterator<Item = (&str, &str, bool)> {
        let active = self.saved.active.as_ref().map(Selection::key);
        self.saved.open_projects.iter().map(move |tab| {
            (
                tab.project.name.as_str(),
                tab.label.as_str(),
                active.as_ref().is_some_and(|key| *key == tab.key()),
            )
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn focus_tab(&mut self, index: usize) {
        if let Some(tab) = self.saved.open_projects.get(index)
            && self
                .saved
                .active
                .as_ref()
                .is_none_or(|active| active.key() != tab.key())
        {
            self.select(Some(tab.clone()));
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn close_tab(&mut self, index: usize) {
        if index >= self.saved.open_projects.len() {
            return;
        }
        let removed = self.saved.open_projects.remove(index);
        if self
            .saved
            .active
            .as_ref()
            .is_some_and(|active| active.key() == removed.key())
        {
            let next = self
                .saved
                .open_projects
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|i| self.saved.open_projects.get(i))
                })
                .cloned();
            self.select(next);
        } else {
            self.save();
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn reorder_tab(&mut self, from: usize, insertion: usize) {
        let tabs = &mut self.saved.open_projects;
        if from >= tabs.len()
            || insertion > tabs.len()
            || insertion == from
            || insertion == from + 1
        {
            return;
        }
        let tab = tabs.remove(from);
        tabs.insert(
            if insertion > from {
                insertion - 1
            } else {
                insertion
            },
            tab,
        );
        self.save();
    }

    #[cfg(target_os = "linux")]
    pub(super) fn show_catalog(&mut self) {
        if self.saved.active.is_some() {
            self.select(None);
        }
    }

    fn poll_catalogs(&mut self, hosts: &[(String, String)], live: bool) {
        self.catalog
            .retain(|id, _| hosts.iter().any(|(host, _)| host == id));
        for (host, _) in hosts {
            let entry = self.catalog.entry(host.clone()).or_insert_with(|| {
                let mut entry = Catalog::default();
                entry.request(host, "catalog");
                entry
            });
            entry.poll();
            if live
                && entry.installed
                && entry.stream.is_none()
                && entry
                    .next_home_catalog
                    .is_some_and(|next| Instant::now() >= next)
            {
                entry.request(host, "catalog");
            }
            entry.poll_activity(host);
        }
    }

    pub(super) fn home_towers(&mut self, hosts: &[(String, String)]) -> Vec<crate::home::Tower> {
        self.poll_catalogs(hosts, true);
        hosts
            .iter()
            .map(|(id, label)| {
                let entry = &self.catalog[id];
                crate::home::Tower {
                    id: id.clone(),
                    label: label.clone(),
                    loading: entry.items.is_empty() && entry.stream.is_some(),
                    available: entry.activity_known,
                    agents: entry
                        .items
                        .iter()
                        .map(|project| crate::home::Agent {
                            id: project.pid.clone(),
                            name: project.name.clone(),
                            activity: entry.activity.get(&project.pid).copied(),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    pub(super) fn open_from_home(&mut self, host: &str, label: String, id: &str) -> bool {
        let Some(project) = self
            .catalog
            .get(host)
            .and_then(|entry| entry.items.iter().find(|project| project.pid == id))
            .cloned()
        else {
            return false;
        };
        if !self
            .chat
            .as_ref()
            .is_some_and(|chat| chat.selected.host == host && chat.selected.project.pid == id)
        {
            self.select(Some(Selection {
                host: host.to_owned(),
                label,
                project,
            }));
        }
        true
    }

    #[cfg(target_os = "linux")]
    pub(super) fn open_notification(&mut self, entry: crate::linux::notifications::Entry) {
        let selection = Selection {
            host: entry.host,
            label: entry.label,
            project: Project {
                pid: entry.turn.pid,
                root: entry.turn.root,
                name: entry.turn.project,
            },
        };
        if !self
            .chat
            .as_ref()
            .is_some_and(|chat| chat.selected.key() == selection.key())
        {
            self.select(Some(selection));
        }
        if let Some(chat) = &mut self.chat {
            chat.jump_to_latest = true;
        }
    }

    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        servers: &crate::servers::Servers,
        network: crate::tailnet::State,
    ) {
        let active = self.chat.as_ref().map(|chat| chat.selected.key());
        let background: Vec<_> = self
            .saved
            .pending_preferences
            .keys()
            .filter(|key| Some(*key) != active.as_ref())
            .cloned()
            .collect();
        let mut background_changed = false;
        for key in background {
            let Some((host, project)) = key.rsplit_once('/') else {
                continue;
            };
            let link = ProjectLink::from_host(servers, network, host);
            let draft = self.saved.drafts.entry(key.clone()).or_default();
            let pending = self
                .saved
                .pending_preferences
                .entry(key.clone())
                .or_default();
            background_changed |= self.preferences.entry(key.clone()).or_default().poll(
                host,
                project,
                link == ProjectLink::Connected,
                draft,
                pending,
            );
            if pending.is_empty() {
                self.saved.pending_preferences.remove(&key);
            } else if link == ProjectLink::Connected {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        self.preferences.retain(|key, _| {
            Some(key) == active.as_ref() || self.saved.pending_preferences.contains_key(key)
        });
        if background_changed {
            self.save();
        }
        if let Some(chat) = &mut self.chat {
            let link = ProjectLink::from_host(servers, network, &chat.selected.host);
            let key = chat.selected.key();
            let draft = self.saved.drafts.entry(key.clone()).or_default();
            let pending = self
                .saved
                .pending_preferences
                .entry(key.clone())
                .or_default();
            let synced = self.preferences.entry(key.clone()).or_default().poll(
                &chat.selected.host,
                &chat.selected.project.pid,
                link == ProjectLink::Connected,
                draft,
                pending,
            );
            if pending.is_empty() {
                self.saved.pending_preferences.remove(&key);
            }
            let before = (draft.text.len(), draft.attachments.len());
            chat.poll(draft, link);
            chat.commands.poll(
                &chat.selected.host,
                &chat.selected.project.root,
                &chat.selected.project.pid,
                chat.joined,
                draft,
            );
            chat.poll_usage();
            chat.poll_suggestion(draft);
            chat.poll_image(ctx);
            ctx.request_repaint_after(Duration::from_millis(if chat.running { 55 } else { 300 }));
            if synced
                || (draft.text.len(), draft.attachments.len()) != before
                || std::mem::take(&mut chat.commands.draft_changed)
            {
                self.save();
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        safe: Rect,
        drawer: bool,
        sidebar: &mut bool,
        desktops: &mut desktops::Desktops,
        servers: &crate::servers::Servers,
        network: crate::tailnet::State,
    ) {
        let hosts = servers.connected_hosts();
        let hosts = hosts.as_slice();
        let header_height = if self.chat.is_some() { 50.0 } else { 49.0 };
        let header = Rect::from_min_size(safe.min, vec2(safe.width(), header_height));
        ui.painter()
            .rect_filled(header, 0.0, Color32::from_rgb(22, 22, 27));
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            Stroke::new(1.0, Color32::from_gray(43)),
        );
        if self.chat.is_some() {
            let navigation =
                Rect::from_min_size(header.left_center() + vec2(5.0, -21.0), vec2(80.0, 42.0));
            ui.painter().vline(
                navigation.center().x,
                navigation.center().y - 12.0..=navigation.center().y + 12.0,
                Stroke::new(1.0, Color32::from_gray(62)),
            );
            let menu = Rect::from_min_max(
                navigation.min,
                pos2(navigation.center().x, navigation.bottom()),
            );
            let back = menu.translate(vec2(menu.width(), 0.0));
            if !drawer && header_navigation(ui, menu, NavigationIcon::Menu, "Open sidebar") {
                *sidebar = true;
            }
            if header_navigation(ui, back, NavigationIcon::Back, "Back to projects") {
                self.select(None);
                return;
            }
        } else {
            let menu =
                Rect::from_center_size(header.left_center() + vec2(30.0, 0.0), vec2(40.0, 38.0));
            if !drawer
                && navigation_button_with_radius(
                    ui,
                    menu,
                    NavigationIcon::Menu,
                    "Open sidebar",
                    false,
                    0.0,
                )
                && self.folder.is_none()
            {
                ui.memory_mut(|memory| memory.surrender_focus(project_search_id()));
                *sidebar = true;
            }
        }
        if let Some(chat) = &mut self.chat {
            let body = Rect::from_min_max(header.left_bottom(), safe.max);
            #[cfg(target_os = "linux")]
            let (body, selector, title_end) = {
                let control = Rect::from_center_size(
                    header.right_center() - vec2(27.0, 0.0),
                    vec2(38.0, 34.0),
                );
                if desktop_sidebar_button(ui, control, self.desktop_sidebar_open) {
                    self.desktop_sidebar_open = !self.desktop_sidebar_open;
                }
                let mut chat_body = body;
                let mut selector = None;
                if self.desktop_sidebar_open {
                    let width = (body.width() * 0.32).clamp(160.0, 280.0);
                    let panel =
                        Rect::from_min_max(pos2(body.right() - width, body.top()), body.max);
                    selector = desktop_sidebar_panel(ui, panel);
                    if selector.is_some() {
                        chat_body.max.x = panel.left();
                    } else {
                        self.desktop_sidebar_open = false;
                    }
                }
                (chat_body, selector, control.left() - 6.0)
            };
            let online = hosts.iter().any(|(id, _)| id == &chat.selected.host);
            let key = chat.selected.key();
            #[cfg(target_os = "android")]
            let text_height = self.composer.text_height(&key, ui.ctx().pixels_per_point());
            let draft = self.saved.drafts.entry(key.clone()).or_default();
            let previous_preferences = preferences::values(draft);
            #[cfg(target_os = "linux")]
            let text_height = ui
                .painter()
                .layout(
                    draft.text.clone(),
                    egui::TextStyle::Body.resolve(ui.style()),
                    Color32::WHITE,
                    (body.width() - 64.0).max(1.0),
                )
                .size()
                .y;
            let before = (
                draft.model.clone(),
                draft.effort.clone(),
                draft.desktop.clone(),
                draft.permission,
                draft.attachments.len(),
                draft.text.len(),
            );
            #[cfg(target_os = "android")]
            let (selector, title_end) = {
                let width = (safe.width() * 0.32).clamp(82.0, 142.0);
                let selector = Rect::from_min_size(
                    header.right_center() - vec2(width + 8.0, 17.0),
                    vec2(width, 34.0),
                );
                (Some(selector), selector.left() - 6.0)
            };
            let title = Rect::from_min_max(
                header.min + vec2(91.0, 0.0),
                pos2(title_end, header.bottom()),
            );
            project_identity(ui, title, chat);
            let selector_popup = desktop_selector(ui, selector, chat, draft, online, desktops);
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    chat_view(
                        ui,
                        chat,
                        draft,
                        self.save_error,
                        text_height,
                        &mut self.composer_rect,
                        #[cfg(target_os = "linux")]
                        &mut self.picker,
                    )
                },
            );
            if let (Some(popup), Some((editor, covered))) =
                (selector_popup, &mut self.composer_rect)
                && popup.intersects(*editor)
            {
                *covered = true;
            }
            let current = preferences::values(draft);
            let model_changed = ["model", "effort"]
                .iter()
                .any(|field| current.get(*field) != previous_preferences.get(*field));
            let changes: preferences::Patch = current
                .into_iter()
                .filter(|(field, value)| {
                    previous_preferences.get(field) != Some(value)
                        || (model_changed && matches!(field.as_str(), "model" | "effort"))
                })
                .collect();
            if !changes.is_empty() {
                self.saved
                    .pending_preferences
                    .entry(key.clone())
                    .or_default()
                    .extend(changes);
                self.preferences.entry(key).or_default().wake();
            }
            if (
                draft.model.clone(),
                draft.effort.clone(),
                draft.desktop.clone(),
                draft.permission,
                draft.attachments.len(),
                draft.text.len(),
            ) != before
                || std::mem::take(&mut chat.commands.draft_changed)
            {
                self.save();
            }
        } else {
            ui.painter().text(
                header.center(),
                egui::Align2::CENTER_CENTER,
                "Projects",
                egui::FontId::proportional(17.0),
                ui.visuals().strong_text_color(),
            );
            let open =
                Rect::from_center_size(header.right_center() - vec2(30.0, 0.0), vec2(40.0, 38.0));
            let response = ui
                .add_enabled_ui(!hosts.is_empty() && self.folder.is_none(), |ui| {
                    ui.interact(
                        open,
                        ui.scope_id().with("open-project-folder"),
                        egui::Sense::click(),
                    )
                })
                .inner;
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    response.enabled(),
                    "Open project folder",
                )
            });
            let stroke = Stroke::new(1.0, Color32::from_gray(63));
            let fill = Color32::from_gray(if response.hovered() || response.has_focus() {
                43
            } else {
                30
            });
            ui.painter()
                .rect(open, 0, fill, stroke, egui::StrokeKind::Inside);
            let color = if response.enabled() {
                SIDEBAR_ACCENT
            } else {
                Color32::from_gray(112)
            };
            paint_project_folder(ui, open.center() - vec2(2.0, 0.0), color);
            let plus = open.center() + vec2(9.0, 4.0);
            ui.painter().line_segment(
                [plus - vec2(3.0, 0.0), plus + vec2(3.0, 0.0)],
                Stroke::new(1.3, color),
            );
            ui.painter().line_segment(
                [plus - vec2(0.0, 3.0), plus + vec2(0.0, 3.0)],
                Stroke::new(1.3, color),
            );
            if response.on_hover_text("Open project folder").clicked() {
                ui.memory_mut(|memory| memory.surrender_focus(project_search_id()));
                let preferred = hosts
                    .iter()
                    .find(|(host, _)| {
                        self.catalog.get(host).is_some_and(|entry| {
                            entry.installed && entry.expanded.unwrap_or(!entry.items.is_empty())
                        })
                    })
                    .or_else(|| {
                        hosts.iter().find(|(host, _)| {
                            self.catalog.get(host).is_some_and(|entry| entry.installed)
                        })
                    })
                    .or_else(|| hosts.first());
                if let Some((host, _)) = preferred {
                    let mut folder = FolderDialog {
                        host: host.clone(),
                        listing: None,
                        browse: None,
                        request: None,
                        edit: None,
                        error: None,
                        show_hidden: false,
                    };
                    folder.navigate(None);
                    self.folder = Some(folder);
                }
            }
            let body = Rect::from_min_max(
                pos2(safe.left() + 12.0, header.bottom() + 10.0),
                safe.max - vec2(12.0, 8.0),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body)
                    .layout(Layout::top_down(Align::Min)),
                |ui| self.list(ui, hosts, servers, network),
            );
            if !drawer {
                self.folder_dialog(ui, safe, hosts);
            }
        }
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        hosts: &[(String, String)],
        servers: &crate::servers::Servers,
        network: crate::tailnet::State,
    ) {
        ui.ctx().request_repaint_after(Duration::from_millis(300));
        let search_changed = crate::servers::status_search(
            ui,
            &mut self.query,
            project_search_id(),
            "Search projects…",
        );
        ui.add_space(4.0);
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
        self.poll_catalogs(hosts, false);
        if hosts.is_empty() {
            use crate::tailnet::State;
            let (message, busy) = match network {
                State::Connecting => ("Connecting to Tailscale…", true),
                State::Reconnecting => ("Reconnecting to Tailscale…", true),
                State::Connected if servers.project_connections_pending() => {
                    ("Reconnecting to servers over SSH…", true)
                }
                State::Connected => (
                    "Connect to a host over SSH in Server to see its projects.",
                    false,
                ),
                _ => (
                    "Connect to Tailscale in Settings to load your projects.",
                    false,
                ),
            };
            egui::Frame::new()
                .fill(Color32::from_rgb(27, 27, 31))
                .stroke(Stroke::new(1.0, Color32::from_gray(46)))
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if busy {
                            ui.add(egui::Spinner::new().size(13.0).color(SIDEBAR_ACCENT));
                        }
                        ui.add(egui::Label::new(message).wrap());
                    });
                });
            if busy {
                ui.add_space(8.0);
                project_placeholders(ui, 4);
            }
            return;
        }
        let mut selected = None;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("project-folder-list")
            .auto_shrink([false, false]);
        if search_changed {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            let mut shown = false;
            for (host, label) in hosts {
                let entry = self
                    .catalog
                    .get_mut(host)
                    .expect("catalog polled for connected host");
                if search_changed {
                    entry.search_expanded = None;
                }
                let host_matches = label.to_lowercase().contains(&query);
                let matches = |project: &&Project| {
                    host_matches || project.name.to_lowercase().contains(&query)
                };
                if searching
                    && !host_matches
                    && !entry.items.iter().any(|project| matches(&project))
                    && !(entry.items.is_empty() && entry.stream.is_some())
                {
                    continue;
                }
                shown = true;
                let open = if searching {
                    entry.search_expanded.unwrap_or(true)
                } else {
                    entry.expanded.unwrap_or(
                        !entry.items.is_empty() || !entry.installed || entry.error.is_some(),
                    )
                };
                ui.push_id(host, |ui| {
                    let (row, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 37.0),
                        egui::Sense::hover(),
                    );
                    let refresh = Rect::from_min_max(pos2(row.right() - 38.0, row.top()), row.max);
                    let group = Rect::from_min_max(row.min, pos2(refresh.left(), row.bottom()));
                    let toggle = ui.interact(
                        group,
                        ui.make_persistent_id("host-folders"),
                        egui::Sense::click(),
                    );
                    toggle.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            toggle.enabled(),
                            format!("{} {label}", if open { "Collapse" } else { "Expand" }),
                        )
                    });
                    let reload = ui.interact(
                        refresh,
                        ui.make_persistent_id("refresh-folders"),
                        egui::Sense::click(),
                    );
                    reload.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            reload.enabled(),
                            format!("Refresh {label}"),
                        )
                    });
                    let fill = Color32::from_gray(if toggle.hovered() || toggle.has_focus() {
                        39
                    } else if open {
                        32
                    } else {
                        25
                    });
                    ui.painter().rect(
                        row,
                        0,
                        fill,
                        Stroke::new(1.0, Color32::from_gray(49)),
                        egui::StrokeKind::Inside,
                    );
                    if open {
                        ui.painter().vline(
                            row.left() + 1.0,
                            row.y_range(),
                            Stroke::new(2.0, SIDEBAR_ACCENT),
                        );
                    }
                    let ink = Color32::from_gray(209);
                    let working = entry
                        .items
                        .iter()
                        .filter(|project| {
                            entry.activity.get(&project.pid) == Some(&ProjectActivity::Working)
                        })
                        .count();
                    let label_end = if working > 0 {
                        group.right() - 70.0
                    } else {
                        group.right()
                    };
                    paint_project_chevron(ui, row.left_center() + vec2(14.0, 0.0), open, ink);
                    paint_project_server(ui, row.left_center() + vec2(35.0, 0.0), ink);
                    paint_header_label(
                        ui,
                        Rect::from_min_max(
                            row.min + vec2(49.0, 0.0),
                            pos2(label_end, group.bottom()),
                        ),
                        label,
                        14.0,
                        ink,
                    );
                    if working > 0 {
                        paint_header_label(
                            ui,
                            Rect::from_min_max(pos2(label_end, row.top()), group.max),
                            &format!("{working} working"),
                            11.0,
                            SIDEBAR_ACCENT,
                        );
                    }
                    if entry.stream.is_some() {
                        ui.put(
                            Rect::from_center_size(refresh.center(), vec2(15.0, 15.0)),
                            egui::Spinner::new().size(14.0),
                        );
                    } else {
                        let color = if reload.hovered() || reload.has_focus() {
                            SIDEBAR_ACCENT
                        } else {
                            ink
                        };
                        paint_refresh(ui, refresh.center(), color);
                        if reload.on_hover_text("Refresh projects").clicked() {
                            entry.request(host, "catalog");
                        }
                    }
                    if toggle.clicked() {
                        if searching {
                            entry.search_expanded = Some(!open);
                        } else {
                            entry.expanded = Some(!open);
                        }
                    }
                    if open {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for project in entry.items.iter().filter(matches) {
                            ui.push_id(&project.pid, |ui| {
                                if project_folder_row(
                                    ui,
                                    project,
                                    entry.activity.get(&project.pid).copied(),
                                ) {
                                    selected = Some(Selection {
                                        host: host.clone(),
                                        label: label.clone(),
                                        project: project.clone(),
                                    });
                                }
                            });
                        }
                        if entry.items.is_empty() && entry.stream.is_some() {
                            project_placeholders(ui, 3);
                        }
                        if let Some(error) = &entry.error {
                            ui.add_space(5.0);
                            ui.colored_label(SIDEBAR_ACCENT, error);
                        }
                        if entry.stream.is_none() && !entry.installed {
                            let action = if entry.repair {
                                "Repair Orb Codex"
                            } else {
                                "Install Orb Codex"
                            };
                            ui.add_space(5.0);
                            if ui.add(Button::new(action).corner_radius(0)).clicked() {
                                entry.request(host, "install");
                            }
                        } else if entry.items.is_empty()
                            && entry.stream.is_none()
                            && entry.error.is_none()
                        {
                            ui.add_space(5.0);
                            ui.weak("No projects yet.");
                        }
                    }
                });
                ui.add_space(6.0);
            }
            if !shown {
                ui.weak("No projects match your search.");
            }
        });
        if let Some(selected) = selected {
            ui.memory_mut(|memory| memory.surrender_focus(project_search_id()));
            self.select(Some(selected));
        }
    }

    fn folder_dialog(&mut self, ui: &Ui, safe: Rect, hosts: &[(String, String)]) {
        let Some(folder) = &mut self.folder else {
            return;
        };
        let selected_host = hosts.iter().find(|(id, _)| *id == folder.host);
        if selected_host.is_none() {
            folder.request = None;
            folder.browse = None;
            folder.error =
                Some("The server disconnected. Choose another server or reconnect.".into());
        }
        folder.poll_listing();
        if let Some(request) = &mut folder.request {
            match request.read() {
                Ok(None) => {}
                Ok(Some(event)) => {
                    folder.request = None;
                    if event["changed"] == true && folder.edit.take().is_some() {
                        self.catalog
                            .entry(folder.host.clone())
                            .or_default()
                            .request(&folder.host, "catalog");
                        let path = folder.listing.as_ref().map(|listing| listing.path.clone());
                        folder.navigate(path.as_deref());
                    } else if let Some((host, label)) = selected_host
                        && let Ok(project) = serde_json::from_value(event["project"].clone())
                    {
                        let selection = Selection {
                            host: host.clone(),
                            label: label.clone(),
                            project,
                        };
                        self.folder = None;
                        self.catalog.remove(host);
                        self.select(Some(selection));
                        return;
                    } else {
                        folder.error = Some(
                            event["error"]
                                .as_str()
                                .unwrap_or("The server didn’t confirm the folder operation.")
                                .into(),
                        );
                    }
                }
                Err(()) => {
                    folder.request = None;
                    folder.error = Some(
                        "The server disconnected before confirming the folder operation.".into(),
                    );
                }
            }
        }

        let width = (safe.width() - 56.0).clamp(140.0, 340.0);
        let id = egui::Id::unique(("open-project-folder-modal", folder.edit.is_some()));
        let ctx = ui.ctx();
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(
                egui::Align2::CENTER_CENTER,
                safe.center() - ctx.content_rect().center(),
            ))
            .frame(square_popup_frame(ui).inner_margin(13))
            .show(ctx, |ui| {
                ui.set_width(width);
                let mut close = false;
                if folder.edit.is_some() {
                    edit_project_folder(ui, folder, selected_host.is_some());
                    return false;
                }
                let (heading, _) = ui.allocate_exact_size(vec2(width, 28.0), egui::Sense::hover());
                paint_header_label(
                    ui,
                    heading.with_max_x(heading.right() - 32.0),
                    "Open project folder",
                    16.0,
                    ui.visuals().strong_text_color(),
                );
                let corner =
                    Rect::from_min_max(pos2(heading.right() - 30.0, heading.top()), heading.max);
                close |= ui
                    .put(corner, Button::new("×").frame(false))
                    .on_hover_text("Close")
                    .clicked();
                ui.separator();
                ui.weak("Server");
                let label = selected_host.map_or("Choose a server", |(_, label)| label.as_str());
                let pending = folder.request.is_some();
                let button = ui
                    .add_enabled_ui(!pending && !hosts.is_empty(), |ui| {
                        ui.add_sized(
                            [width, 34.0],
                            Button::new(label)
                                .right_text("⌄")
                                .corner_radius(0)
                                .fill(Color32::from_rgb(25, 25, 28))
                                .stroke(Stroke::new(1.0, Color32::from_gray(69)))
                                .truncate(),
                        )
                    })
                    .inner;
                egui::Popup::menu(&button)
                    .width(width)
                    .frame(square_popup_frame(ui))
                    .show(|ui| {
                        ui.set_min_width((width - 16.0).max(1.0));
                        egui::ScrollArea::vertical()
                            .max_height(132.0)
                            .show(ui, |ui| {
                                let row_width = ui.available_width();
                                for (host, name) in hosts {
                                    if menu_choice(ui, name, row_width, folder.host == *host, None)
                                    {
                                        if folder.host != *host {
                                            folder.host.clone_from(host);
                                            folder.listing = None;
                                            folder.navigate(None);
                                        }
                                        ui.close();
                                    }
                                }
                            });
                    });
                let list_height = (safe.height() - 242.0).clamp(72.0, 264.0);
                browse_project_folders(
                    ui,
                    folder,
                    selected_host.is_some() && !pending,
                    list_height,
                );
                let installed = self
                    .catalog
                    .get(&folder.host)
                    .is_some_and(|entry| entry.installed);
                if let Some(error) = &folder.error {
                    ui.colored_label(SIDEBAR_ACCENT, error);
                } else if selected_host.is_some() && !installed {
                    ui.weak("Install Orb Codex on this server to open a folder.");
                }
                ui.separator();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let action = Button::new(
                        RichText::new(if pending { "Opening…" } else { "Open chat" })
                            .color(Color32::from_rgb(37, 26, 21)),
                    )
                    .corner_radius(0)
                    .fill(SIDEBAR_ACCENT)
                    .min_size(vec2(80.0, 31.0));
                    let can_open = folder.edit.is_none()
                        && !pending
                        && installed
                        && selected_host.is_some()
                        && folder.browse.is_none()
                        && folder.listing.is_some();
                    let clicked = ui.add_enabled(can_open, action).clicked();
                    close |= ui
                        .add(
                            Button::new("Cancel")
                                .corner_radius(0)
                                .min_size(vec2(62.0, 31.0)),
                        )
                        .clicked();
                    if clicked && let Some(listing) = &folder.listing {
                        folder.request = Stream::open(
                            &folder.host,
                            json!({"mode":"register","root":listing.path}),
                        );
                        folder.error = folder
                            .request
                            .is_none()
                            .then(|| "Couldn’t reach this server over SSH.".into());
                    }
                });
                close
            });
        let back =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::BrowserBack));
        if back && modal.any_popup_open {
            egui::Popup::close_all(ctx);
        }
        if folder.request.is_none()
            && (modal.inner || modal.should_close() || (back && !modal.any_popup_open))
        {
            if folder.edit.take().is_some() {
                folder.error = None;
            } else {
                self.folder = None;
            }
        }
    }
}

fn project_search_id() -> egui::Id {
    egui::Id::unique("project-list-search")
}

fn browse_project_folders(ui: &mut Ui, folder: &mut FolderDialog, enabled: bool, height: f32) {
    let path = folder
        .listing
        .as_ref()
        .map(|listing| Path::new(&listing.path));
    let mut destination = None;
    let mut edit = None;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 32.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let parent = path.and_then(Path::parent);
            let size = vec2(51.0, 32.0);
            if ui
                .add_enabled(
                    enabled && parent.is_some(),
                    Button::new("↑ Up").corner_radius(0).min_size(size),
                )
                .clicked()
                && let Some(parent) = parent
            {
                destination = Some(parent.to_path_buf());
            }
            let label = path.map_or("Folders", folder_display_name);
            let button = ui
                .add_enabled(
                    enabled && path.is_some(),
                    Button::new(label)
                        .right_text("⌄")
                        .corner_radius(0)
                        .min_size(vec2(ui.available_width(), size.y))
                        .truncate(),
                )
                .on_hover_text(path.and_then(Path::to_str).unwrap_or(label));
            egui::Popup::menu(&button)
                .frame(square_popup_frame(ui))
                .show(|ui| {
                    egui::ScrollArea::vertical()
                        .max_height(144.0)
                        .show(ui, |ui| {
                            if let Some(path) = path {
                                for ancestor in path.ancestors() {
                                    if let Some(label) = ancestor.to_str()
                                        && ui.add(Button::new(label).corner_radius(0)).clicked()
                                    {
                                        destination = Some(ancestor.to_path_buf());
                                        ui.close();
                                    }
                                }
                            }
                        });
                });
        },
    );
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.checkbox(&mut folder.show_hidden, "Show hidden");
            if folder.browse.is_some() {
                ui.add(egui::Spinner::new().size(13.0));
            } else if enabled && folder.error.is_some() && ui.small_button("Reload").clicked() {
                destination = Some(path.unwrap_or(Path::new("")).to_path_buf());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        enabled && path.is_some() && folder.browse.is_none(),
                        Button::new("+ New folder")
                            .corner_radius(0)
                            .min_size(vec2(0.0, 30.0)),
                    )
                    .clicked()
                {
                    edit = Some(FolderEdit {
                        action: FolderAction::Create,
                        name: String::new(),
                        recursive: false,
                    });
                }
            });
        },
    );
    Frame::new()
        .stroke(Stroke::new(1.0, Color32::from_gray(48)))
        .fill(Color32::from_rgb(23, 23, 26))
        .show(ui, |ui| {
            ui.set_min_height(height);
            ui.set_width(ui.available_width());
            let Some(listing) = &folder.listing else {
                ui.weak(if folder.browse.is_some() {
                    "Loading folders…"
                } else {
                    "No folder loaded."
                });
                return;
            };
            let visible: Vec<_> = listing
                .folders
                .iter()
                .filter(|name| folder.show_hidden || !name.starts_with('.'))
                .collect();
            if visible.is_empty() {
                ui.weak("No subfolders");
            }
            ui.add_enabled_ui(enabled && folder.browse.is_none(), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt((&folder.host, &listing.path))
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show_rows(ui, 34.0, visible.len(), |ui, range| {
                        for name in &visible[range] {
                            ui.push_id(name, |ui| {
                                ui.horizontal(|ui| {
                                    let width =
                                        ui.available_width() - 34.0 - ui.spacing().item_spacing.x;
                                    if folder_row(ui, name, name, 16.0, width, None) {
                                        destination = Some(Path::new(&listing.path).join(name));
                                    }
                                    let button = ui
                                        .add_sized([34.0, 34.0], Button::new("⋯").corner_radius(0))
                                        .on_hover_text("Folder actions");
                                    egui::Popup::menu(&button)
                                        .frame(square_popup_frame(ui))
                                        .show(|ui| {
                                            if ui
                                                .add(Button::new("Rename").corner_radius(0))
                                                .clicked()
                                            {
                                                edit = Some(FolderEdit {
                                                    action: FolderAction::Rename((*name).clone()),
                                                    name: (*name).clone(),
                                                    recursive: false,
                                                });
                                                ui.close();
                                            }
                                            if ui
                                                .add(Button::new("Delete").corner_radius(0))
                                                .clicked()
                                            {
                                                edit = Some(FolderEdit {
                                                    action: FolderAction::Delete((*name).clone()),
                                                    name: String::new(),
                                                    recursive: false,
                                                });
                                                ui.close();
                                            }
                                        });
                                })
                            });
                        }
                    });
            });
        });
    if let Some(destination) = destination {
        folder.navigate(destination.to_str().filter(|path| !path.is_empty()));
    }
    if edit.is_some() {
        folder.edit = edit;
        folder.error = None;
    }
}

fn folder_display_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Filesystem")
}

fn edit_project_folder(ui: &mut Ui, folder: &mut FolderDialog, connected: bool) {
    let Some(edit) = &mut folder.edit else { return };
    let (heading, operation, source, action_label) = match &edit.action {
        FolderAction::Create => ("New folder", "create", "", "Create"),
        FolderAction::Rename(name) => ("Rename folder", "rename", name.as_str(), "Rename"),
        FolderAction::Delete(name) => ("Delete folder?", "delete", name.as_str(), "Delete"),
    };
    let pending = folder.request.is_some();
    ui.heading(heading);
    ui.separator();
    let Some(listing) = &folder.listing else {
        return;
    };
    let destination = Path::new(&listing.path);
    ui.label(RichText::new(folder_display_name(destination)).weak())
        .on_hover_text(&listing.path);
    let validation = if operation == "delete" {
        ui.label(source);
        ui.label("This permanently deletes the selected folder on the server.");
        ui.add_enabled_ui(!pending, |ui| {
            ui.checkbox(&mut edit.recursive, "Delete contents too");
        });
        None
    } else {
        ui.label("Folder name");
        if Frame::new()
            .fill(Color32::from_rgb(25, 25, 28))
            .stroke(Stroke::new(1.0, Color32::from_gray(69)))
            .inner_margin(7)
            .show(ui, |ui| {
                ui.add_enabled(
                    !pending,
                    egui::TextEdit::singleline(&mut edit.name)
                        .frame(Frame::NONE)
                        .hint_text("Folder name")
                        .desired_width(ui.available_width()),
                )
            })
            .inner
            .changed()
        {
            folder.error = None;
        }
        if operation == "rename" {
            ui.weak("Existing chats stay linked to their original folder path.");
        }
        let name = edit.name.as_str();
        if name.trim().is_empty() {
            Some("Enter a folder name.")
        } else if name != name.trim()
            || matches!(name, "." | "..")
            || name.contains('/')
            || name.chars().any(char::is_control)
        {
            Some("Use one name without slashes, control characters, or surrounding spaces.")
        } else if name == source {
            Some("Choose a different folder name.")
        } else if listing.folders.iter().any(|entry| entry == name) {
            Some("A folder with that name already exists.")
        } else {
            None
        }
    };
    if let Some(error) = folder
        .error
        .as_deref()
        .or(validation.filter(|_| !edit.name.is_empty()))
    {
        ui.colored_label(SIDEBAR_ACCENT, error);
    }
    ui.separator();
    let cancel = ui
        .allocate_ui_with_layout(
            vec2(ui.available_width(), 31.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                let fill = if operation == "delete" {
                    Color32::from_rgb(140, 53, 59)
                } else {
                    SIDEBAR_ACCENT
                };
                let text = if operation == "delete" {
                    Color32::WHITE
                } else {
                    Color32::from_rgb(37, 26, 21)
                };
                let action = Button::new(
                    RichText::new(if pending { "Working…" } else { action_label }).color(text),
                )
                .corner_radius(0)
                .fill(fill)
                .min_size(vec2(72.0, 31.0));
                if ui
                    .add_enabled(connected && !pending && validation.is_none(), action)
                    .clicked()
                {
                    folder.request = Stream::open(
                        &folder.host,
                        json!({
                            "mode":"folder_edit","root":listing.path,"operation":operation,
                            "source":source,"name":edit.name,"recursive":edit.recursive,
                        }),
                    );
                    folder.error = folder
                        .request
                        .is_none()
                        .then(|| "Couldn’t reach this server over SSH.".into());
                }
                ui.add_enabled(
                    !pending,
                    Button::new("Cancel")
                        .corner_radius(0)
                        .min_size(vec2(62.0, 31.0)),
                )
                .clicked()
            },
        )
        .inner;
    if cancel {
        folder.edit = None;
        folder.error = None;
    }
}

fn project_placeholders(ui: &mut Ui, count: usize) {
    for index in 0..count {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 30.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect.shrink2(vec2(0.0, 1.0)), 0, Color32::from_gray(27));
        let placeholder =
            Rect::from_center_size(rect.left_center() + vec2(32.0, 0.0), vec2(12.0, 10.0));
        ui.painter()
            .rect_filled(placeholder, 2, Color32::from_gray(46));
        let width = rect.width() * [0.47, 0.33, 0.41][index % 3];
        ui.painter().rect_filled(
            Rect::from_min_size(rect.left_center() + vec2(51.0, -3.0), vec2(width, 6.0)),
            2,
            Color32::from_gray(46),
        );
    }
}

fn project_folder_row(ui: &mut Ui, project: &Project, activity: Option<ProjectActivity>) -> bool {
    folder_row(
        ui,
        &project.name,
        &project.root,
        35.0,
        ui.available_width(),
        activity,
    )
}

fn folder_row(
    ui: &mut Ui,
    name: &str,
    tooltip: &str,
    indent: f32,
    width: f32,
    activity: Option<ProjectActivity>,
) -> bool {
    let (row, response) = ui.allocate_exact_size(vec2(width.max(1.0), 34.0), egui::Sense::click());
    let status = activity.map(|activity| match activity {
        ProjectActivity::Working => ("Working", SIDEBAR_ACCENT),
        ProjectActivity::Queued => ("Queued", ui.visuals().weak_text_color()),
    });
    response.widget_info(|| {
        let label = status.map_or_else(
            || name.to_owned(),
            |(status, _)| format!("{name}, {status}"),
        );
        egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label)
    });
    let fill = Color32::from_gray(if response.hovered() || response.has_focus() {
        39
    } else {
        23
    });
    ui.painter().rect(
        row,
        0,
        fill,
        Stroke::new(1.0, Color32::from_gray(47)),
        egui::StrokeKind::Inside,
    );
    paint_project_folder(ui, row.left_center() + vec2(indent, 0.0), SIDEBAR_ACCENT);
    let label_end = if status.is_some() { 94.0 } else { 29.0 };
    paint_header_label(
        ui,
        Rect::from_min_max(
            row.min + vec2(indent + 16.0, 0.0),
            row.max - vec2(label_end, 0.0),
        ),
        name,
        13.0,
        Color32::from_gray(224),
    );
    if let Some((status, color)) = status {
        let status_rect = Rect::from_min_max(
            row.right_top() - vec2(78.0, 0.0),
            row.right_bottom() - vec2(24.0, 0.0),
        );
        ui.painter()
            .circle_filled(status_rect.left_center() - vec2(7.0, 0.0), 2.6, color);
        paint_header_label(ui, status_rect, status, 11.0, color);
    }
    paint_project_chevron(
        ui,
        row.right_center() - vec2(15.0, 0.0),
        false,
        Color32::from_gray(161),
    );
    response.on_hover_text(tooltip).clicked()
}

fn paint_project_chevron(ui: &Ui, center: egui::Pos2, down: bool, color: Color32) {
    if down {
        paint_chevron(ui, center, color);
    } else {
        ui.painter().add(egui::Shape::line(
            vec![
                center + vec2(-2.0, -4.0),
                center + vec2(2.0, 0.0),
                center + vec2(-2.0, 4.0),
            ],
            Stroke::new(1.35, color),
        ));
    }
}

fn paint_project_folder(ui: &Ui, center: egui::Pos2, color: Color32) {
    ui.painter().add(egui::Shape::closed_line(
        [
            (-7.0, 5.0),
            (-7.0, -5.0),
            (-2.0, -5.0),
            (0.5, -2.6),
            (7.0, -2.6),
            (7.0, 5.0),
        ]
        .map(|(x, y)| center + vec2(x, y))
        .to_vec(),
        Stroke::new(1.3, color),
    ));
}

fn paint_project_server(ui: &Ui, center: egui::Pos2, color: Color32) {
    for y in [-3.5, 3.5] {
        let tray = Rect::from_center_size(center + vec2(0.0, y), vec2(14.0, 5.0));
        ui.painter()
            .rect_stroke(tray, 0, Stroke::new(1.1, color), egui::StrokeKind::Inside);
        ui.painter()
            .circle_filled(tray.right_center() - vec2(2.8, 0.0), 0.8, color);
    }
}

pub(super) fn paint_refresh(ui: &Ui, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    for offset in [0.0, std::f32::consts::PI] {
        let points: Vec<_> = (0..=10)
            .map(|step| {
                let angle = offset + (step as f32 / 10.0) * 2.6;
                center + vec2(angle.cos(), angle.sin()) * 5.5
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, stroke));
    }
    let top = center + vec2(5.5, 0.0);
    let bottom = center - vec2(5.5, 0.0);
    ui.painter()
        .line_segment([top - vec2(2.9, 2.5), top], stroke);
    ui.painter()
        .line_segment([top, top + vec2(2.0, -3.4)], stroke);
    ui.painter()
        .line_segment([bottom + vec2(2.9, 2.5), bottom], stroke);
    ui.painter()
        .line_segment([bottom, bottom - vec2(2.0, -3.4)], stroke);
}

fn header_navigation(ui: &mut Ui, rect: Rect, icon: NavigationIcon, label: &str) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(label), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    paint_navigation_icon(
        ui.painter(),
        rect.center(),
        icon,
        ui.style().interact(&response).fg_stroke.color,
    );
    response.on_hover_text(label).clicked()
}

fn project_identity(ui: &mut Ui, title: Rect, chat: &Chat) {
    let (status, detail, busy) = chat_status(chat);
    let dot_color = if status == "Ready" {
        Color32::from_rgb(121, 180, 143)
    } else if busy {
        SIDEBAR_ACCENT
    } else {
        Color32::from_gray(116)
    };
    let name = &chat.selected.project.name;
    let name_rect = Rect::from_min_size(title.min + vec2(0.0, 5.0), vec2(title.width(), 22.0));
    let subtitle = Rect::from_min_size(title.min + vec2(0.0, 27.0), vec2(title.width(), 17.0));
    let subtitle_rect = Rect::from_min_max(subtitle.min + vec2(10.0, 0.0), subtitle.max);
    ui.painter()
        .circle_filled(subtitle.left_center() + vec2(3.0, 0.0), 3.0, dot_color);
    paint_header_label(ui, name_rect, name, 16.0, ui.visuals().strong_text_color());
    let label = format!("Codex · {}", chat.selected.label);
    let font_size = 10.0;
    let color = ui.visuals().weak_text_color();
    let full_width = ui
        .painter()
        .layout_no_wrap(label.clone(), egui::FontId::proportional(font_size), color)
        .size()
        .x;
    let visible_label = if full_width <= subtitle_rect.width() {
        &label
    } else {
        &chat.selected.label
    };
    if subtitle_rect.width() >= 20.0 {
        paint_header_label(ui, subtitle_rect, visible_label, font_size, color);
    }
    ui.interact(
        title,
        ui.scope_id().with("project-identity"),
        egui::Sense::hover(),
    )
    .on_hover_text(format!("{name}\n{label} · {status}\n{detail}"));
}

fn elapsed_goal_time(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m {:02}s", seconds % 60)
    }
}

enum GoalRowAction {
    Open,
    Update(&'static str),
}

fn goal_status_row(
    ui: &mut Ui,
    row: Rect,
    goal: commands::GoalSummary<'_>,
) -> Option<GoalRowAction> {
    let action_width = if goal.action.is_some() { 44.0 } else { 0.0 };
    let action_rect = Rect::from_min_size(
        row.right_top() - vec2(action_width, 0.0),
        vec2(action_width, row.height()),
    );
    let main = row.with_max_x(action_rect.left());
    let open = ui.interact(main, ui.scope_id().with("chat-goal"), egui::Sense::click());
    let state = if goal.confirmed {
        goal.state
    } else {
        "Last known"
    };
    let label = format!("Open goal · {} · {state}", goal.objective);
    open.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, open.enabled(), &label));
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(row));
    let border = Color32::from_gray(59);
    painter.rect(
        row,
        0,
        if open.hovered() || open.has_focus() {
            Color32::from_gray(38)
        } else {
            Color32::from_rgb(26, 26, 30)
        },
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let target = row.left_center() + vec2(18.0, 0.0);
    let muted = ui.visuals().weak_text_color();
    let icon = Stroke::new(1.25, muted);
    painter.circle_stroke(target, 8.0, icon);
    painter.circle_stroke(target, 4.4, icon);
    painter.circle_filled(target, 1.4, muted);

    let right = action_rect.left() - 9.0;
    let y = row.center().y;
    let timer = goal.elapsed.map_or_else(|| "—".into(), elapsed_goal_time);
    let tint = match (goal.confirmed, goal.state) {
        (true, "Active") => Color32::from_rgb(136, 201, 161),
        (true, "Paused" | "Blocked") => SIDEBAR_ACCENT,
        _ => muted,
    };
    let status = painter.text(
        pos2(right, y - 7.0),
        egui::Align2::RIGHT_CENTER,
        state,
        egui::FontId::proportional(11.0),
        tint,
    );
    let time = painter.text(
        pos2(right, y + 8.0),
        egui::Align2::RIGHT_CENTER,
        timer,
        egui::FontId::monospace(10.0),
        muted,
    );
    let text = Rect::from_min_max(
        pos2(row.left() + 34.0, row.top()),
        pos2(status.left().min(time.left()) - 7.0, row.bottom()),
    );
    if text.width() > 0.0 {
        paint_header_label(ui, text.with_max_y(y), "Goal", 10.0, muted);
        paint_header_label(
            ui,
            text.with_min_y(y),
            goal.objective,
            13.0,
            ui.visuals().strong_text_color(),
        );
    }
    if let Some(action) = goal.action {
        painter.vline(
            action_rect.left(),
            row.top() + 7.0..=row.bottom() - 7.0,
            Stroke::new(1.0, border),
        );
        let label = if action == "pause" {
            "Pause goal"
        } else {
            "Resume goal"
        };
        let button = ui
            .add_enabled_ui(goal.can_update, |ui| {
                ui.interact(
                    action_rect,
                    ui.scope_id().with("chat-goal-toggle"),
                    egui::Sense::click(),
                )
            })
            .inner;
        button
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), label));
        let button_bounds = Rect::from_center_size(action_rect.center(), vec2(29.0, 29.0));
        painter.rect(
            button_bounds,
            0,
            if button.hovered() || button.has_focus() {
                Color32::from_gray(44)
            } else {
                Color32::from_gray(32)
            },
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let center = button_bounds.center();
        let stroke = Stroke::new(
            1.6,
            if button.enabled() {
                ui.visuals().strong_text_color()
            } else {
                muted
            },
        );
        if action == "pause" {
            for x in [-2.5, 2.5] {
                painter.line_segment([center + vec2(x, -5.0), center + vec2(x, 5.0)], stroke);
            }
        } else {
            painter.add(egui::Shape::closed_line(
                vec![
                    center + vec2(-3.0, -5.0),
                    center + vec2(5.0, 0.0),
                    center + vec2(-3.0, 5.0),
                ],
                stroke,
            ));
        }
        if button.on_hover_text(label).clicked() {
            return Some(GoalRowAction::Update(action));
        }
    }
    open.on_hover_text(label)
        .clicked()
        .then_some(GoalRowAction::Open)
}

fn paint_header_label(ui: &Ui, rect: Rect, label: &str, size: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        egui::FontId::proportional(size),
        color,
    );
    job.wrap.max_width = rect.width().max(1.0);
    job.wrap.max_rows = 1;
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    let galley = painter.layout_job(job);
    painter.galley(
        egui::Align2::LEFT_CENTER
            .align_size_within_rect(galley.size(), rect)
            .min,
        galley,
        color,
    );
}

#[cfg(target_os = "linux")]
fn desktop_sidebar_button(ui: &mut Ui, rect: Rect, open: bool) -> bool {
    let label = if open {
        "Hide desktops sidebar"
    } else {
        "Show desktops sidebar"
    };
    let response = ui.interact(
        rect,
        ui.scope_id().with("desktop-sidebar-toggle"),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    if open || response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 0.0, Color32::from_rgb(46, 42, 49));
    }
    let stroke = Stroke::new(
        1.35,
        if open {
            SIDEBAR_ACCENT
        } else {
            ui.visuals().text_color()
        },
    );
    let glyph = Rect::from_center_size(rect.center(), vec2(16.0, 12.0));
    ui.painter()
        .rect_stroke(glyph, 0.0, stroke, egui::StrokeKind::Inside);
    ui.painter()
        .vline(glyph.right() - 5.0, glyph.y_range(), stroke);
    response.on_hover_text(label).clicked()
}

#[cfg(target_os = "linux")]
fn desktop_sidebar_panel(ui: &mut Ui, panel: Rect) -> Option<Rect> {
    let inset = 14.0;
    let header = Rect::from_min_size(
        panel.min + vec2(inset, 0.0),
        vec2(panel.width() - 2.0 * inset, 50.0),
    );
    let close_rect =
        Rect::from_center_size(header.right_center() - vec2(13.0, 0.0), vec2(30.0, 34.0));
    let close = ui.interact(
        close_rect,
        ui.scope_id().with("close-desktop-sidebar"),
        egui::Sense::click(),
    );
    close.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Close desktops sidebar")
    });
    let close = close.on_hover_text("Close desktops sidebar");
    if close.clicked() {
        return None;
    }
    let painter = ui.painter();
    let border = Stroke::new(1.0, Color32::from_rgb(57, 54, 62));
    painter.rect_filled(panel, 0.0, Color32::from_rgb(22, 22, 27));
    painter.vline(panel.left(), panel.y_range(), border);
    painter.text(
        header.left_center(),
        egui::Align2::LEFT_CENTER,
        "Desktops",
        egui::FontId::proportional(17.0),
        ui.visuals().strong_text_color(),
    );
    painter.hline(header.x_range(), header.bottom(), border);
    if close.hovered() || close.has_focus() {
        painter.rect_filled(close_rect, 0.0, Color32::from_gray(42));
    }
    let c = close_rect.center();
    let ink = Stroke::new(1.4, ui.visuals().text_color());
    painter.line_segment([c - vec2(4.0, 4.0), c + vec2(4.0, 4.0)], ink);
    painter.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], ink);
    ui.painter().text(
        header.left_bottom() + vec2(0.0, 17.0),
        egui::Align2::LEFT_CENTER,
        "Desktop",
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    Some(Rect::from_min_size(
        header.left_bottom() + vec2(0.0, 30.0),
        vec2(header.width(), 36.0),
    ))
}

fn desktop_selector(
    ui: &mut Ui,
    rect: Option<Rect>,
    chat: &mut Chat,
    draft: &mut Draft,
    online: bool,
    desktops: &mut desktops::Desktops,
) -> Option<Rect> {
    let host = &chat.selected.host;
    let inventory = desktops::inventory(host).unwrap_or_default();
    if online && !chat.inventory_requested {
        chat.inventory_requested =
            inventory.state == "working" || desktops::request(host, &json!({"op":"list"}));
    }
    let selected = inventory
        .items
        .iter()
        .find(|item| Some(&item.id) == draft.desktop.as_ref());
    let mut target = draft.desktop.clone();
    let mut open = false;
    let button_id = ui.scope_id().with("project-desktop");
    if rect.is_none() {
        egui::Popup::close_id(ui.ctx(), button_id.with("popup"));
    }
    let popup = rect.and_then(|rect| {
        let label = selected.map_or(
            if cfg!(target_os = "linux") {
                "No desktop"
            } else {
                "Desktop"
            },
            |item| item.name.as_str(),
        );
        let button = ui.interact(rect, button_id, egui::Sense::click());
        button.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("Desktop · {label}"),
            )
        });
        let expanded = cfg!(target_os = "linux") && egui::Popup::menu(&button).is_open();
        if button.hovered() || button.has_focus() || expanded {
            ui.painter().rect_filled(rect, 0.0, Color32::from_gray(40));
        }
        ui.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(
                1.0,
                if expanded {
                    SIDEBAR_ACCENT
                } else {
                    Color32::from_gray(64)
                },
            ),
            egui::StrokeKind::Inside,
        );
        let stroke = Stroke::new(1.35, SIDEBAR_ACCENT);
        let monitor =
            Rect::from_center_size(rect.left_center() + vec2(12.0, -2.0), vec2(12.0, 9.0));
        ui.painter()
            .rect_stroke(monitor, 1.0, stroke, egui::StrokeKind::Inside);
        ui.painter().line_segment(
            [
                monitor.center_bottom(),
                monitor.center_bottom() + vec2(0.0, 3.0),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                monitor.center_bottom() + vec2(-3.0, 3.0),
                monitor.center_bottom() + vec2(3.0, 3.0),
            ],
            stroke,
        );
        let chevron = rect.right_center() - vec2(10.0, 0.0);
        if expanded {
            ui.painter().add(egui::Shape::line(
                vec![
                    chevron + vec2(-3.5, 1.5),
                    chevron + vec2(0.0, -2.0),
                    chevron + vec2(3.5, 1.5),
                ],
                Stroke::new(1.4, ui.visuals().text_color()),
            ));
        } else {
            paint_chevron(ui, chevron, ui.visuals().text_color());
        }
        paint_toolbar_label(
            ui,
            Rect::from_min_max(rect.min + vec2(21.0, 0.0), rect.max - vec2(16.0, 0.0)),
            label,
            None,
            egui::Align2::LEFT_CENTER,
        );
        egui::Popup::menu(&button)
            .align(egui::RectAlign::BOTTOM_END)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(if cfg!(target_os = "linux") {
                rect.width()
            } else {
                180.0
            })
            .frame(square_popup_frame(ui))
            .show(|ui| {
                ui.add_enabled_ui(chat.tool.is_none(), |ui| {
                    let max_height = (ui.ctx().content_rect().height() / 3.0).min(210.0);
                    let picked = egui::ScrollArea::vertical()
                        .max_height(max_height)
                        .show(ui, |ui| {
                            let mut picked = desktop_option(ui, &mut target, None, "No desktop");
                            for item in &inventory.items {
                                picked |=
                                    desktop_option(ui, &mut target, Some(&item.id), &item.name);
                            }
                            picked
                        })
                        .inner;
                    if picked {
                        ui.close();
                    }
                });
                ui.separator();
                if let Some(item) = selected {
                    let label = if item.state == "running" {
                        "Open viewer"
                    } else {
                        "Start and open viewer"
                    };
                    open = ui
                        .add_enabled(online && inventory.state != "working", Button::new(label))
                        .clicked();
                    if open {
                        ui.close();
                    }
                }
                if ui
                    .add_enabled(online, Button::new("Refresh desktops"))
                    .clicked()
                {
                    desktops::request(host, &json!({"op":"list"}));
                }
                if inventory.state == "working" {
                    ui.weak("Loading desktops…");
                }
                if inventory.state == "error" {
                    ui.weak(&inventory.message);
                }
            })
            .map(|popup| popup.response.rect)
    });
    if target != draft.desktop {
        draft.desktop = target;
        draft.permission = Permission::Read;
        chat.viewer_wait = None;
    } else if open && let Some(item) = selected {
        if item.state == "running" || desktops::request(host, &json!({"op":"start","id":item.id})) {
            chat.viewer_wait = Some((item.id.clone(), Instant::now() + Duration::from_secs(90)));
        }
    }
    if let Some((id, deadline)) = &chat.viewer_wait {
        if Instant::now() >= *deadline {
            chat.error = Some("Timed out waiting for the desktop.".into());
            chat.viewer_wait = None;
        } else if let Some(item) = inventory
            .items
            .iter()
            .find(|item| item.id == *id && item.state == "running")
        {
            desktops.viewer = desktops::Viewer::open(host, &chat.selected.label, item, ui.ctx());
            chat.viewer_wait = None;
            if desktops.viewer.is_none() {
                chat.error = Some("Couldn’t open the desktop viewer.".into());
            }
        } else if inventory.state != "working" {
            desktops::request(host, &json!({"op":"list"}));
        }
    }
    popup
}

fn desktop_option(
    ui: &mut Ui,
    target: &mut Option<String>,
    choice: Option<&str>,
    label: &str,
) -> bool {
    let selected = target.as_deref() == choice;
    let mut response = if cfg!(target_os = "linux") {
        let mut row = Button::selectable(selected, ())
            .left_text(label)
            .truncate()
            .corner_radius(0)
            .min_size(vec2(ui.available_width(), 27.0));
        if selected {
            row = row.right_text(RichText::new("✓").color(SIDEBAR_ACCENT));
        }
        ui.add(row)
    } else {
        ui.selectable_label(selected, label)
    };
    if response.clicked() {
        *target = choice.map(str::to_owned);
        response.mark_changed();
        true
    } else {
        false
    }
}

fn chat_scroll_source() -> egui::scroll_area::ScrollSource {
    use egui::scroll_area::ScrollSource;
    if cfg!(target_os = "linux") {
        ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL
    } else {
        ScrollSource::ALL
    }
}

fn chat_view(
    ui: &mut Ui,
    chat: &mut Chat,
    draft: &mut Draft,
    save_error: bool,
    text_height: f32,
    composer_rect: &mut Option<(Rect, bool)>,
    #[cfg(target_os = "linux")] picker: &mut linux_input::Picker,
) {
    let bounds = ui.max_rect();
    let (_, detail, busy) = chat_status(chat);
    let bar = bounds.shrink2(vec2(12.0, 0.0));
    let hint = chat.suggested_prompt(draft);
    let hint_height = hint.map_or(0.0, |hint| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .layout(
                hint.to_owned(),
                font,
                Color32::WHITE,
                (bar.width() - 36.0).max(1.0),
            )
            .size()
            .y
    });
    let editor_height = (text_height.max(hint_height) + 14.0)
        .clamp(46.0, (bounds.height() * 0.32).clamp(46.0, 120.0));
    let show_suggestion = hint.is_some();
    let toolbar_height = 40.0;
    let show_turn_actions = chat.running || !chat.queue.is_empty();
    let bottom = bounds.bottom() - 6.0;
    let gap = ui.spacing().item_spacing.y;
    let attachments_height = if draft.attachments.is_empty() {
        0.0
    } else {
        30.0 + gap
    };
    let status_row = if show_turn_actions || chat.joined {
        28.0
    } else {
        0.0
    };
    let suggestion_height = if show_suggestion { 24.0 + gap } else { 0.0 };
    let composer_height = editor_height
        + toolbar_height
        + 16.0
        + 2.0 * gap
        + attachments_height
        + suggestion_height
        + if status_row > 0.0 {
            status_row + gap
        } else {
            0.0
        };
    let composer_top = (bottom - composer_height).max(bar.top());
    let mut above_composer = composer_top;
    if let Some(goal) = chat.commands.goal_summary() {
        let row = Rect::from_min_max(
            pos2(bar.left(), composer_top - 48.0),
            pos2(bar.right(), composer_top - 4.0),
        );
        if row.top() >= bounds.top() {
            above_composer = row.top();
            match goal_status_row(ui, row, goal) {
                Some(GoalRowAction::Open) => chat.commands.open_goal_panel(&draft.text),
                Some(GoalRowAction::Update(action)) => chat.commands.request_goal(
                    &chat.selected.host,
                    &chat.selected.project.root,
                    &chat.selected.project.pid,
                    action,
                    "",
                ),
                None => {}
            }
        }
    }
    let history_top = if chat.joined {
        bounds.top()
    } else {
        connection_strip(ui, chat, bounds, detail, busy)
    };
    let panel_limit = if chat.commands.mode() == 2 {
        244.0
    } else {
        157.0
    };
    if !chat.commands.goal_modal
        && chat.commands.mode() != 0
        && ui.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|point| {
                    bounds.contains(point) && point.y < above_composer - panel_limit
                })
        })
    {
        chat.commands.dismiss();
    }
    let command_height = if !chat.commands.goal_modal
        && chat.commands.mode() != 0
        && ui.is_enabled()
        && chat.image.is_none()
    {
        (above_composer - history_top - 4.0).clamp(0.0, panel_limit)
    } else {
        0.0
    };
    let history = Rect::from_min_max(
        pos2(bar.left(), history_top + 4.0),
        pos2(bar.right(), above_composer - 4.0 - command_height),
    );
    if command_height >= 42.0 {
        let panel = Rect::from_min_max(
            pos2(bar.left(), above_composer - command_height),
            pos2(bar.right(), above_composer - 4.0),
        );
        if let Some(action) = chat.commands.show(ui, panel, draft, chat.joined) {
            match action {
                commands::Action::Goal(action) => chat.commands.request_goal(
                    &chat.selected.host,
                    &chat.selected.project.root,
                    &chat.selected.project.pid,
                    action,
                    commands::goal_draft(&draft.text).unwrap_or(""),
                ),
                commands::Action::Runner(op) => {
                    chat.send(json!({"op":op}));
                }
            }
        }
    }
    attachments::show_error(ui);
    #[cfg(target_os = "linux")]
    chat.inline_media.poll(ui.ctx());
    let mut preview = None;
    if !chat.joined
        && busy
        && chat.messages.is_empty()
        && chat.queue.is_empty()
        && chat.error.is_none()
        && !save_error
    {
        chat_placeholders(ui, history);
    }
    if history.height() > 8.0 {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(history)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(history));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.style_mut().interaction.selectable_labels = false;
                ui.set_width(history.width());
                if (chat.layout_width - history.width()).abs() > 1.0 {
                    chat.layout_width = history.width();
                    for row in &mut chat.messages {
                        row.measured_height = None;
                    }
                }
                let jump_to_latest = std::mem::take(&mut chat.jump_to_latest);
                let scroll = egui::ScrollArea::vertical()
                    .id_salt(chat.selected.key())
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .scroll_source(chat_scroll_source())
                    .show_viewport(ui, |ui, viewport| {
                        let origin = ui.next_widget_position().y;
                        if chat.joined && chat.messages.is_empty() {
                            ui.weak("Ask Codex about this project.");
                        }
                        render_visible_messages(ui, chat, viewport, origin, &mut preview);
                        if let Some(error) = &chat.error {
                            ui.colored_label(SIDEBAR_ACCENT, error);
                        }
                        if save_error {
                            ui.colored_label(SIDEBAR_ACCENT, "Couldn’t save your draft.");
                        }
                        if !chat.queue.is_empty() {
                            let mut remove = None;
                            egui::CollapsingHeader::new(format!("Queue · {}", chat.queue.len()))
                                .default_open(true)
                                .show(ui, |ui| {
                                    for item in &chat.queue {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .small_button("×")
                                                .on_hover_text("Remove queued message")
                                                .clicked()
                                            {
                                                remove = Some(item.id.clone());
                                            }
                                            let label = if item.text.trim().is_empty() {
                                                item.files
                                                    .as_ref()
                                                    .and_then(|files| files.first())
                                                    .map_or("", |file| file.name.as_str())
                                            } else {
                                                &item.text
                                            };
                                            ui.add(egui::Label::new(label).truncate());
                                        });
                                    }
                                });
                            if let Some(id) = remove {
                                chat.send(json!({"op":"dequeue","id":id}));
                            }
                        }
                        if chat.running || chat.pending.is_some() {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(13.0).color(SIDEBAR_ACCENT));
                                ui.weak(detail);
                            });
                        }
                        if jump_to_latest {
                            ui.scroll_to_cursor_animation(
                                Some(Align::BOTTOM),
                                egui::style::ScrollAnimation::none(),
                            );
                        }
                    });
                let distance_from_latest = scroll.content_size.y
                    - scroll.inner_rect.height()
                    - scroll.state.clamped_offset().y;
                if distance_from_latest > 24.0 && history.height() >= 60.0 && chat.image.is_none() {
                    let rect = Rect::from_center_size(
                        pos2(history.center().x, history.bottom() - 30.0),
                        vec2(44.0, 44.0),
                    );
                    if navigation_button(ui, rect, NavigationIcon::Down, "Jump to latest", false) {
                        chat.jump_to_latest = true;
                        ui.request_repaint();
                    }
                }
            },
        );
    }
    if let Some(request) = preview {
        chat.request_image(ui.ctx(), request);
    }
    if let Some(gallery) = &mut chat.image
        && gallery.show(ui.ctx(), bounds)
    {
        chat.image = None;
    }
    let ready = chat.can_submit(draft);
    let composer = Rect::from_min_max(pos2(bar.left(), composer_top), pos2(bar.right(), bottom));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(composer)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            Frame::new()
                .fill(Color32::from_rgb(27, 27, 31))
                .stroke(Stroke::new(1.0, Color32::from_gray(48)))
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if status_row > 0.0 {
                        composer_status(ui, chat, draft, ready, status_row);
                    }
                    if !draft.attachments.is_empty() {
                        draft_attachments(ui, chat, draft);
                    }
                    let (editor, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), editor_height),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect(
                        editor,
                        0.0,
                        Color32::from_rgb(34, 35, 39),
                        Stroke::new(1.0, Color32::from_gray(55)),
                        egui::StrokeKind::Inside,
                    );
                    #[cfg(target_os = "android")]
                    if ui.is_enabled() && chat.image.is_none() {
                        *composer_rect = Some((editor.shrink2(vec2(8.0, 5.0)), false));
                    }
                    #[cfg(target_os = "linux")]
                    ui.add_enabled_ui(chat.image.is_none() && !chat.commands.goal_modal, |ui| {
                        linux_input::editor(ui, editor, chat, draft, picker);
                    });
                    if show_suggestion {
                        ui.horizontal(|ui| {
                            ui.set_min_height(24.0);
                            ui.label(
                                RichText::new(if cfg!(target_os = "linux") {
                                    "Tab to accept"
                                } else {
                                    "Space to accept"
                                })
                                .small()
                                .weak(),
                            );
                            if ui
                                .add_sized([28.0, 24.0], Button::new("×").frame(false))
                                .on_hover_text("Dismiss suggestion · Esc")
                                .clicked()
                            {
                                chat.suggestion = PromptSuggestion::default();
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.set_min_height(toolbar_height);
                        let room = ui.available_width();
                        let spacing = ui.spacing().item_spacing.x;
                        let icon_size = (room * 0.14).clamp(30.0, 40.0);
                        let settings_width = (room - icon_size * 3.0 - spacing * 3.0).max(1.0);
                        let attach = toolbar_button(ui, icon_size, toolbar_height, "Attach files");
                        paint_paperclip(ui, &attach);
                        if attach.clicked() {
                            chat.pick_files = true;
                        }

                        let permission_label =
                            format!("Permissions · {}", draft.permission.label());
                        let permissions =
                            toolbar_button(ui, icon_size, toolbar_height, &permission_label);
                        let center = permissions.rect.center();
                        let color = ui.style().interact(&permissions).fg_stroke.color;
                        ui.painter().add(egui::Shape::closed_line(
                            [
                                (-7.0, -5.0),
                                (0.0, -8.0),
                                (7.0, -5.0),
                                (7.0, 0.0),
                                (5.0, 4.0),
                                (0.0, 8.0),
                                (-5.0, 4.0),
                                (-7.0, 0.0),
                            ]
                            .map(|(x, y)| center + vec2(x, y))
                            .to_vec(),
                            Stroke::new(1.4, color),
                        ));
                        if draft.permission != Permission::Read {
                            ui.painter().circle_filled(
                                center + vec2(8.0, 6.0),
                                2.4,
                                if draft.permission == Permission::Full {
                                    SIDEBAR_ACCENT
                                } else {
                                    color
                                },
                            );
                        }
                        let permissions_open = composer_popup(
                            &permissions,
                            ui,
                            room.min(178.0),
                            egui::RectAlign::TOP_START,
                            bar.top(),
                            |ui| composer_permissions(ui, &mut draft.permission),
                        );
                        let settings_open = composer_models(
                            ui,
                            chat,
                            draft,
                            settings_width,
                            toolbar_height,
                            bar.top(),
                        );
                        if let Some((_, covered)) = composer_rect {
                            *covered = permissions_open || settings_open;
                        }
                        let send_label = if chat.running {
                            "Queue message"
                        } else {
                            "Send message"
                        };
                        let send = ui
                            .add_enabled_ui(ready, |ui| {
                                toolbar_button(ui, icon_size, toolbar_height, send_label)
                            })
                            .inner;
                        let center = send.rect.center();
                        let radius = icon_size.min(toolbar_height) * 0.45;
                        let fill = if ready {
                            if send.hovered() {
                                SIDEBAR_ACCENT.gamma_multiply(0.9)
                            } else {
                                SIDEBAR_ACCENT
                            }
                        } else {
                            Color32::from_rgb(81, 65, 56)
                        };
                        ui.painter().circle_filled(center, radius, fill);
                        let stroke = Stroke::new(
                            1.7,
                            if ready {
                                Color32::from_rgb(42, 27, 21)
                            } else {
                                Color32::from_rgb(174, 151, 138)
                            },
                        );
                        let tip = center - vec2(0.0, 6.0);
                        ui.painter()
                            .line_segment([tip, center + vec2(0.0, 6.0)], stroke);
                        ui.painter()
                            .line_segment([center - vec2(5.0, 1.0), tip], stroke);
                        ui.painter()
                            .line_segment([tip, center + vec2(5.0, -1.0)], stroke);
                        if send.clicked() {
                            chat.submit(draft, false);
                        }
                    });
                });
        },
    );
    if chat.commands.goal_modal && ui.is_enabled() && chat.image.is_none() {
        *composer_rect = None;
        if let Some(commands::Action::Goal(action)) =
            chat.commands.show(ui, bounds, draft, chat.joined)
        {
            chat.commands.request_goal(
                &chat.selected.host,
                &chat.selected.project.root,
                &chat.selected.project.pid,
                action,
                commands::goal_draft(&draft.text).unwrap_or(""),
            );
        }
    }
}

fn composer_status(ui: &mut Ui, chat: &mut Chat, draft: &mut Draft, ready: bool, height: f32) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            if chat.running {
                if ui
                    .add_enabled(
                        ready && chat.turn.is_some(),
                        Button::new("Steer").corner_radius(0),
                    )
                    .clicked()
                {
                    chat.submit(draft, true);
                }
                if ui.add(Button::new("Stop").corner_radius(0)).clicked() {
                    chat.send(json!({"op":"stop"}));
                }
            } else if !chat.queue.is_empty()
                && ui
                    .add(Button::new("Resume queue").corner_radius(0))
                    .clicked()
            {
                chat.send(json!({"op":"resume"}));
            }
            if chat.joined {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match chat.usage_windows.as_deref() {
                        Some(windows) if !windows.is_empty() => {
                            for window in windows.iter().rev() {
                                usage_metric(ui, window, windows.len() > 1);
                            }
                        }
                        status => {
                            let label = if status.is_none() {
                                "Checking Codex usage…"
                            } else {
                                "Codex usage unavailable"
                            };
                            ui.add(
                                egui::Label::new(RichText::new(label).small().weak()).truncate(),
                            );
                        }
                    }
                });
            }
        },
    );
    let y = rect.bottom() + ui.spacing().item_spacing.y * 0.5;
    ui.painter()
        .hline(rect.x_range(), y, Stroke::new(1.0, Color32::from_gray(48)));
}

fn usage_metric(ui: &mut Ui, window: &UsageWindow, compact: bool) {
    let remaining = window.remaining();
    let period = window.period(compact);
    let full_label = format!("Codex usage · {} {remaining}% left", window.period(false));
    let (ring, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
    let center = ring.center();
    let radius = 5.0;
    let stroke = Stroke::new(1.4, SIDEBAR_ACCENT);
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(stroke.width, Color32::from_gray(60)),
    );
    if remaining == 100 {
        ui.painter().circle_stroke(center, radius, stroke);
    } else if remaining > 0 {
        let segments = (remaining as usize * 32).div_ceil(100);
        let sweep = std::f32::consts::TAU * remaining as f32 / 100.0;
        let points = (0..=segments)
            .map(|segment| {
                let angle = sweep * segment as f32 / segments as f32 - std::f32::consts::FRAC_PI_2;
                center + radius * vec2(angle.cos(), angle.sin())
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, stroke));
    }

    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut label = egui::text::LayoutJob::default();
    if !period.is_empty() {
        label.append(
            &format!("{period} "),
            0.0,
            egui::TextFormat::simple(font.clone(), ui.visuals().weak_text_color()),
        );
    }
    let percentage = if compact {
        format!("{remaining}%")
    } else {
        format!("{remaining}% left")
    };
    label.append(
        &percentage,
        0.0,
        egui::TextFormat::simple(font, SIDEBAR_ACCENT),
    );
    ui.add(egui::Label::new(label).truncate())
        .on_hover_text(full_label);
}

fn draft_attachments(ui: &mut Ui, chat: &mut Chat, draft: &mut Draft) {
    let mut remove = None;
    egui::ScrollArea::horizontal()
        .id_salt("draft-attachments")
        .max_height(30.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                for (index, file) in draft.attachments.iter().enumerate() {
                    Frame::new()
                        .fill(Color32::from_gray(40))
                        .inner_margin(egui::Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            if let Some(preview) = &file.thumbnail {
                                attachment_thumbnail(
                                    ui,
                                    &mut chat.thumbnails,
                                    &file.id,
                                    preview,
                                    24.0,
                                );
                            }
                            ui.add(egui::Label::new(&file.name).truncate());
                            if ui
                                .add_enabled(chat.pending.is_none(), Button::new("×").small())
                                .on_hover_text(format!("Remove {}", file.name))
                                .clicked()
                            {
                                remove = Some(index);
                            }
                        });
                }
            });
        });
    if let Some(index) = remove {
        chat.remove_local_attachment(&draft.attachments.remove(index));
    }
}

fn attachment_thumbnail(
    ui: &mut Ui,
    cache: &mut HashMap<String, Option<egui::TextureHandle>>,
    id: &str,
    encoded: &str,
    size: f32,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    if cache.len() >= 128 && !cache.contains_key(id) {
        cache.clear();
    }
    let texture = cache.entry(id.to_owned()).or_insert_with(|| {
        if encoded.len() > 48 * 1024 {
            return None;
        }
        decode_image_limited(encoded, 144, 512 * 1024, 144)
            .ok()
            .map(|image| {
                ui.ctx().load_texture(
                    format!("attachment-{id}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )
            })
    });
    if let Some(texture) = texture {
        let fitted = texture.resolution_vec2() * (size / texture.resolution_vec2().max_elem());
        let bounds = Rect::from_center_size(rect.center(), fitted);
        ui.painter().image(
            texture.id(),
            bounds,
            Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

fn paint_paperclip(ui: &Ui, button: &egui::Response) {
    let stroke = Stroke::new(1.55, ui.style().interact(button).fg_stroke.color);
    let center = button.rect.center();
    let point = |x: f32, y: f32| center + vec2(x, y);
    // The three rounded bends keep the clip legible at toolbar size.
    let points = [
        (-2.9, 1.5),
        (2.7, -4.1),
        (3.8, -4.5),
        (4.9, -4.0),
        (5.4, -2.9),
        (5.0, -1.6),
        (-2.0, 5.4),
        (-4.0, 6.4),
        (-6.0, 5.8),
        (-7.2, 4.2),
        (-7.2, 2.2),
        (-6.1, 0.4),
        (0.8, -6.5),
        (2.9, -7.3),
        (5.1, -7.0),
        (6.9, -5.6),
        (7.7, -3.4),
        (7.4, -1.2),
        (6.2, 0.8),
        (0.0, 7.0),
    ];
    ui.painter().add(egui::Shape::line(
        points.into_iter().map(|(x, y)| point(x, y)).collect(),
        stroke,
    ));
}

fn chat_status(chat: &Chat) -> (&'static str, &'static str, bool) {
    match chat.link {
        ProjectLink::StartingNetwork => ("Connecting", "Reconnecting to Tailscale…", true),
        ProjectLink::NetworkUnavailable => (
            "Offline",
            "Connect to Tailscale in Settings to reach this host.",
            false,
        ),
        ProjectLink::ConnectingSsh => ("Connecting", "Waiting for the saved SSH connection…", true),
        ProjectLink::SshUnavailable => (
            "Offline",
            "Open Server and connect to this host over SSH.",
            false,
        ),
        ProjectLink::Connected if !chat.joined && chat.replay_started => (
            "Loading chat",
            "Reading saved messages from the host…",
            true,
        ),
        ProjectLink::Connected
            if !chat.joined && chat.stream.is_none() && chat.connection_error.is_some() =>
        {
            (
                "Reconnecting",
                "Orb will retry the Codex connection automatically.",
                true,
            )
        }
        ProjectLink::Connected if !chat.joined => {
            ("Connecting", "Opening the Codex session on the host…", true)
        }
        ProjectLink::Connected if chat.pending.is_some() => (
            "Sending",
            "Waiting for the host to accept this prompt…",
            true,
        ),
        ProjectLink::Connected if chat.running && chat.turn.is_none() => {
            ("Starting", "Starting the Codex turn…", true)
        }
        ProjectLink::Connected if chat.running => ("Working", "Codex is working…", true),
        ProjectLink::Connected => ("Ready", "", false),
    }
}

fn connection_strip(ui: &mut Ui, chat: &mut Chat, bounds: Rect, detail: &str, busy: bool) -> f32 {
    let error = chat
        .connection_error
        .as_deref()
        .filter(|_| chat.link == ProjectLink::Connected);
    let can_retry = error.is_some() && chat.stream.is_none();
    let mut retry = false;
    let strip = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(bounds)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Frame::new()
                    .fill(Color32::from_rgb(27, 27, 31))
                    .inner_margin(egui::Margin::symmetric(12, 5))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if busy {
                                ui.add(egui::Spinner::new().size(12.0).color(SIDEBAR_ACCENT));
                            }
                            let message = if can_retry {
                                "Reconnecting to Codex…"
                            } else {
                                detail
                            };
                            if can_retry {
                                let width = (ui.available_width() - 66.0).max(1.0);
                                ui.add_sized([width, 18.0], egui::Label::new(message).truncate());
                                retry = ui
                                    .add(Button::new("Retry now").small().corner_radius(0))
                                    .clicked();
                            } else {
                                ui.add(egui::Label::new(message).wrap());
                            }
                        });
                        if let Some(error) = error {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(error).small().color(SIDEBAR_ACCENT),
                                )
                                .wrap(),
                            );
                        }
                    });
            },
        )
        .response
        .rect;
    ui.painter().hline(
        strip.x_range(),
        strip.bottom(),
        Stroke::new(1.0, Color32::from_gray(46)),
    );
    if retry {
        chat.retry_at = Instant::now();
        ui.request_repaint();
    }
    strip.bottom()
}

fn chat_placeholders(ui: &Ui, history: Rect) {
    if history.height() < 16.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(history);
    let mut y = history.top() + 13.0;
    for (right, lengths) in [
        (false, &[0.50, 0.38, 0.22][..]),
        (true, &[0.31, 0.25][..]),
        (false, &[0.47, 0.34, 0.22][..]),
        (true, &[0.31, 0.24][..]),
        (false, &[0.51, 0.36, 0.25][..]),
    ] {
        for length in lengths {
            if y + 7.0 > history.bottom() {
                return;
            }
            let width = history.width() * length;
            let x = if right {
                history.right() - width
            } else {
                history.left()
            };
            painter.rect_filled(
                Rect::from_min_size(pos2(x, y), vec2(width, 6.0)),
                3.0,
                Color32::from_gray(47),
            );
            y += 12.0;
        }
        y += 16.0;
    }
}

fn render_visible_messages(
    ui: &mut Ui,
    chat: &mut Chat,
    viewport: Rect,
    origin: f32,
    preview: &mut Option<ImageRequest>,
) {
    let overscan = viewport.height().min(240.0);
    let top = origin + viewport.top() - overscan;
    let bottom = origin + viewport.bottom() + overscan;
    let gap = ui.spacing().item_spacing.y;
    let columns = (ui.available_width() / 7.0).max(12.0);
    let mut skipped = 0.0;
    for row in &mut chat.messages {
        let start = ui.next_widget_position().y + skipped;
        let height = row.measured_height.unwrap_or_else(|| {
            if row.role == "tool" {
                24.0 + gap
            } else {
                26.0 + 18.0 * ((row.text.len() as f32 / columns).ceil().max(1.0))
            }
        });
        if start + height < top || start > bottom {
            skipped += height;
            continue;
        }
        if skipped > 0.0 {
            ui.add_space(skipped);
            skipped = 0.0;
        }
        let start = ui.next_widget_position().y;
        ui.push_id(egui::Id::unique(&row.id), |ui| {
            message_row(ui, row, &mut chat.markdown);
            if let Some(formatted) = &row.formatted {
                for path in &formatted.attachments {
                    attachments::card(
                        ui,
                        &attachments::Source {
                            host: chat.selected.host.clone(),
                            pid: chat.selected.project.pid.clone(),
                            path: path.clone(),
                        },
                        chat.attachment_dir.as_deref(),
                        #[cfg(target_os = "linux")]
                        &mut chat.inline_media,
                        #[cfg(target_os = "linux")]
                        chat.joined,
                    );
                }
                for path in &formatted.images {
                    let name = path.rsplit('/').next().unwrap_or("Chat image");
                    render_chat_image(
                        ui,
                        (path, name),
                        &chat.archived_images,
                        chat.image_transfer.as_ref(),
                        chat.joined,
                        &mut chat.image,
                        preview,
                    );
                }
            }
            for file in row.files.iter().flatten() {
                if file.archived_image() {
                    render_chat_image(
                        ui,
                        (&file.id, &file.name),
                        &chat.archived_images,
                        chat.image_transfer.as_ref(),
                        chat.joined,
                        &mut chat.image,
                        preview,
                    );
                } else {
                    if let Some(thumbnail) = &file.thumbnail {
                        attachment_thumbnail(ui, &mut chat.thumbnails, &file.id, thumbnail, 112.0);
                    }
                    ui.weak(&file.name);
                }
            }
        });
        row.measured_height = Some((ui.next_widget_position().y - start).max(1.0));
    }
    if skipped > 0.0 {
        ui.add_space(skipped);
    }
}

fn render_chat_image(
    ui: &mut Ui,
    (id, name): (&str, &str),
    images: &HashMap<String, Result<image_gallery::Preview, ImageLoadError>>,
    transfer: Option<&ImageTransfer>,
    connected: bool,
    viewer: &mut Option<image_gallery::Gallery>,
    request: &mut Option<ImageRequest>,
) {
    let size = vec2(ui.available_width().min(320.0), 166.0);
    let Some(available) = images.get(id) else {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if ui.is_rect_visible(rect) {
            let text = if connected {
                "Loading image…"
            } else {
                "Image loads when connected"
            };
            ui.painter().rect_filled(rect, 4.0, Color32::from_gray(34));
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(13.0),
                ui.visuals().weak_text_color(),
            );
            if connected && transfer.is_none() && request.is_none() {
                *request = Some(ImageRequest::automatic(id));
            }
        }
        return;
    };
    match available {
        Ok(image) => {
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            if ui.is_rect_visible(rect) {
                let texture = image.texture(ui.ctx());
                let original = texture.resolution_vec2();
                let scale = (size.x / original.x).min(size.y / original.y);
                ui.painter().image(
                    texture.id(),
                    Rect::from_min_size(rect.min, original * scale),
                    Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            if response
                .on_hover_text(format!("Open {name}"))
                .on_hover_cursor(egui::CursorIcon::ZoomIn)
                .clicked()
            {
                *viewer = Some(image_gallery::Gallery::new(name.to_owned(), image.clone()));
            }
        }
        Err(ImageLoadError::ApprovalRequired(path)) => {
            ui.weak("This image is outside the project folder.");
            ui.add(egui::Label::new(RichText::new(path.escape_debug().to_string()).monospace()).wrap());
            if ui
                .add_enabled(connected && transfer.is_none(), Button::new("Preview this server file"))
                .clicked()
            {
                *request = Some(ImageRequest { id: id.to_owned(), approved_path: Some(path.clone()) });
            }
        }
        Err(ImageLoadError::Message(error)) => {
            ui.weak(error);
            if ui
                .add_enabled(connected && transfer.is_none(), Button::new("Retry image"))
                .clicked()
            {
                *request = Some(ImageRequest::automatic(id));
            }
        }
    }
}

fn toolbar_button(ui: &mut Ui, width: f32, height: f32, label: &str) -> egui::Response {
    let response = ui.add_sized([width, height], Button::new("").frame(false));
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    response.on_hover_text(label)
}

fn paint_chevron(ui: &Ui, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    ui.painter()
        .line_segment([center + vec2(-3.5, -1.5), center + vec2(0.0, 2.0)], stroke);
    ui.painter()
        .line_segment([center + vec2(0.0, 2.0), center + vec2(3.5, -1.5)], stroke);
}

fn paint_toolbar_label(
    ui: &Ui,
    rect: Rect,
    label: &str,
    effort: Option<&str>,
    align: egui::Align2,
) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    let font = egui::FontId::proportional(12.0);
    let text_color = ui.visuals().text_color();
    if let Some(effort) = effort {
        let effort = painter.layout_no_wrap(format!(" · {effort}"), font.clone(), SIDEBAR_ACCENT);
        let model_max = (rect.width() - effort.size().x).max(0.0);
        let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, text_color);
        job.wrap.max_width = model_max;
        job.wrap.max_rows = 1;
        let model = painter.layout_job(job);
        let x = rect.right() - effort.size().x - model.size().x;
        painter.galley(
            pos2(x, rect.center().y - model.size().y * 0.5),
            model,
            text_color,
        );
        painter.galley(
            pos2(
                rect.right() - effort.size().x,
                rect.center().y - effort.size().y * 0.5,
            ),
            effort,
            SIDEBAR_ACCENT,
        );
    } else {
        let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, text_color);
        job.wrap.max_width = rect.width();
        job.wrap.max_rows = 1;
        let galley = painter.layout_job(job);
        painter.galley(
            align.align_size_within_rect(galley.size(), rect).min,
            galley,
            text_color,
        );
    }
}

fn composer_models(
    ui: &mut Ui,
    chat: &mut Chat,
    draft: &mut Draft,
    width: f32,
    height: f32,
    top: f32,
) -> bool {
    let model_label = nonempty(&draft.model).unwrap_or("Default");
    let short_label = short_model_label(model_label);
    let effort = nonempty(&draft.effort).or_else(|| {
        chat.model(&draft.model)
            .and_then(|model| model.effort.as_deref())
    });
    let reasoning = effort.map(reasoning_label);
    let model_label = match &reasoning {
        Some(reasoning) => format!("Model and reasoning · {short_label} · {reasoning}"),
        None => format!("Model and reasoning · {short_label}"),
    };
    let button = toolbar_button(ui, width, height, &model_label);
    let label = Rect::from_min_max(button.rect.min, button.rect.max - vec2(19.0, 0.0));
    paint_toolbar_label(
        ui,
        label,
        short_label,
        reasoning.as_deref(),
        egui::Align2::RIGHT_CENTER,
    );
    paint_chevron(
        ui,
        button.rect.right_center() - vec2(9.0, 0.0),
        ui.visuals().weak_text_color(),
    );
    let menu_width = (ui.clip_rect().width() - 24.0).clamp(116.0, 250.0);
    composer_popup(
        &button,
        ui,
        menu_width,
        egui::RectAlign::TOP_END,
        top,
        |ui| {
            ui.strong("Model");
            let column_width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
            let mut choices = chat.models.iter().map(Some).chain(std::iter::once(None));
            while let Some(first) = choices.next() {
                ui.horizontal(|ui| {
                    for model in std::iter::once(first).chain(choices.next()) {
                        let id = model.map_or("", |model| &model.id);
                        let label = model.map_or("Default", |model| short_model_label(&model.id));
                        let selected = draft.model == id;
                        if menu_choice(ui, label, column_width, selected, None) && !selected {
                            draft.model = id.into();
                            draft.effort = model
                                .and_then(|model| model.effort.clone())
                                .unwrap_or_default();
                        }
                    }
                });
            }
            if chat.models_stream.is_some() {
                ui.add(egui::Spinner::new().size(12.0));
            } else if chat.models.is_empty() || chat.models_error.is_some() {
                let detail = chat.models_error.clone().unwrap_or_else(|| {
                    if chat.joined {
                        "No models returned by the host."
                    } else {
                        "Connect to Codex to load models."
                    }
                    .into()
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(chat.joined, Button::new("Retry").small().corner_radius(0))
                        .clicked()
                    {
                        chat.refresh_models();
                    }
                    ui.add(egui::Label::new(RichText::new(&detail).weak().small()).truncate())
                        .on_hover_text(detail);
                });
            }
            ui.separator();
            ui.strong("Reasoning");
            let model = chat.model(&draft.model);
            if let Some(model) = model.filter(|model| !model.efforts.is_empty()) {
                for row in model.efforts.chunks(2) {
                    ui.horizontal(|ui| {
                        for effort in row {
                            let selected = draft.effort == *effort
                                || (draft.effort.is_empty()
                                    && model.effort.as_ref() == Some(effort));
                            if menu_choice(
                                ui,
                                &reasoning_label(effort),
                                column_width,
                                selected,
                                None,
                            ) {
                                draft.model.clone_from(&model.id);
                                draft.effort.clone_from(effort);
                                ui.close();
                            }
                        }
                    });
                }
            } else {
                ui.weak(if model.is_some() {
                    "This model has no reasoning options."
                } else {
                    "Choose a model to see its reasoning options."
                });
            }
        },
    )
}

fn short_model_label(label: &str) -> &str {
    label.strip_prefix("gpt-").unwrap_or(label)
}

pub(super) fn square_popup_frame(ui: &Ui) -> Frame {
    Frame::popup(ui.style())
        .corner_radius(0)
        .inner_margin(8)
        .fill(Color32::from_rgb(28, 28, 32))
        .stroke(Stroke::new(1.0, Color32::from_gray(62)))
}

fn composer_popup(
    button: &egui::Response,
    ui: &Ui,
    width: f32,
    align: egui::RectAlign,
    top: f32,
    content: impl FnOnce(&mut Ui),
) -> bool {
    let frame = square_popup_frame(ui);
    let height = (button.rect.top() - top - 19.0).clamp(42.0, 330.0);
    let mut anchor = button.rect;
    if align == egui::RectAlign::TOP_END {
        anchor.max.x = ui.clip_rect().right() - 12.0;
    }
    egui::Popup::menu(button)
        .anchor(anchor)
        .align(align)
        .align_alternatives(&[])
        .gap(5.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .frame(frame)
        .show(|ui| {
            ui.set_width((width - 16.0).max(1.0));
            egui::ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(0.0)
                .auto_shrink([false, true])
                .show(ui, content);
        })
        .is_some()
}

fn menu_choice(
    ui: &mut Ui,
    label: &str,
    width: f32,
    selected: bool,
    permission: Option<Permission>,
) -> bool {
    let (rect, mut response) =
        ui.allocate_exact_size(vec2(width.max(1.0), 27.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    if selected || response.hovered() || response.has_focus() {
        let fill = if selected {
            Color32::from_rgb(62, 47, 41)
        } else {
            Color32::from_gray(43)
        };
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    let color = if selected {
        SIDEBAR_ACCENT
    } else {
        Color32::from_rgb(218, 216, 220)
    };
    let left = if let Some(permission) = permission {
        paint_permission_icon(ui, rect.left_center() + vec2(13.0, 0.0), permission, color);
        27.0
    } else {
        7.0
    };
    if selected {
        let center = rect.right_center() - vec2(10.0, 0.0);
        ui.painter().line_segment(
            [center + vec2(-4.0, 0.0), center + vec2(-1.0, 3.0)],
            Stroke::new(1.5, color),
        );
        ui.painter().line_segment(
            [center + vec2(-1.0, 3.0), center + vec2(4.0, -3.0)],
            Stroke::new(1.5, color),
        );
    }
    paint_header_label(
        ui,
        Rect::from_min_max(
            rect.min + vec2(left, 0.0),
            rect.max - vec2(if selected { 19.0 } else { 4.0 }, 0.0),
        ),
        label,
        12.0,
        color,
    );
    if let Some(permission) = permission {
        response = response.on_hover_text(match permission {
            Permission::Read => "Inspect project files with a read-only sandbox.",
            Permission::Workspace => {
                "Edit project files and run commands in the workspace sandbox."
            }
            Permission::Full => {
                "Run unrestricted commands on the host and control the selected desktop."
            }
        });
    } else {
        response = response.on_hover_text(label);
    }
    response.clicked()
}

fn paint_permission_icon(ui: &Ui, center: egui::Pos2, permission: Permission, color: Color32) {
    let stroke = Stroke::new(1.15, color);
    let painter = ui.painter();
    match permission {
        Permission::Read => {
            painter.add(egui::Shape::closed_line(
                [
                    (-7.0, 0.0),
                    (-3.0, -3.5),
                    (0.0, -4.3),
                    (3.0, -3.5),
                    (7.0, 0.0),
                    (3.0, 3.5),
                    (0.0, 4.3),
                    (-3.0, 3.5),
                ]
                .map(|(x, y)| center + vec2(x, y))
                .to_vec(),
                stroke,
            ));
            painter.circle_filled(center, 1.7, color);
        }
        Permission::Workspace => {
            painter.add(egui::Shape::closed_line(
                [
                    (-6.0, 4.5),
                    (-6.0, -4.5),
                    (-1.5, -4.5),
                    (0.0, -2.4),
                    (6.0, -2.4),
                    (6.0, 4.5),
                ]
                .map(|(x, y)| center + vec2(x, y))
                .to_vec(),
                stroke,
            ));
        }
        Permission::Full => {
            painter.rect_stroke(
                Rect::from_center_size(center + vec2(0.0, 2.0), vec2(10.0, 7.0)),
                0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.add(egui::Shape::line(
                [
                    (1.0, -1.5),
                    (1.0, -4.0),
                    (2.8, -5.5),
                    (4.8, -4.0),
                    (4.8, -2.8),
                ]
                .map(|(x, y)| center + vec2(x - 3.0, y))
                .to_vec(),
                stroke,
            ));
        }
    }
}

fn reasoning_label(effort: &str) -> String {
    if effort == "xhigh" {
        return "Extra high".into();
    }
    let mut chars = effort.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn composer_permissions(ui: &mut Ui, permission: &mut Permission) {
    ui.strong("Permissions");
    let width = ui.available_width();
    for mode in [Permission::Read, Permission::Workspace, Permission::Full] {
        if menu_choice(ui, mode.label(), width, *permission == mode, Some(mode)) {
            *permission = mode;
            ui.close();
        }
    }
}

fn message_row(ui: &mut Ui, row: &mut Message, markdown: &mut egui_commonmark::CommonMarkCache) {
    if row.role == "tool" {
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            ui.make_persistent_id("tool"),
            false,
        )
        .show_header(ui, |ui| {
            let title = format!("{}  ·  {}", row.title, row.status);
            ui.add(egui::Label::new(&title).truncate())
                .on_hover_text(title);
        })
        .body(|ui| {
            ui.add(
                egui::Label::new(RichText::new(&row.text).monospace())
                    .wrap()
                    .selectable(true),
            );
        });
        return;
    }
    if row.role == "assistant" {
        let formatted = row
            .formatted
            .get_or_insert_with(|| prepare_markdown(&row.text));
        if formatted.text.trim().is_empty()
            && (!formatted.images.is_empty() || !formatted.attachments.is_empty())
        {
            return;
        }
    }
    let user = row.role == "user";
    let width = ui.available_width() * if user { 0.87 } else { 0.96 };
    let layout = if user {
        Layout::right_to_left(Align::Min)
    } else {
        Layout::left_to_right(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        Frame::new()
            .fill(if user {
                SIDEBAR_ACCENT
            } else {
                Color32::from_rgb(33, 33, 36)
            })
            .corner_radius(12)
            .inner_margin(9)
            .show(ui, |ui| {
                ui.set_max_width(width - 18.0);
                let color = if user {
                    Color32::from_rgb(37, 26, 21)
                } else if row.role == "error" {
                    SIDEBAR_ACCENT
                } else {
                    ui.visuals().text_color()
                };
                if row.role == "assistant" {
                    ui.vertical(|ui| {
                        if let Some(formatted) = &row.formatted {
                            responsive_markdown(ui, markdown, &formatted.text);
                        }
                        if !row.text.trim().is_empty() {
                            ui.add_space(3.0);
                            ui.horizontal(|ui| copy_button(ui, "Copy message", &row.text, true));
                        }
                    });
                    return;
                }
                if row.text.is_empty() && row.files.as_ref().is_some_and(|files| !files.is_empty())
                {
                    ui.colored_label(color, "Attached files");
                    return;
                }
                ui.add(
                    egui::Label::new(RichText::new(&row.text).color(color))
                        .halign(Align::Min)
                        .wrap()
                        .selectable(true),
                )
                .context_menu(|ui| copy_row(ui, row));
            });
    });
    ui.add_space(4.0);
}

// Keep Markdown blocks intact, with selectable syntax-highlighted fenced code.
fn responsive_markdown(ui: &mut Ui, markdown: &mut egui_commonmark::CommonMarkCache, source: &str) {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

    let parser = Parser::new_ext(source, Options::ENABLE_TABLES);
    let references = parser
        .reference_definitions()
        .iter()
        .map(|(_, definition)| &source[definition.span.clone()])
        .collect::<Vec<_>>();
    let mut events = parser.into_offset_iter();
    let mut from = 0;
    let mut nesting = 0usize;
    while let Some((event, span)) = events.next() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) if nesting == 0 => {
                render_markdown(ui, markdown, &source[from..span.start], &references);
                let language = match &kind {
                    pulldown_cmark::CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or_default()
                    }
                    pulldown_cmark::CodeBlockKind::Indented => "",
                };
                let mut code = String::new();
                for (event, _) in events.by_ref() {
                    match event {
                        Event::Text(text) => code.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                render_code_block(ui, language, &code);
                from = span.end;
            }
            Event::Start(Tag::Table(_)) if nesting == 0 => {
                render_markdown(ui, markdown, &source[from..span.start], &references);
                ui.scope(|ui| {
                    // The table scrolls horizontally, so let cells keep their text width.
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    render_markdown(ui, markdown, &source[span.clone()], &references);
                });
                events.by_ref().any(|(event, _)| matches!(event, Event::End(TagEnd::Table)));
                from = span.end;
            }
            Event::Start(_) => nesting += 1,
            Event::End(_) => nesting = nesting.saturating_sub(1),
            _ => {}
        }
    }
    render_markdown(
        ui,
        markdown,
        &source[from..],
        if from == 0 { &[] } else { &references },
    );
}

// Match Pip's chat line breaks and linkify bare web URLs outside Markdown links and code.
fn absolute_image_path(path: &str) -> bool {
    path.starts_with('/') && !path.starts_with("//")
}

fn artifact_image(path: &str) -> bool {
    let filename = path.split(['?', '#']).next().unwrap_or(path);
    filename.rsplit_once('.').is_some_and(|(_, suffix)| {
        matches!(
            suffix.to_ascii_lowercase().as_str(),
            "png" | "apng" | "jpg" | "jpeg" | "webp" | "gif"
        )
    })
}

fn is_playable_attachment(path: &str) -> bool {
    absolute_image_path(path)
        && attachments::extension(path)
            .as_deref()
            .and_then(attachments::media_type)
            .is_some()
}

fn prepare_markdown(source: &str) -> ChatMarkdown {
    use pulldown_cmark::{
        Event, LinkType, Options, Parser, Tag, TagEnd, utils::TextMergeWithOffset,
    };
    if !source.contains(['\n', '!', '[']) && !source.contains("http") {
        return ChatMarkdown {
            text: source.to_owned(),
            images: Vec::new(),
            attachments: Vec::new(),
        };
    }
    let mut images = Vec::new();
    let mut attachments = Vec::new();
    let mut out = String::new();
    let mut at = 0;
    let mut literal = 0;
    let options = Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_TASKLISTS;
    let events = Parser::new_ext(source, options).into_offset_iter();
    for (event, span) in TextMergeWithOffset::new(events) {
        match event {
            Event::Start(Tag::Image {
                dest_url,
                link_type,
                ..
            }) if span.start >= at => {
                let path = dest_url
                    .strip_prefix("sandbox:")
                    .or_else(|| dest_url.strip_prefix("file://"))
                    .unwrap_or(&dest_url);
                if absolute_image_path(path) {
                    out.push_str(&source[at..span.start]);
                    at = span.end;
                    if (artifact_image(path)
                        || !path.starts_with("/mnt/data/") && !is_playable_attachment(path))
                        && !images.iter().any(|image| image == path)
                    {
                        images.push(path.to_owned());
                    }
                    if (path.starts_with("/mnt/data/") || is_playable_attachment(path))
                        && !attachments.iter().any(|file| file == path)
                    {
                        attachments.push(path.to_owned());
                    }
                } else if link_type == LinkType::Inline
                    && (dest_url.starts_with("https://") || dest_url.starts_with("http://"))
                {
                    // Leave external images as explicit links.
                    out.push_str(&source[at..span.start]);
                    out.push_str(
                        source[span.clone()]
                            .strip_prefix('!')
                            .unwrap_or(&source[span.clone()]),
                    );
                    at = span.end;
                }
                literal += 1;
            }
            Event::Start(Tag::Link { dest_url, .. }) if span.start >= at => {
                let path = dest_url
                    .strip_prefix("sandbox:")
                    .or_else(|| dest_url.strip_prefix("file://"))
                    .unwrap_or(&dest_url);
                if absolute_image_path(path)
                    && artifact_image(path)
                    && !images.iter().any(|image| image == path)
                {
                    images.push(path.to_owned());
                }
                if (path.starts_with("/mnt/data/") || is_playable_attachment(path))
                    && !attachments.iter().any(|file| file == path)
                {
                    attachments.push(path.to_owned());
                }
                literal += 1;
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => literal += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => literal -= 1,
            Event::SoftBreak if literal == 0 && span.start >= at => {
                out.push_str(&source[at..span.start]);
                out.push_str("  ");
                at = span.start;
            }
            Event::Text(_) if literal == 0 && span.start >= at => {
                let content = &source[span.clone()];
                for (offset, _) in content.match_indices("http") {
                    let rest = &content[offset..];
                    if !rest.starts_with("https://") && !rest.starts_with("http://") {
                        continue;
                    }
                    if offset > 0
                        && content[..offset].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                    {
                        continue;
                    }
                    let url = rest
                        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
                    let mut end = url.len();
                    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
                        let extra = url
                            .matches(close)
                            .count()
                            .saturating_sub(url.matches(open).count());
                        for _ in 0..extra {
                            if url[..end].ends_with(close) {
                                end -= 1;
                            }
                        }
                    }
                    let url = &url[..end];
                    let start = span.start + offset;
                    if start < at || url.len() <= "https://".len() {
                        continue;
                    }
                    out.push_str(&source[at..start]);
                    out.push('<');
                    out.push_str(url);
                    out.push('>');
                    at = start + url.len();
                }
            }
            _ => {}
        }
    }
    out.push_str(&source[at..]);
    ChatMarkdown {
        text: out,
        images,
        attachments,
    }
}

fn render_markdown(
    ui: &mut Ui,
    markdown: &mut egui_commonmark::CommonMarkCache,
    source: &str,
    references: &[&str],
) {
    if !source.trim().is_empty() {
        // Each block gets its own width so a long token cannot widen later paragraphs.
        let available = ui.available_rect_before_wrap();
        ui.scope_builder(UiBuilder::new().max_rect(available), |ui| {
            ui.set_max_width(available.width());
            #[cfg(target_os = "linux")]
            {
                ui.style_mut().interaction.selectable_labels = true;
            }
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = Color32::from_gray(214);
            let with_refs;
            let source = if references.is_empty() {
                source
            } else {
                with_refs = format!("{source}\n\n{}", references.join("\n"));
                &with_refs
            };
            egui_commonmark::CommonMarkViewer::new()
                .table_column_spacing(16.0)
                .show(ui, markdown, source);
        });
    }
}

fn render_code_block(ui: &mut Ui, language: &str, code: &str) {
    use egui_extras::syntax_highlighting::{CodeTheme, highlight};
    let code = code.strip_suffix('\n').unwrap_or(code);
    Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(8)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.weak(if language.is_empty() {
                    "Code"
                } else {
                    language
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy_button(ui, "Copy code", code, false);
                });
            });
            let theme = CodeTheme::from_style(ui.style());
            let job = highlight(ui.ctx(), ui.style(), &theme, code, language);
            ui.add(egui::Label::new(job).wrap().selectable(true));
        });
}

fn copy_button(ui: &mut Ui, label: &str, text: &str, show_label: bool) {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|input| input.time);
    let copied = ui
        .data(|data| data.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
    let caption = match (show_label, copied) {
        (true, false) => "🗐  Copy",
        (true, true) => "✔  Copied",
        (false, false) => "🗐",
        (false, true) => "✔",
    };
    let response = ui
        .add_sized(
            [if show_label { 68.0 } else { 30.0 }, 30.0],
            Button::new(RichText::new(caption).weak()).frame(false),
        )
        .on_hover_text(if copied { "Copied" } else { label });
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if response.clicked() {
        ui.copy_text(text.to_owned());
        ui.data_mut(|data| data.insert_temp(id, now + 1.2));
        ui.ctx().request_repaint_after(Duration::from_millis(1200));
    }
}

fn copy_row(ui: &mut Ui, row: &Message) {
    if ui.button("Copy message").clicked() {
        ui.copy_text(row.text.clone());
        ui.close();
    }
}

fn load_chat_image(host: &str, request: Value) -> Result<ImageFrames, ImageLoadError> {
    let unavailable = || ImageLoadError::Message("Couldn’t load the image from the server.".into());
    let mut stream = Stream::open(host, request).ok_or_else(unavailable)?;
    let deadline = Instant::now() + Duration::from_secs(43);
    while Instant::now() < deadline {
        match stream.read() {
            Ok(Some(event)) => {
                if let Some(path) = event["external_image"].as_str() {
                    return Err(ImageLoadError::ApprovalRequired(path.to_owned()));
                }
                let encoded = event["image"].as_str().ok_or_else(|| {
                    event["error"].as_str().map_or_else(unavailable, |message| {
                        ImageLoadError::Message(message.to_owned())
                    })
                })?;
                let preview_size = if cfg!(target_os = "android") {
                    1024
                } else {
                    1536
                };
                return decode_chat_frames(encoded, preview_size).map_err(ImageLoadError::Message);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(()) => return Err(unavailable()),
        }
    }
    Err(ImageLoadError::Message("Image preview timed out.".into()))
}

fn decode_chat_frames(encoded: &str, size: u32) -> Result<ImageFrames, String> {
    use image::{AnimationDecoder, ImageDecoder};
    let invalid = |_| "Couldn’t decode this image.".to_owned();
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid image preview.".to_owned())?;
    let format = image::guess_format(&data).map_err(invalid)?;
    let image_data = std::io::Cursor::new(data.as_slice());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    let animation = match format {
        image::ImageFormat::Gif => {
            let mut decoder = image::codecs::gif::GifDecoder::new(image_data).map_err(invalid)?;
            decoder.set_limits(limits).map_err(invalid)?;
            Some(decoder.into_frames())
        }
        image::ImageFormat::WebP => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(image_data).map_err(invalid)?;
            if decoder.has_animation() {
                decoder.set_limits(limits).map_err(invalid)?;
                Some(decoder.into_frames())
            } else {
                None
            }
        }
        image::ImageFormat::Png => {
            let mut png_limits = limits;
            png_limits.max_image_width = Some(8192);
            png_limits.max_image_height = Some(8192);
            png_limits.max_alloc = Some(128 * 1024 * 1024);
            let decoder = image::codecs::png::PngDecoder::with_limits(image_data, png_limits)
                .map_err(invalid)?;
            let (width, height) = decoder.dimensions();
            if width <= 4096 && height <= 4096 && decoder.is_apng().map_err(invalid)? {
                Some(decoder.apng().map_err(invalid)?.into_frames())
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(animation) = animation else {
        return decode_image_limited(encoded, 8192, 128 * 1024 * 1024, size)
            .map(|image| vec![(image, Duration::ZERO)]);
    };
    let mut frames = Vec::new();
    let mut bytes = 0;
    for frame in animation.take(601) {
        let frame = frame.map_err(invalid)?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay = Duration::from_secs_f64(f64::from(numerator) / f64::from(denominator) / 1000.0)
            .max(Duration::from_millis(20));
        let rgba = image::DynamicImage::ImageRgba8(frame.into_buffer())
            .thumbnail(size.min(768), size.min(768))
            .into_rgba8();
        bytes += rgba.as_raw().len();
        if bytes > 24 * 1024 * 1024 || frames.len() == 600 {
            frames.truncate(1);
            break;
        }
        frames.push((
            egui::ColorImage::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                rgba.as_raw(),
            ),
            delay,
        ));
    }
    if frames.is_empty() {
        return Err("This animation contains no frames.".into());
    }
    Ok(frames)
}

fn decode_image_limited(
    encoded: &str,
    max_dimension: u32,
    max_alloc: u64,
    preview_size: u32,
) -> Result<egui::ColorImage, String> {
    let error = |_| "Couldn’t decode this image preview.".to_owned();
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid image preview.".to_owned())?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| "Unknown image format.".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dimension);
    limits.max_image_height = Some(max_dimension);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .map_err(error)?
        .thumbnail(preview_size, preview_size)
        .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

#[cfg(test)]
#[test]
fn previews_markdown_images_from_the_project_folder() {
    let path = "/home/example/My%20Project/assets/sandy-shore-preview.png";
    let result = prepare_markdown(&format!(
        "Added a sandy edge.\n\n![Island with sandy edge]({path})"
    ));
    assert_eq!(result.images, [path]);
    assert_eq!(result.text.trim(), "Added a sandy edge.");
    assert!(result.attachments.is_empty());

    let result = prepare_markdown(&format!("[Screenshot](file://{path})"));
    assert_eq!(result.images, [path]);
    let result = prepare_markdown("![Island](https://example.com/screenshot.png)");
    assert!(result.images.is_empty());
}

#[cfg(test)]
#[test]
fn recognizes_playable_links_and_embeds_without_treating_source_as_video() {
    let video = "/home/example/project/Three%20Moons.mp4";
    let result = prepare_markdown(&format!("[Watch]({video})"));
    assert_eq!(result.attachments, [video]);
    assert!(result.images.is_empty());

    let result = prepare_markdown(&format!("![Watch]({video})"));
    assert_eq!(result.attachments, [video]);
    assert!(result.images.is_empty());
    assert!(result.text.is_empty());

    let result = prepare_markdown("[Source](/home/example/project/main.ts)");
    assert!(result.attachments.is_empty());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn copies_selected_inline_code_from_a_chat_reply() {
    use egui::{Event, Modifiers, OutputCommand, PointerButton, RawInput, Shape, text::CCursor};

    let ctx = egui::Context::default();
    let mut cache = egui_commonmark::CommonMarkCache::default();
    let mut message = Message {
        role: "assistant".into(),
        text: "Sample value: `demo-value-42`".into(),
        ..Default::default()
    };
    let mut draw = |events| {
        ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420.0, 135.0))),
                events,
                ..Default::default()
            },
            |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                egui::ScrollArea::vertical()
                    .scroll_source(chat_scroll_source())
                    .show(ui, |ui| message_row(ui, &mut message, &mut cache));
            },
        )
    };
    let first = draw(vec![]);
    let (start, end) = first
        .shapes
        .iter()
        .find_map(|shape| {
            let Shape::Text(text) = &shape.shape else {
                return None;
            };
            let source = text.galley.text();
            let token = source.find("demo-value-42")?;
            let start = token + "demo-".len();
            let end = start + "value".len();
            let at = |byte| {
                let cursor = CCursor::new(source[..byte].chars().count());
                text.pos + text.galley.pos_from_cursor(cursor).center().to_vec2()
            };
            Some((at(start) + vec2(0.1, 0.0), at(end) - vec2(0.1, 0.0)))
        })
        .expect("inline code laid out as text");
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = draw(vec![Event::PointerMoved(start), button(start, true)]);
    let _ = draw(vec![Event::PointerMoved(end)]);
    let _ = draw(vec![button(end, false)]);
    let copied = draw(vec![Event::Copy]).platform_output.commands;
    assert!(
        copied
            .iter()
            .any(|command| matches!(command, OutputCommand::CopyText(text) if text == "value")),
        "{copied:?}"
    );
}

#[cfg(all(test, target_os = "linux"))]
mod desktop_sidebar_tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Shape};

    #[test]
    fn chat_header_toggle_and_selector_work_independently() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1160.0, 760.0));
        let mut projects = Projects::new(None);
        projects.select(Some(Selection {
            host: "fixture".into(),
            label: "Preview".into(),
            project: Project {
                pid: "fixture".into(),
                name: "Orb Studios".into(),
                root: "/tmp".into(),
            },
        }));
        let mut desktops = desktops::Desktops::default();
        let servers = crate::servers::Servers::new(None);
        let mut draw = |events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let bar = Rect::from_min_size(
                        screen.min,
                        vec2(screen.width(), crate::linux::window_tabs::HEIGHT),
                    );
                    crate::linux::window_tabs::show(ui, bar, projects.tabs(), true, false);
                    projects.show(
                        ui,
                        Rect::from_min_max(bar.left_bottom(), screen.max),
                        false,
                        &mut false,
                        &mut desktops,
                        &servers,
                        crate::tailnet::State::Disconnected,
                    );
                },
            )
        };
        let shows = |output: egui::FullOutput, text| {
            output.shapes.into_iter().any(|clip| match clip.shape {
                Shape::Text(shape) => shape.galley.text() == text,
                _ => false,
            })
        };
        let click = |draw: &mut dyn FnMut(Vec<Event>) -> egui::FullOutput, pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let _ = draw(vec![Event::PointerMoved(pos), button(true)]);
            draw(vec![button(false)])
        };
        assert!(!shows(draw(vec![]), "Desktops"));
        assert!(!shows(click(&mut draw, pos2(1019.0, 20.0)), "Desktops"));
        assert!(shows(click(&mut draw, pos2(1133.0, 65.0)), "Desktops"));
        let _ = click(&mut draw, pos2(1000.0, 185.0));
        assert!(shows(draw(vec![]), "Refresh desktops"));
        assert!(!shows(click(&mut draw, pos2(1133.0, 115.0)), "Desktops"));
        assert!(shows(click(&mut draw, pos2(1133.0, 65.0)), "Desktops"));
        assert!(!shows(draw(vec![]), "Refresh desktops"));
    }
}

#[cfg(test)]
#[test]
fn outside_image_preview_requires_clicking_the_approved_path() {
    use egui::{Event, PointerButton, RawInput, Shape};

    let ctx = egui::Context::default();
    let path = "/var/tmp/orb preview%20.png";
    let id = "/var/tmp/orb%20preview%2520.png";
    let mut images = HashMap::new();
    images.insert(id.to_owned(), Err(ImageLoadError::ApprovalRequired(path.to_owned())));
    let draw = |events| {
        let mut request = None;
        let output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
            render_chat_image(ui, (id, "preview"), &images, None, true, &mut None, &mut request);
        });
        (request, output)
    };
    let (request, output) = draw(vec![]);
    assert!(request.is_none());
    let pos = output.shapes.iter().find_map(|item| match &item.shape {
        Shape::Text(text) if text.galley.text() == "Preview this server file" => {
            Some(text.pos + text.galley.size() * 0.5)
        }
        _ => None,
    }).expect("outside image approval button");
    let button = |pressed| Event::PointerButton {
        pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    draw(vec![Event::PointerMoved(pos), button(true)]);
    let request = draw(vec![button(false)]).0.expect("explicit approval");
    assert_eq!(request.id, id);
    assert_eq!(request.payload("project"), json!({"mode":"chat_external_image","path":path}));
    assert_eq!(ImageRequest::automatic(id).payload("project")["mode"], "chat_artifact");
}

#[cfg(test)]
#[test]
fn ranks_recent_projects_before_alphabetical_untouched_projects() {
    let mut catalog = Catalog {
        items: ["Zebra", "Alpha", "Middle", "Recent"]
            .into_iter()
            .map(|name| Project { pid: name.into(), root: String::new(), name: name.into() })
            .collect(),
        recent: HashMap::from([("Recent".into(), 2), ("Middle".into(), 4)]),
        ..Catalog::default()
    };
    catalog.sort_projects();
    assert_eq!(
        catalog.items.iter().map(|project| project.name.as_str()).collect::<Vec<_>>(),
        ["Middle", "Recent", "Alpha", "Zebra"]
    );
}

#[cfg(test)]
#[test]
fn chat_markdown_renders_table_columns_and_scrolls_on_a_narrow_screen() {
    use egui::{Event, RawInput, Shape, TouchDeviceId, TouchId, TouchPhase};

    let ctx = egui::Context::default();
    let mut cache = egui_commonmark::CommonMarkCache::default();
    let text = concat!(
        "Before the table.\n\n",
        "| Related ticket | Status | What it covers |\n",
        "| --- | --- | --- |\n",
        "| [Quizzes, exams, and assignments](https://example.com/ticket) | Completed | Classroom quizzes and assessments |\n",
        "| Grading system | In review | Grading configuration |\n\n",
        "After the table.",
    );
    let mut message = Message {
        role: "assistant".into(),
        text: text.into(),
        ..Default::default()
    };
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(330.0, 480.0));
    let mut frame = |events| {
        ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                egui::ScrollArea::vertical()
                    .scroll_source(egui::scroll_area::ScrollSource::ALL)
                    .show(ui, |ui| message_row(ui, &mut message, &mut cache));
            },
        )
    };
    let touch = |phase, pos| Event::Touch {
        device_id: TouchDeviceId(1),
        id: TouchId(1),
        phase,
        pos,
        force: None,
    };
    frame(vec![
        touch(TouchPhase::Start, screen.min),
        touch(TouchPhase::End, screen.min),
    ]);
    let first = frame(vec![]);
    let locate = |output: &egui::FullOutput, value| {
        output.shapes.iter().find_map(|item| match &item.shape {
            Shape::Text(text) if text.galley.text() == value => Some((text.pos, item.clip_rect, text.galley.rows.len())),
            _ => None,
        })
    };
    let (ticket, clip, heading_lines) = locate(&first, "Related ticket").expect("table header");
    let (status, _, _) = locate(&first, "Status").expect("second column");
    let (_, _, completed_lines) = locate(&first, "Completed").expect("status cell");
    assert_eq!(heading_lines, 1);
    assert_eq!(completed_lines, 1);
    assert!((status.y - ticket.y).abs() < 3.0 && status.x > ticket.x);
    assert!(clip.right() <= screen.right());
    assert!(locate(&first, "After the table.").is_some());

    let middle = pos2(clip.center().x, ticket.y + 14.0);
    frame(vec![
        touch(TouchPhase::Start, middle),
        Event::PointerMoved(middle),
        Event::PointerButton {
            pos: middle,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    let end = middle - vec2(45.0, 0.0);
    frame(vec![touch(TouchPhase::Move, end), Event::PointerMoved(end)]);
    let end = end - vec2(12.0, 0.0);
    frame(vec![touch(TouchPhase::Move, end), Event::PointerMoved(end)]);
    let scrolled = frame(vec![]);
    let (scrolled_status, _, _) = locate(&scrolled, "Status").expect("visible scrolled column");
    assert!(scrolled_status.x < status.x);
}
