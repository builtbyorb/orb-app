use crate::{
    NavigationIcon, SIDEBAR_ACCENT, desktops, navigation_button, save_json, sidebar_trigger,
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
    path::PathBuf,
    time::{Duration, Instant},
};

#[link(name = "orbts")]
unsafe extern "C" {
    fn OrbProjectStart(peer: *const c_char, request: *const c_char) -> u64;
    fn OrbProjectStop(id: u64);
    fn OrbProjectSend(id: u64, request: *const c_char) -> c_int;
    fn OrbProjectRead(id: u64, buffer: *mut c_char, capacity: c_int) -> c_int;
}

struct Stream(u64, Vec<u8>);

impl Stream {
    fn open(host: &str, request: Value) -> Option<Self> {
        let host = CString::new(host).ok()?;
        let request = CString::new(request.to_string()).ok()?;
        let id = unsafe { OrbProjectStart(host.as_ptr(), request.as_ptr()) };
        (id != 0).then(|| Self(id, vec![0; 4096]))
    }

    // Ok(None) means the worker is still connected and no frame is ready.
    fn read(&mut self) -> Result<Option<Value>, ()> {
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

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct Draft {
    text: String,
    model: String,
    effort: String,
    desktop: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    active: Option<Selection>,
    drafts: BTreeMap<String, Draft>,
}

#[derive(Default)]
struct Catalog {
    installed: bool,
    repair: bool,
    stream: Option<Stream>,
    items: Vec<Project>,
    error: Option<String>,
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
}

#[derive(Deserialize)]
struct Media {
    id: String,
    name: String,
    mime: Option<String>,
    #[serde(default)]
    worker: bool,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    efforts: Vec<String>,
    effort: Option<String>,
    #[serde(default)]
    preferred: bool,
}

struct Chat {
    selected: Selection,
    stream: Option<Stream>,
    models_stream: Option<Stream>,
    models_error: Option<String>,
    tool: Option<(String, bool, Stream)>,
    models: Vec<Model>,
    messages: Vec<Message>,
    positions: HashMap<String, usize>,
    replay_started: bool,
    running: bool,
    turn: Option<String>,
    queue: Vec<Message>,
    markdown: egui_commonmark::CommonMarkCache,
    clipboard: Option<String>,
    joined: bool,
    error: Option<String>,
    retry_at: Instant,
    seq: u64,
    pending: Option<(u64, String)>,
    attempt: Option<(String, bool, String)>,
    permission: &'static str,
    confirm_full: bool,
    viewer_wait: Option<(String, Instant)>,
    inventory_requested: bool,
    image: Option<(String, egui::TextureHandle)>,
    image_request: Option<(u64, String)>,
    image_work: Option<std::sync::mpsc::Receiver<Result<(String, egui::ColorImage), String>>>,
}

impl Chat {
    fn new(selected: Selection) -> Self {
        Self {
            selected,
            stream: None,
            models_stream: None,
            models_error: None,
            tool: None,
            models: Vec::new(),
            messages: Vec::new(),
            positions: HashMap::new(),
            replay_started: false,
            running: false,
            turn: None,
            queue: Vec::new(),
            markdown: egui_commonmark::CommonMarkCache::default(),
            clipboard: None,
            joined: false,
            error: None,
            retry_at: Instant::now(),
            seq: 1,
            pending: None,
            attempt: None,
            permission: "read",
            confirm_full: false,
            viewer_wait: None,
            inventory_requested: false,
            image: None,
            image_request: None,
            image_work: None,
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

    fn submit(&mut self, draft: &Draft, steer: bool) {
        if !self.joined || self.pending.is_some() || draft.text.trim().is_empty() {
            return;
        }
        if !self
            .attempt
            .as_ref()
            .is_some_and(|(text, mode, _)| text == &draft.text && mode == &steer)
        {
            let Some(id) = new_id() else {
                self.error = Some("Couldn’t generate a message ID.".into());
                return;
            };
            self.attempt = Some((draft.text.clone(), steer, id));
        }
        let id = &self.attempt.as_ref().unwrap().2;
        let request = json!({
            "op":"submit", "steer":steer, "turn":self.turn,
            "job":{"item":{"id":id,"text":draft.text,"files":[],"refs":[],
                    "settings":{"model": nonempty(&draft.model),"effort":nonempty(&draft.effort),
                                "permission":self.permission}},
                "desktop":draft.desktop,
                "orbDesktop":self.permission == "full" && draft.desktop.is_some(),
                "input":[{"type":"text","text":draft.text,"text_elements":[]}]}
        });
        if let Some(seq) = self.send(request) {
            self.pending = Some((seq, draft.text.clone()));
        }
    }

    fn disconnect(&mut self) {
        self.stream = None;
        self.models_stream = None;
        self.tool = None;
        self.pending = None;
        self.running = false;
        self.turn = None;
        self.joined = false;
        self.replay_started = false;
        self.inventory_requested = false;
        self.image_request = None;
    }

    fn preview(&mut self, id: String, name: String) {
        if self.image_request.is_none()
            && self.image_work.is_none()
            && let Some(seq) = self.send(json!({"op":"media", "id":id}))
        {
            self.image_request = Some((seq, name));
        }
    }

    fn poll(&mut self, draft: &mut Draft, online: bool) {
        if !online {
            self.disconnect();
            return;
        }
        if self.stream.is_none() && Instant::now() >= self.retry_at {
            self.stream = self.open("chat");
            self.retry_at = Instant::now() + Duration::from_secs(3);
        }
        for _ in 0..24 {
            match self.stream.as_mut().map(Stream::read) {
                Some(Ok(Some(event))) => self.event(draft, event),
                Some(Err(())) => {
                    self.disconnect();
                    self.retry_at = Instant::now() + Duration::from_secs(3);
                    break;
                }
                _ => break,
            }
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
                self.running = event["running"].as_bool().unwrap_or(false);
                self.turn = event["turn"].as_str().map(str::to_owned);
                self.queue = serde_json::from_value(event["queue"].clone()).unwrap_or_default();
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
                if self
                    .image_request
                    .as_ref()
                    .is_some_and(|(id, _)| Some(*id) == seq)
                {
                    let (_, title) = self.image_request.take().unwrap();
                    if let Value::String(encoded) = event["result"].clone() {
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.image_work = Some(rx);
                        std::thread::spawn(move || {
                            let _ = tx.send(decode_image(&encoded).map(|image| (title, image)));
                        });
                    }
                }
                if seq == Some(1) && error.is_none() {
                    self.joined = true;
                    self.error = None;
                    if self.models.is_empty() {
                        self.refresh_models();
                    }
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(sent, _)| Some(*sent) == seq)
                {
                    let (_, text) = self.pending.take().unwrap();
                    if error.is_none() && draft.text == text {
                        draft.text.clear();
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
            && self.permission == "full"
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
    folder: Option<(String, String, Option<Stream>)>,
    save_error: bool,
}

impl Projects {
    pub fn new(root: Option<PathBuf>) -> Self {
        let path = root.map(|root| root.join("projects.json"));
        let saved: Saved = path
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let chat = saved.active.clone().map(Chat::new);
        Self {
            path,
            saved,
            chat,
            catalog: BTreeMap::new(),
            folder: None,
            save_error: false,
        }
    }

    pub fn take_copy(&mut self) -> Option<String> {
        self.chat.as_mut()?.clipboard.take()
    }

    fn save(&mut self) {
        self.save_error = self
            .path
            .as_ref()
            .is_some_and(|path| save_json(path, &self.saved).is_err());
    }

    fn select(&mut self, selected: Option<Selection>) {
        self.chat = selected.clone().map(Chat::new);
        self.saved.active = selected;
        self.save();
    }

    pub fn poll(&mut self, ctx: &egui::Context, hosts: &[(String, String)]) {
        if let Some(chat) = &mut self.chat {
            let online = hosts.iter().any(|(id, _)| id == &chat.selected.host);
            let draft = self.saved.drafts.entry(chat.selected.key()).or_default();
            let before = draft.text.clone();
            chat.poll(draft, online);
            if let Some(result) = chat
                .image_work
                .as_ref()
                .and_then(|work| work.try_recv().ok())
            {
                chat.image_work = None;
                match result {
                    Ok((title, image)) => {
                        chat.image = Some((
                            title,
                            ctx.load_texture("chat preview", image, egui::TextureOptions::LINEAR),
                        ));
                    }
                    Err(error) => chat.error = Some(error),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(if chat.running { 55 } else { 300 }));
            if draft.text != before {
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
        hosts: &[(String, String)],
    ) {
        let header = Rect::from_min_size(safe.min, vec2(safe.width(), 49.0));
        ui.painter()
            .rect_filled(header, 0.0, Color32::from_rgb(22, 22, 27));
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            Stroke::new(1.0, Color32::from_gray(43)),
        );
        let menu = Rect::from_min_size(header.min + vec2(10.0, 3.0), vec2(43.0, 43.0));
        if sidebar_trigger(ui, menu, drawer) {
            *sidebar = true;
        }
        let back = menu.translate(vec2(46.0, 0.0));
        if self.chat.is_some()
            && navigation_button(ui, back, NavigationIcon::Back, "Projects", false)
        {
            self.select(None);
        }
        if let Some(chat) = &mut self.chat {
            let online = hosts.iter().any(|(id, _)| id == &chat.selected.host);
            let draft = self.saved.drafts.entry(chat.selected.key()).or_default();
            let before = draft.clone();
            let width = (safe.width() * 0.32).clamp(82.0, 142.0);
            let title = Rect::from_min_max(
                pos2(back.right() + 5.0, header.top()),
                pos2(header.right() - width - 14.0, header.bottom()),
            );
            ui.put(
                title,
                egui::Label::new(RichText::new(&chat.selected.project.name).strong()).truncate(),
            );
            let selector = Rect::from_min_size(
                pos2(header.right() - width - 8.0, header.top() + 11.0),
                vec2(width, 32.0),
            );
            ui.scope_builder(UiBuilder::new().max_rect(selector), |ui| {
                desktop_selector(ui, chat, draft, online, desktops)
            });
            let body = Rect::from_min_max(pos2(safe.left(), header.bottom()), safe.max);
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body)
                    .layout(Layout::top_down(Align::Min)),
                |ui| chat_view(ui, chat, draft, online, self.save_error),
            );
            if *draft != before {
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
            let body = Rect::from_min_max(
                pos2(safe.left() + 16.0, header.bottom() + 12.0),
                safe.max - vec2(16.0, 8.0),
            );
            ui.scope_builder(UiBuilder::new().max_rect(body), |ui| self.list(ui, hosts));
        }
    }

    fn list(&mut self, ui: &mut Ui, hosts: &[(String, String)]) {
        ui.ctx().request_repaint_after(Duration::from_millis(300));
        self.catalog
            .retain(|id, _| hosts.iter().any(|(host, _)| host == id));
        if hosts.is_empty() {
            ui.weak("Connect to a host over SSH in Server to see its projects.");
            return;
        }
        let mut selected = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (host, label) in hosts {
                    let entry = self.catalog.entry(host.clone()).or_insert_with(|| Catalog {
                        stream: Stream::open(host, json!({"mode":"catalog"})),
                        ..Catalog::default()
                    });
                    ui.push_id(host, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(label);
                            if ui.small_button("Refresh").clicked() {
                                entry.stream = Stream::open(host, json!({"mode":"catalog"}));
                                entry.error = None;
                            }
                            if entry.installed && ui.small_button("+ Folder").clicked() {
                                self.folder = Some((host.clone(), String::new(), None));
                            }
                        });
                        if let Some(stream) = &mut entry.stream {
                            match stream.read() {
                                Ok(Some(event)) => {
                                    entry.error = event["error"].as_str().map(str::to_owned);
                                    if let Some(installed) = event["installed"].as_bool() {
                                        entry.installed = installed;
                                        entry.repair = event["repair"].as_bool().unwrap_or(false);
                                    }
                                    if let Ok(items) =
                                        serde_json::from_value(event["projects"].clone())
                                    {
                                        entry.items = items;
                                    }
                                    entry.stream = None;
                                }
                                Ok(None) => {
                                    ui.spinner();
                                }
                                Err(()) => {
                                    entry.error = Some("Couldn’t load projects over SSH.".into());
                                    entry.stream = None;
                                }
                            }
                        }
                        if !entry.installed {
                            let label = if entry.repair {
                                "Repair Orb Codex"
                            } else {
                                "Install Orb Codex"
                            };
                            if entry.stream.is_none() && ui.button(label).clicked() {
                                entry.stream = Stream::open(host, json!({"mode":"install"}));
                                entry.error = None;
                            }
                        }
                        for project in &entry.items {
                            if ui
                                .add_sized([ui.available_width(), 42.0], Button::new(&project.name))
                                .on_hover_text(&project.root)
                                .clicked()
                            {
                                selected = Some(Selection {
                                    host: host.clone(),
                                    label: label.clone(),
                                    project: project.clone(),
                                });
                            }
                        }
                        if let Some((folder_host, path, stream)) = &mut self.folder
                            && folder_host == host
                        {
                            ui.add(
                                egui::TextEdit::singleline(path)
                                    .hint_text("/path/to/project")
                                    .desired_width(f32::INFINITY),
                            );
                            if ui
                                .add_enabled(
                                    path.starts_with('/') && stream.is_none(),
                                    Button::new("Open chat"),
                                )
                                .clicked()
                            {
                                *stream = Stream::open(
                                    host,
                                    json!({"mode":"register","root":path.trim()}),
                                );
                            }
                            if let Some(response) = stream {
                                match response.read() {
                                    Ok(Some(event)) => {
                                        if let Ok(project) =
                                            serde_json::from_value(event["project"].clone())
                                        {
                                            selected = Some(Selection {
                                                host: host.clone(),
                                                label: label.clone(),
                                                project,
                                            });
                                        }
                                        entry.error = event["error"].as_str().map(str::to_owned);
                                        *stream = None;
                                    }
                                    Ok(None) => {
                                        ui.spinner();
                                    }
                                    Err(()) => {
                                        entry.error =
                                            Some("Couldn’t open this folder over SSH.".into());
                                        *stream = None;
                                    }
                                }
                            }
                        }
                        if let Some(error) = &entry.error {
                            ui.colored_label(SIDEBAR_ACCENT, error);
                        } else if entry.installed
                            && entry.items.is_empty()
                            && entry.stream.is_none()
                        {
                            ui.weak("No projects yet.");
                        }
                        ui.add_space(8.0);
                        ui.separator();
                    });
                }
            });
        if let Some(selected) = selected {
            self.folder = None;
            self.catalog.remove(&selected.host);
            self.select(Some(selected));
        }
    }
}

fn desktop_selector(
    ui: &mut Ui,
    chat: &mut Chat,
    draft: &mut Draft,
    online: bool,
    desktops: &mut desktops::Desktops,
) {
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
    egui::ComboBox::from_id_salt("project-desktop")
        .width(ui.available_width())
        .truncate()
        .selected_text(selected.map_or("Desktop", |item| item.name.as_str()))
        .show_ui(ui, |ui| {
            ui.add_enabled_ui(chat.tool.is_none(), |ui| {
                ui.selectable_value(&mut target, None, "No desktop");
                for item in &inventory.items {
                    ui.selectable_value(&mut target, Some(item.id.clone()), &item.name);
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
        });
    if target != draft.desktop {
        draft.desktop = target;
        chat.permission = "read";
        chat.confirm_full = false;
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
}

fn chat_view(ui: &mut Ui, chat: &mut Chat, draft: &mut Draft, online: bool, save_error: bool) {
    let bounds = ui.max_rect();
    let status = if !online {
        "Offline"
    } else if !chat.joined {
        "Connecting…"
    } else if chat.running {
        "Working"
    } else {
        "Ready"
    };
    let bar = Rect::from_min_size(
        bounds.min + vec2(12.0, 0.0),
        vec2(bounds.width() - 24.0, 28.0),
    );
    let status_font = egui::FontId::proportional(12.0);
    let status_width = ui
        .painter()
        .layout_no_wrap(
            status.into(),
            status_font.clone(),
            ui.visuals().weak_text_color(),
        )
        .size()
        .x;
    ui.painter().text(
        bar.right_center(),
        egui::Align2::RIGHT_CENTER,
        status,
        status_font,
        ui.visuals().weak_text_color(),
    );
    let identity = Rect::from_min_max(
        bar.min,
        pos2(bar.right() - status_width - 8.0, bar.bottom()),
    );
    ui.scope_builder(UiBuilder::new().max_rect(identity), |ui| {
        ui.horizontal_centered(|ui| {
            ui.strong("Codex");
            ui.add(egui::Label::new(RichText::new(&chat.selected.label).weak()).truncate());
        });
    });
    let editor_height = if bounds.height() < 250.0 { 29.0 } else { 43.0 };
    let toolbar_height = 29.0;
    let bottom = bounds.bottom() - 6.0;
    let composer_height =
        editor_height + 2.0 * toolbar_height + 16.0 + 3.0 * ui.spacing().item_spacing.y;
    let composer_top = (bottom - composer_height).max(bar.bottom());
    let history = Rect::from_min_max(
        pos2(bar.left(), bar.bottom()),
        pos2(bar.right(), composer_top - 4.0),
    );
    let mut preview = None;
    if history.height() > 8.0 {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(history)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(history));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.set_width(history.width());
                egui::ScrollArea::vertical()
                    .id_salt(chat.selected.key())
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if chat.messages.is_empty() && chat.joined {
                            ui.weak("Ask Codex about this project.");
                        }
                        for row in &chat.messages {
                            ui.push_id(&row.id, |ui| {
                                message_row(ui, row, &mut chat.markdown, &mut chat.clipboard);
                                for file in row.files.iter().flatten() {
                                    if file.worker
                                        && file
                                            .mime
                                            .as_deref()
                                            .is_some_and(|mime| mime.starts_with("image/"))
                                    {
                                        if ui
                                            .add_enabled(chat.joined, Button::new(&file.name))
                                            .clicked()
                                        {
                                            preview = Some((file.id.clone(), file.name.clone()));
                                        }
                                    } else {
                                        ui.weak(&file.name);
                                    }
                                }
                            });
                        }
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
                                            ui.add(egui::Label::new(&item.text).truncate());
                                        });
                                    }
                                });
                            if let Some(id) = remove {
                                chat.send(json!({"op":"dequeue","id":id}));
                            }
                        }
                        if chat.running {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.weak("Working…");
                            });
                        }
                    });
            },
        );
    }
    if let Some((id, name)) = preview {
        chat.preview(id, name);
    }
    if let Some((title, texture)) = &chat.image {
        let mut open = true;
        egui::Window::new(title)
            .id(egui::Id::unique("project-chat-preview"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                let max = vec2(bounds.width() - 34.0, bounds.height() * 0.70);
                ui.add(
                    egui::Image::new((texture.id(), texture.resolution_vec2()))
                        .max_size(max)
                        .shrink_to_fit(),
                );
            });
        if !open {
            chat.image = None;
        }
    }
    let composer = Rect::from_min_max(pos2(bar.left(), composer_top), pos2(bar.right(), bottom));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(composer)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            Frame::new()
                .fill(Color32::from_rgb(27, 27, 31))
                .corner_radius(12)
                .stroke(Stroke::new(1.0, Color32::from_gray(48)))
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("composer-draft")
                        .max_height(editor_height)
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut draft.text)
                                    .hint_text("Ask Codex…")
                                    .frame(Frame::NONE)
                                    .desired_width(ui.available_width())
                                    .desired_rows(1),
                            );
                        });
                    ui.horizontal(|ui| {
                        ui.set_min_height(toolbar_height);
                        composer_models(ui, chat, draft, toolbar_height);
                    });
                    ui.horizontal(|ui| {
                        ui.set_min_height(toolbar_height);
                        let permissions = ui.add_sized(
                            [0.0, toolbar_height],
                            Button::new(permission_label(chat.permission)),
                        );
                        egui::Popup::menu(&permissions)
                            .align(egui::RectAlign::TOP_START)
                            .align_alternatives(&[])
                            .show(|ui| composer_permissions(ui, chat));

                        let ready =
                            chat.joined && !draft.text.trim().is_empty() && chat.pending.is_none();
                        if chat.running {
                            if ui
                                .add_enabled(ready && chat.turn.is_some(), Button::new("Steer"))
                                .clicked()
                            {
                                chat.submit(draft, true);
                            }
                            if ui.small_button("Stop").clicked() {
                                chat.send(json!({"op":"stop"}));
                            }
                        } else if !chat.queue.is_empty() && ui.small_button("Resume").clicked() {
                            chat.send(json!({"op":"resume"}));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    ready,
                                    Button::new(
                                        RichText::new(if chat.running { "Queue" } else { "Send" })
                                            .color(SIDEBAR_ACCENT),
                                    ),
                                )
                                .clicked()
                            {
                                chat.submit(draft, false);
                            }
                        });
                    });
                });
        },
    );
}

fn composer_models(ui: &mut Ui, chat: &mut Chat, draft: &mut Draft, height: f32) {
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let model_width = (width - gap) * 0.58;
    let effort_width = width - model_width - gap;
    let model_label = nonempty(&draft.model).unwrap_or("Default model");
    let button = selector_button(ui, model_label, model_width, height).on_hover_text("Model");
    egui::Popup::menu(&button)
        .align(egui::RectAlign::TOP_START)
        .align_alternatives(&[])
        .width(width)
        .show(|ui| {
            ui.set_width(width - 16.0);
            egui::ScrollArea::vertical()
                .max_height(185.0)
                .show(ui, |ui| {
                    if ui
                        .selectable_label(draft.model.is_empty(), "Default model")
                        .clicked()
                    {
                        draft.model.clear();
                        draft.effort.clear();
                        ui.close();
                    }
                    for model in &chat.models {
                        if ui
                            .selectable_label(draft.model == model.id, &model.id)
                            .clicked()
                        {
                            draft.model.clone_from(&model.id);
                            draft.effort = model.effort.clone().unwrap_or_default();
                            ui.close();
                        }
                    }
                    if chat.models_stream.is_some() {
                        ui.spinner();
                    } else if chat.models.is_empty() || chat.models_error.is_some() {
                        ui.label(chat.models_error.as_deref().unwrap_or(if chat.joined {
                            "No models returned by the host."
                        } else {
                            "Connect to Codex to load models."
                        }));
                        if ui.add_enabled(chat.joined, Button::new("Retry")).clicked() {
                            chat.refresh_models();
                        }
                    }
                });
        });
    let model = chat.model(&draft.model);
    let effort =
        nonempty(&draft.effort).or_else(|| model.and_then(|model| model.effort.as_deref()));
    let label = effort.map_or_else(|| "Reasoning".to_owned(), reasoning_label);
    let button =
        selector_button(ui, &label, effort_width, height).on_hover_text("Reasoning effort");
    egui::Popup::menu(&button)
        .align(egui::RectAlign::TOP_END)
        .align_alternatives(&[])
        .width(effort_width.max(130.0))
        .show(|ui| {
            if let Some(model) = model.filter(|model| !model.efforts.is_empty()) {
                for effort in &model.efforts {
                    if ui
                        .selectable_label(
                            draft.effort == *effort
                                || (draft.effort.is_empty()
                                    && model.effort.as_ref() == Some(effort)),
                            reasoning_label(effort),
                        )
                        .clicked()
                    {
                        draft.model.clone_from(&model.id);
                        draft.effort.clone_from(effort);
                        ui.close();
                    }
                }
            } else {
                ui.weak(if model.is_some() {
                    "This model has no reasoning options."
                } else {
                    "Choose a model to see its reasoning options."
                });
            }
        });
}

fn selector_button(ui: &mut Ui, label: &str, width: f32, height: f32) -> egui::Response {
    let response = ui.add_sized(
        [width, height],
        Button::new(label).right_text("    ").truncate(),
    );
    let center = response.rect.right_center() - vec2(10.0, 0.0);
    ui.painter().add(egui::Shape::line(
        vec![
            center + vec2(-3.0, -1.5),
            center + vec2(0.0, 1.5),
            center + vec2(3.0, -1.5),
        ],
        Stroke::new(1.3, ui.style().interact(&response).text_color()),
    ));
    response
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

fn permission_label(permission: &str) -> &'static str {
    match permission {
        "full" => "Full access",
        "workspace" => "Workspace",
        _ => "Read only",
    }
}

fn composer_permissions(ui: &mut Ui, chat: &mut Chat) {
    if ui
        .selectable_label(chat.permission == "read", "Read only")
        .clicked()
    {
        chat.permission = "read";
        chat.confirm_full = false;
    }
    if ui
        .selectable_label(chat.permission == "workspace", "Workspace")
        .clicked()
    {
        chat.permission = "workspace";
        chat.confirm_full = false;
    }
    if ui
        .selectable_label(chat.permission == "full", "Full access")
        .clicked()
        && chat.permission != "full"
    {
        chat.confirm_full = true;
    }
    if chat.confirm_full {
        ui.weak("Allow Codex to run unrestricted commands on this host and operate the selected desktop.");
        if ui.button("Enable Full access").clicked() {
            chat.permission = "full";
            chat.confirm_full = false;
        }
    }
}

fn message_row(
    ui: &mut Ui,
    row: &Message,
    markdown: &mut egui_commonmark::CommonMarkCache,
    clipboard: &mut Option<String>,
) {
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
                    ui.vertical(|ui| responsive_markdown(ui, markdown, &row.text))
                        .response
                        .context_menu(|ui| copy_row(ui, row, clipboard));
                    return;
                }
                ui.add(
                    egui::Label::new(RichText::new(&row.text).color(color))
                        .wrap()
                        .selectable(true),
                )
                .context_menu(|ui| copy_row(ui, row, clipboard));
            });
    });
    ui.add_space(4.0);
}

// Render each table row as a compact group of labeled values on narrow screens.
fn responsive_markdown(ui: &mut Ui, markdown: &mut egui_commonmark::CommonMarkCache, source: &str) {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

    let mut events = Parser::new_ext(source, Options::ENABLE_TABLES).into_offset_iter();
    let mut from = 0;
    while let Some((event, span)) = events.next() {
        if !matches!(event, Event::Start(Tag::Table(_))) {
            continue;
        }
        render_markdown(ui, markdown, &source[from..span.start]);
        let mut headings = Vec::new();
        let mut cells = Vec::new();
        for (event, range) in events.by_ref() {
            match event {
                Event::Start(Tag::TableCell) => cells.push(source[range].trim()),
                Event::End(TagEnd::TableHead) => headings = std::mem::take(&mut cells),
                Event::End(TagEnd::TableRow) => {
                    ui.separator();
                    for (column, value) in cells.drain(..).enumerate() {
                        if value.is_empty() {
                            continue;
                        }
                        if let Some(heading) =
                            headings.get(column).filter(|heading| !heading.is_empty())
                        {
                            ui.add(egui::Label::new(RichText::new(*heading).weak().small()).wrap());
                        }
                        render_markdown(ui, markdown, value);
                    }
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        from = span.end;
    }
    render_markdown(ui, markdown, &source[from..]);
}

fn render_markdown(ui: &mut Ui, markdown: &mut egui_commonmark::CommonMarkCache, source: &str) {
    if !source.trim().is_empty() {
        // Each block gets its own width so a long token cannot widen later paragraphs.
        let available = ui.available_rect_before_wrap();
        ui.scope_builder(UiBuilder::new().max_rect(available), |ui| {
            ui.set_max_width(available.width());
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = Color32::from_gray(214);
            egui_commonmark::CommonMarkViewer::new().show(ui, markdown, source);
        });
    }
}

fn copy_row(ui: &mut Ui, row: &Message, clipboard: &mut Option<String>) {
    if ui.button("Copy message").clicked() {
        *clipboard = Some(row.text.clone());
        ui.close();
    }
}

fn decode_image(encoded: &str) -> Result<egui::ColorImage, String> {
    let error = |_| "Couldn’t decode this image preview.".to_owned();
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid image preview.".to_owned())?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| "Unknown image format.".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .map_err(error)?
        .thumbnail(1440, 1440)
        .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}
