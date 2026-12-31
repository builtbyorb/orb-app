use crate::{SIDEBAR_ACCENT, SIDEBAR_MUTED, SIDEBAR_TEXT, projects::Stream, save_json};
use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Layout, Rect, Sense, Stroke, StrokeKind, Ui, vec2,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 500;
const POLL_INTERVAL: Duration = Duration::from_secs(8);

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Cursor {
    cursor: Option<u64>,
    pending: Vec<String>,
}

#[derive(Deserialize)]
struct Batch {
    #[serde(flatten)]
    cursor: Cursor,
    notifications: Vec<Turn>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Turn {
    id: String,
    pub(crate) pid: String,
    pub(crate) root: String,
    pub(crate) project: String,
    failed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) host: String,
    pub(crate) label: String,
    #[serde(flatten)]
    pub(crate) turn: Turn,
    at: u64,
    read: bool,
}

impl Entry {
    fn title(&self) -> &'static str {
        if self.turn.failed {
            "Run failed"
        } else {
            "Chat task completed"
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    desktop_alerts: bool,
    alert_on_completion: bool,
    alert_on_failure: bool,
    play_sound: bool,
    cursors: HashMap<String, Cursor>,
    entries: Vec<Entry>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            desktop_alerts: true,
            alert_on_completion: true,
            alert_on_failure: true,
            play_sound: false,
            cursors: HashMap::new(),
            entries: Vec::new(),
        }
    }
}

impl Saved {
    fn should_alert(&self, failed: bool) -> bool {
        self.desktop_alerts
            && if failed {
                self.alert_on_failure
            } else {
                self.alert_on_completion
            }
    }
}

#[derive(Clone, Copy)]
enum Delivery {
    Sent,
    PopupUnavailable,
    SoundDisabled,
    SoundUnavailable,
}

#[derive(Default)]
struct Poll {
    stream: Option<Stream>,
    next: Option<Instant>,
}

pub(crate) struct Notifications {
    path: PathBuf,
    saved: Saved,
    polls: HashMap<String, Poll>,
    unread_only: bool,
    save_error: bool,
    test: Option<Receiver<Delivery>>,
    test_result: Option<Delivery>,
}

impl Notifications {
    pub(crate) fn new(path: PathBuf) -> Self {
        let saved = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            saved,
            polls: HashMap::new(),
            unread_only: false,
            save_error: false,
            test: None,
            test_result: None,
        }
    }

    fn save(&mut self) {
        self.save_error = save_json(&self.path, &self.saved).is_err();
    }

    pub(crate) fn unread(&self) -> usize {
        self.saved
            .entries
            .iter()
            .filter(|entry| !entry.read)
            .count()
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context, hosts: &[(String, String)]) {
        self.polls
            .retain(|host, _| hosts.iter().any(|(id, _)| id == host));
        let now = Instant::now();
        let mut changed = false;
        let mut incoming = Vec::new();
        for (host, label) in hosts {
            let job = self.polls.entry(host.clone()).or_default();
            if job.stream.is_none() && job.next.is_none_or(|next| now >= next) {
                let cursor = self.saved.cursors.get(host).cloned().unwrap_or_default();
                job.stream = Stream::open(
                    host,
                    json!({"mode":"notifications", "cursor":cursor.cursor, "pending":cursor.pending}),
                );
                job.next = Some(now + POLL_INTERVAL);
            }
            match job.stream.as_mut().map(Stream::read) {
                Some(Ok(Some(value))) => {
                    job.stream = None;
                    let Ok(batch) = serde_json::from_value::<Batch>(value) else {
                        continue;
                    };
                    if self.saved.cursors.get(host) != Some(&batch.cursor) {
                        self.saved.cursors.insert(host.clone(), batch.cursor);
                        changed = true;
                    }
                    for turn in batch.notifications {
                        if self
                            .saved
                            .entries
                            .iter()
                            .chain(&incoming)
                            .any(|item| item.host == *host && item.turn.id == turn.id)
                        {
                            continue;
                        }
                        incoming.push(Entry {
                            host: host.clone(),
                            label: label.clone(),
                            turn,
                            at: timestamp(),
                            read: false,
                        });
                    }
                }
                Some(Err(())) => job.stream = None,
                _ => {}
            }
        }
        if !incoming.is_empty() {
            let alerts: Vec<_> = incoming
                .iter()
                .filter(|entry| self.saved.should_alert(entry.turn.failed))
                .collect();
            if let Some(first) = alerts.first() {
                let (title, body) = if alerts.len() == 1 {
                    (first.title().to_owned(), first.turn.project.clone())
                } else {
                    (
                        format!("{} new Orb notifications", alerts.len()),
                        "Open Notifications to catch up.".into(),
                    )
                };
                let sound = self.saved.play_sound.then(|| {
                    if alerts.iter().any(|entry| entry.turn.failed) {
                        "dialog-error"
                    } else {
                        "complete"
                    }
                });
                std::thread::spawn(move || {
                    send(&title, &body, sound);
                });
            }
            incoming.reverse();
            self.saved.entries.splice(..0, incoming);
            self.saved.entries.truncate(LIMIT);
            changed = true;
        }
        if changed {
            self.save();
        }
        if !hosts.is_empty() {
            ctx.request_repaint_after(if self.polls.values().any(|job| job.stream.is_some()) {
                Duration::from_millis(250)
            } else {
                POLL_INTERVAL
            });
        }
        if let Some(test) = &self.test {
            match test.try_recv() {
                Ok(result) => {
                    self.test = None;
                    self.test_result = Some(result);
                }
                Err(TryRecvError::Disconnected) => {
                    self.test = None;
                    self.test_result = Some(Delivery::PopupUnavailable);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    pub(crate) fn settings(&mut self, ui: &mut Ui) {
        use super::settings::{SettingRow, panel, row_title};
        panel().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                row_title(ui, SettingRow::Notifications);
                ui.separator();
                if ui.checkbox(&mut self.saved.desktop_alerts, "Desktop alerts")
                    .on_hover_text("Show system notifications for selected events.")
                    .changed()
                {
                    self.save();
                }
                if ui.add_enabled(self.test.is_none(), Button::new("Send test alert")).clicked() {
                    let (tx, reply) = mpsc::channel();
                    let ctx = ui.ctx().clone();
                    self.test = Some(reply);
                    self.test_result = None;
                    let sound = self.saved.play_sound.then_some("complete");
                    std::thread::spawn(move || {
                        let _ = tx.send(send("Orb notifications", "This is a test alert.", sound));
                        ctx.request_repaint();
                    });
                }
            });
            ui.add_enabled_ui(self.saved.desktop_alerts, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Notify me when");
                    let changed = ui.checkbox(&mut self.saved.alert_on_completion, "A run completes").changed()
                        | ui.checkbox(&mut self.saved.alert_on_failure, "A run fails").changed();
                    ui.separator();
                    let changed = ui.checkbox(&mut self.saved.play_sound, "Play sound")
                        .on_hover_text("Use your Linux sound theme.")
                        .changed() | changed;
                    if changed {
                        self.save();
                    }
                });
            });
            if self.save_error {
                ui.colored_label(ui.visuals().error_fg_color, "Couldn’t save notification settings.");
            }
            match self.test_result {
                Some(Delivery::Sent) => { ui.weak("Test alert sent."); }
                Some(Delivery::PopupUnavailable) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Couldn’t send a desktop alert. Check that libnotify and a notification service are available.",
                    );
                }
                Some(Delivery::SoundDisabled) => {
                    ui.weak("Test alert sent. Linux event sounds are turned off.");
                }
                Some(Delivery::SoundUnavailable) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Test alert sent. Check your Linux sound theme and libcanberra to play its sound.",
                    );
                }
                None => {}
            }
        });
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, height: f32) -> Option<Entry> {
        ui.horizontal(|ui| {
            for (label, unread) in [("All", false), ("Unread", true)] {
                let selected = self.unread_only == unread;
                let button = ui.add_sized(
                    [72.0, 38.0],
                    Button::selectable(selected, label).corner_radius(0),
                );
                if selected {
                    ui.painter().hline(
                        button.rect.x_range(),
                        button.rect.bottom(),
                        Stroke::new(2.0, SIDEBAR_ACCENT),
                    );
                }
                if button.clicked() {
                    self.unread_only = unread;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.unread() != 0,
                        Button::new("Mark all as read").frame(false),
                    )
                    .clicked()
                {
                    for entry in &mut self.saved.entries {
                        entry.read = true;
                    }
                    self.save();
                }
            });
        });
        ui.separator();
        let now = timestamp();
        let mut selection = None;
        let mut group = None;
        egui::ScrollArea::vertical()
            .id_salt("notifications-list")
            .max_height((height - 50.0).max(0.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, entry) in self.saved.entries.iter().enumerate() {
                    if self.unread_only && entry.read {
                        continue;
                    }
                    let age = now.saturating_sub(entry.at);
                    let heading = if age < 86_400 {
                        "Last 24 hours"
                    } else {
                        "Earlier"
                    };
                    if group != Some(heading) {
                        ui.add_space(12.0);
                        ui.weak(heading);
                        group = Some(heading);
                    }
                    if row(ui, entry, age) {
                        selection = Some(index);
                    }
                }
                if group.is_none() {
                    ui.add_space(16.0);
                    ui.weak(if self.unread_only {
                        "You’re all caught up."
                    } else {
                        "No notifications yet."
                    });
                }
            });
        selection.map(|index| {
            self.saved.entries[index].read = true;
            let entry = self.saved.entries[index].clone();
            self.save();
            entry
        })
    }
}

fn row(ui: &mut Ui, entry: &Entry, age: u64) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("{} · {}", entry.title(), entry.turn.project),
        )
    });
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 0.0, Color32::from_rgb(35, 34, 40));
    }
    painter.hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, super::settings::BORDER),
    );
    let left = rect.left_center();
    if !entry.read {
        painter.circle_filled(left + vec2(7.0, 0.0), 3.0, SIDEBAR_ACCENT);
    }
    let icon = left + vec2(27.0, 0.0);
    let ink = Stroke::new(
        1.4,
        if entry.turn.failed {
            SIDEBAR_ACCENT
        } else {
            SIDEBAR_MUTED
        },
    );
    painter.rect_stroke(
        Rect::from_center_size(icon, vec2(16.0, 16.0)),
        2.0,
        ink,
        StrokeKind::Inside,
    );
    if entry.turn.failed {
        painter.line_segment([icon - vec2(0.0, 4.0), icon + vec2(0.0, 1.0)], ink);
        painter.circle_filled(icon + vec2(0.0, 4.0), 0.9, ink.color);
    } else {
        painter.add(egui::Shape::line(
            vec![
                icon + vec2(-4.0, 0.0),
                icon + vec2(-1.0, 3.0),
                icon + vec2(4.0, -3.0),
            ],
            ink,
        ));
    }
    let end = rect.right_center() - vec2(16.0, 0.0);
    let text = painter.with_clip_rect(rect.with_max_x((rect.right() - 110.0).max(rect.left())));
    text.text(
        left + vec2(46.0, -9.0),
        Align2::LEFT_CENTER,
        entry.title(),
        FontId::proportional(15.0),
        SIDEBAR_TEXT,
    );
    text.text(
        left + vec2(46.0, 10.0),
        Align2::LEFT_CENTER,
        &entry.turn.project,
        FontId::proportional(13.0),
        SIDEBAR_MUTED,
    );
    painter.text(
        end - vec2(16.0, 0.0),
        Align2::RIGHT_CENTER,
        relative_age(age),
        FontId::proportional(13.0),
        SIDEBAR_MUTED,
    );
    painter.add(egui::Shape::line(
        vec![
            end + vec2(-2.0, -4.0),
            end + vec2(2.0, 0.0),
            end + vec2(-2.0, 4.0),
        ],
        Stroke::new(1.4, SIDEBAR_MUTED),
    ));
    response.clicked()
}

pub(crate) fn paint_bell(ui: &Ui, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    ui.painter().add(egui::Shape::closed_line(
        [
            (-8.0, 5.0),
            (-5.0, 1.0),
            (-5.0, -3.0),
            (-3.0, -6.5),
            (0.0, -8.0),
            (3.0, -6.5),
            (5.0, -3.0),
            (5.0, 1.0),
            (8.0, 5.0),
        ]
        .into_iter()
        .map(|(x, y)| center + vec2(x, y))
        .collect(),
        stroke,
    ));
    ui.painter()
        .line_segment([center + vec2(-2.0, 8.0), center + vec2(2.0, 8.0)], stroke);
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn relative_age(seconds: u64) -> String {
    match seconds {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} hr ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86400),
    }
}

fn send(title: &str, body: &str, sound: Option<&str>) -> Delivery {
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let sent = Command::new("notify-send")
        .args([
            "--app-name=Orb",
            "--icon=orb",
            "--hint=boolean:suppress-sound:true",
            "--",
            title,
            &body,
        ])
        .output()
        .is_ok_and(|output| output.status.success());
    if !sent {
        return Delivery::PopupUnavailable;
    }
    if let Some(event) = sound {
        let result = Command::new("canberra-gtk-play")
            .args(["--id", event, "--description", "Orb notification"])
            .env("LC_ALL", "C")
            .output();
        match result {
            Ok(output) if output.status.success() => {}
            Ok(output) if String::from_utf8_lossy(&output.stderr).contains("Sound disabled") => {
                return Delivery::SoundDisabled;
            }
            _ => return Delivery::SoundUnavailable,
        }
    }
    Delivery::Sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_settings_default_to_both_triggers_with_silent_alerts() {
        let saved: Saved = serde_json::from_str(r#"{"desktop_alerts":true}"#).unwrap();
        assert!(saved.should_alert(false));
        assert!(saved.should_alert(true));
        assert!(!saved.play_sound);
    }

    #[test]
    fn trigger_preferences_filter_completions_and_failures_independently() {
        let mut saved = Saved {
            alert_on_completion: false,
            ..Saved::default()
        };
        assert!(!saved.should_alert(false));
        assert!(saved.should_alert(true));
        saved.alert_on_completion = true;
        saved.alert_on_failure = false;
        assert!(saved.should_alert(false));
        assert!(!saved.should_alert(true));
        saved.desktop_alerts = false;
        assert!(!saved.should_alert(false));
        assert!(!saved.should_alert(true));
    }
}
