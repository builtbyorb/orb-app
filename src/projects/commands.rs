use super::{Draft, SIDEBAR_ACCENT, Stream, square_popup_frame};
use eframe::egui::{self, Button, Color32, Rect, RichText, Stroke, Ui, UiBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Goal(&'static str),
    Runner(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    At,
    Skill,
    Slash,
    Goal,
}

#[derive(Clone, PartialEq, Eq)]
struct Trigger {
    kind: Kind,
    range: Range<usize>,
    query: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Reference {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    path: String,
}

impl Reference {
    fn marked(&self, text: &str, marker: char) -> bool {
        text.match_indices(&format!("{marker}{}", self.name))
            .any(|(start, token)| {
                text[..start]
                    .chars()
                    .next_back()
                    .is_none_or(char::is_whitespace)
                    && text[start + token.len()..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace)
            })
    }

    pub fn retained(&self, text: &str) -> bool {
        self.marked(text, '@') || self.marked(text, '$')
    }
}

pub(super) fn message_input(draft: &Draft) -> Vec<Value> {
    let mut body = draft.text.clone();
    let mut refs: Vec<_> = draft
        .references
        .iter()
        .filter(|entry| entry.retained(&body))
        .collect();
    // "@Google" must not transform the beginning of "@Google Drive".
    refs.sort_by_key(|entry| std::cmp::Reverse(entry.name.len()));
    for entry in &refs {
        let marker = format!("@{}", entry.name);
        let slug = format!("${}", entry.name.to_lowercase().replace(' ', "-"));
        let ranges: Vec<_> = body
            .match_indices(&marker)
            .filter_map(|(start, token)| {
                let end = start + token.len();
                (body[..start]
                    .chars()
                    .next_back()
                    .is_none_or(char::is_whitespace)
                    && body[end..].chars().next().is_none_or(char::is_whitespace))
                .then_some(start..end)
            })
            .collect();
        for range in ranges.into_iter().rev() {
            body.replace_range(range, &slug);
        }
    }
    let mut input = vec![json!({"type":"text","text":body,"text_elements":[]})];
    input.extend(refs.into_iter().map(|entry| json!(entry)));
    input
}

fn byte_index(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        if units == utf16 {
            return Some(index);
        }
        units += character.len_utf16();
    }
    (units == utf16).then_some(text.len())
}

pub(super) fn goal_draft(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    let objective = trimmed.strip_prefix("/goal")?;
    (objective.is_empty() || objective.starts_with(char::is_whitespace)).then_some(objective.trim())
}

fn detect(text: &str, cursor: usize) -> Option<Trigger> {
    let tail = byte_index(text, cursor)?;
    if let Some(query) = goal_draft(text) {
        return Some(Trigger {
            kind: Kind::Goal,
            range: 0..text.len(),
            query: query.to_owned(),
        });
    }
    let prefix = &text[..tail];
    let start = prefix
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + prefix[i..].chars().next().unwrap().len_utf8());
    let first = prefix[start..].chars().next()?;
    let query = &prefix[start + first.len_utf8()..];
    let kind = match first {
        '@' => Kind::At,
        '$' => Kind::Skill,
        '/' if text[..start].trim().is_empty() => Kind::Slash,
        _ => return None,
    };
    if query.contains(['/', '@', '$', '\\']) {
        return None;
    }
    let end = text[tail..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| tail + i);
    (kind != Kind::Slash || !text[tail..end].contains('/')).then(|| Trigger {
        kind,
        range: start..end,
        query: query.to_owned(),
    })
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    entries: Vec<Reference>,
    apps_error: Option<String>,
    skills_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Goal {
    objective: String,
    status: String,
    time_used_seconds: Option<u64>,
}

pub(super) struct GoalSummary<'a> {
    pub objective: &'a str,
    pub state: &'static str,
    pub elapsed: Option<u64>,
    pub action: Option<&'static str>,
    pub can_update: bool,
    pub confirmed: bool,
}

#[derive(Default)]
pub(super) struct Commands {
    trigger: Option<Trigger>,
    dismissed: Option<Trigger>,
    pub requested_cursor: Option<usize>,
    pub draft_changed: bool,
    catalog: Option<Catalog>,
    catalog_request: Option<Stream>,
    catalog_error: Option<String>,
    goal: Option<Goal>,
    goal_known: bool,
    goal_request: Option<(String, String, Stream)>,
    goal_error: Option<String>,
    goal_refresh: Option<Instant>,
    confirm_clear: bool,
    pub goal_modal: bool,
    selected: usize,
    accept: bool,
}

impl Commands {
    pub fn edited(&mut self, text: &str, cursor: Option<usize>) {
        if self.goal_modal {
            return;
        }
        let candidate = cursor.and_then(|cursor| detect(text, cursor));
        if candidate != self.dismissed {
            self.dismissed = None;
        }
        let trigger = candidate.filter(|candidate| Some(candidate) != self.dismissed.as_ref());
        if trigger != self.trigger {
            let changed_kind = trigger.as_ref().map(|state| state.kind)
                != self.trigger.as_ref().map(|state| state.kind);
            self.trigger = trigger;
            self.selected = 0;
            self.accept = false;
            if changed_kind {
                self.confirm_clear = false;
                if self.mode() == 2 {
                    self.goal_refresh = None;
                }
            }
        }
    }

    pub fn goal_summary(&self) -> Option<GoalSummary<'_>> {
        let goal = self.goal.as_ref()?;
        let (state, action) = match goal.status.as_str() {
            "active" => ("Active", Some("pause")),
            "paused" => ("Paused", Some("resume")),
            "blocked" => ("Blocked", Some("resume")),
            "complete" => ("Complete", None),
            "usageLimited" | "budgetLimited" => ("Limit reached", None),
            _ => ("Pending", None),
        };
        Some(GoalSummary {
            objective: &goal.objective,
            state,
            elapsed: goal.time_used_seconds,
            action,
            can_update: self.goal_known
                && self
                    .goal_request
                    .as_ref()
                    .is_none_or(|(action, _, _)| action == "get"),
            confirmed: self.goal_known,
        })
    }

    pub fn open_goal_panel(&mut self, text: &str) {
        self.goal_modal = true;
        self.trigger = Some(Trigger {
            kind: Kind::Goal,
            range: 0..0,
            query: goal_draft(text).unwrap_or_default().to_owned(),
        });
        self.dismissed = None;
        self.accept = false;
        self.confirm_clear = false;
        self.goal_error = None;
        self.goal_refresh = None;
    }

    pub fn mode(&self) -> i32 {
        match self.trigger.as_ref().map(|value| value.kind) {
            None => 0,
            Some(Kind::Goal) => 2,
            _ => 1,
        }
    }

    pub fn native_action(&mut self, action: &str) {
        match action {
            "command-dismiss" => self.dismiss(),
            "command-up" => {
                self.selected = self.selected.checked_sub(1).unwrap_or(usize::MAX);
            }
            "command-down" => {
                self.selected = self.selected.wrapping_add(1);
            }
            "command-accept" => self.accept = true,
            _ => {}
        }
    }

    pub fn dismiss(&mut self) {
        self.goal_modal = false;
        self.dismissed = self.trigger.take();
        self.accept = false;
        self.confirm_clear = false;
    }

    fn insert(&mut self, draft: &mut Draft, trigger: Trigger, entry: Option<Reference>) {
        let text = match &entry {
            Some(entry) => format!(
                "{}{} ",
                if trigger.kind == Kind::At { '@' } else { '$' },
                entry.name
            ),
            None => "/goal ".into(),
        };
        let slice_end = trigger.range.start + text.len();
        draft.text.replace_range(trigger.range, &text);
        self.draft_changed = true;
        let cursor = draft.text[..slice_end].encode_utf16().count();
        self.requested_cursor = Some(cursor);
        if let Some(entry) = entry
            && !draft.references.contains(&entry)
        {
            draft.references.push(entry);
        }
        self.edited(&draft.text, Some(cursor));
    }

    pub fn poll(&mut self, host: &str, root: &str, pid: &str, ready: bool, draft: &mut Draft) {
        let trigger = self.trigger.as_ref().map(|state| state.kind);
        if ready
            && matches!(trigger, Some(Kind::At | Kind::Skill))
            && self.catalog.is_none()
            && self.catalog_request.is_none()
            && self.catalog_error.is_none()
        {
            self.catalog_request = Stream::open(host, json!({"mode":"resources","root":root}));
            if self.catalog_request.is_none() {
                self.catalog_error =
                    Some("Couldn’t reach this host’s app and skill catalog.".into());
            }
        }
        if let Some(result) = response(
            &mut self.catalog_request,
            "The catalog request was interrupted.",
        ) {
            match result.and_then(|result| {
                serde_json::from_value(result)
                    .map_err(|_| "The host returned an invalid catalog.".into())
            }) {
                Ok(catalog) => self.catalog = Some(catalog),
                Err(error) => self.catalog_error = Some(error),
            }
        }
        if let Some((action, objective, stream)) = &mut self.goal_request {
            match stream.read() {
                Ok(None) => {}
                result => {
                    let action_was_refresh = action == "get";
                    let completed_draft =
                        action == "create" && goal_draft(&draft.text) == Some(objective.as_str());
                    self.goal_request = None;
                    let showing_goal = trigger == Some(Kind::Goal)
                        || self
                            .goal
                            .as_ref()
                            .is_some_and(|goal| goal.status == "active")
                        || value_is_active(&result);
                    let refresh_seconds = if showing_goal { 12 } else { 30 };
                    self.goal_refresh = Some(Instant::now() + Duration::from_secs(refresh_seconds));
                    match reply(
                        result,
                        "The goal request was interrupted. Reopen /goal to check its state.",
                    ) {
                        Ok(value) => {
                            match serde_json::from_value::<Option<Goal>>(value["goal"].clone()) {
                                Ok(goal) => {
                                    self.goal = goal;
                                    self.goal_known = true;
                                    self.goal_error = None;
                                    if completed_draft {
                                        draft.text.clear();
                                        draft.references.clear();
                                        self.draft_changed = true;
                                        self.requested_cursor = Some(0);
                                        if let Some(trigger) = &mut self.trigger
                                            && trigger.kind == Kind::Goal
                                        {
                                            trigger.query.clear();
                                            trigger.range = 0..0;
                                        }
                                    }
                                }
                                Err(_) => {
                                    self.goal_error =
                                        Some("The host returned an invalid goal.".into())
                                }
                            }
                        }
                        Err(error) => {
                            if action_was_refresh {
                                self.goal_known = false;
                            }
                            self.goal_error = Some(error);
                            if !action_was_refresh && self.mode() != 2 {
                                self.trigger = Some(Trigger {
                                    kind: Kind::Goal,
                                    range: 0..0,
                                    query: String::new(),
                                });
                            }
                        }
                    }
                }
            }
        }
        if ready
            && self.goal_request.is_none()
            && self.goal_error.as_deref().is_none_or(|error| {
                trigger != Some(Kind::Goal)
                    && !error.starts_with("This host does not support Codex goals.")
            })
            && self.goal_refresh.is_none_or(|time| Instant::now() >= time)
        {
            self.request_goal(host, root, pid, "get", "");
        }
    }

    pub fn request_goal(
        &mut self,
        host: &str,
        root: &str,
        pid: &str,
        action: &str,
        objective: &str,
    ) {
        if self
            .goal_request
            .as_ref()
            .is_some_and(|(pending, _, _)| action == "get" || pending != "get")
        {
            return;
        }
        self.confirm_clear = false;
        self.goal_error = None;
        self.goal_request = Stream::open(
            host,
            json!({"mode":"goal","root":root,"pid":pid,
            "action":action,"objective":objective}),
        )
        .map(|stream| (action.to_owned(), objective.to_owned(), stream));
        if self.goal_request.is_none() {
            self.goal_error = Some("Couldn’t reach this host’s Codex goal service.".into());
            self.goal_refresh = Some(Instant::now() + Duration::from_secs(30));
        }
    }

    pub fn reset_connection(&mut self) {
        // Keep drafts and selected references. Refresh host-dependent menu data.
        self.catalog = None;
        self.catalog_error = None;
        self.catalog_request = None;
        self.goal_known = false;
        self.goal_error = None;
        self.goal_refresh = None;
        self.goal_request = None;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        draft: &mut Draft,
        ready: bool,
    ) -> Option<Action> {
        let trigger = self.trigger.clone()?;
        if trigger.kind == Kind::Goal {
            return self.show_goal_details(ui, rect, &trigger.query, ready);
        }
        let mut choice = None;
        let mut action = None;
        let mut close = false;
        let title = match trigger.kind {
            Kind::At => "Apps and skills",
            Kind::Skill => "Skills",
            Kind::Slash => "Commands",
            Kind::Goal => unreachable!(),
        };
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(rect));
            square_popup_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.corner_radius = 0.into();
                widgets.hovered.corner_radius = 0.into();
                widgets.active.corner_radius = 0.into();
                widgets.noninteractive.corner_radius = 0.into();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = ui
                            .add(Button::new("×").frame(false))
                            .on_hover_text("Close command menu")
                            .clicked();
                    });
                });
                egui::ScrollArea::vertical()
                    .id_salt("composer-command-results")
                    .auto_shrink([false, true])
                    .max_height((rect.height() - 38.0).max(1.0))
                    .show(ui, |ui| match trigger.kind {
                        Kind::Slash => {
                            let query = trigger.query.to_lowercase();
                            let entries: Vec<_> = [
                                ("goal", "Manage this chat’s goal"),
                                ("stop", "Stop the current turn"),
                                ("resume", "Resume the message queue"),
                            ]
                            .into_iter()
                            .filter(|(name, _)| name.starts_with(&query))
                            .collect();
                            if entries.is_empty() {
                                ui.weak("No matching command");
                            } else {
                                self.selected = if self.selected == usize::MAX {
                                    entries.len() - 1
                                } else {
                                    self.selected % entries.len()
                                };
                                for (index, (name, detail)) in entries.into_iter().enumerate() {
                                    let selected = index == self.selected;
                                    let enabled = name == "goal"
                                        || (ready
                                            && draft.text[trigger.range.end..].trim().is_empty());
                                    let clicked = ui
                                        .add_enabled_ui(enabled, |ui| {
                                            row(ui, &format!("/{name}"), detail, selected)
                                        })
                                        .inner;
                                    if enabled && (clicked || self.accept && selected) {
                                        if name == "goal" {
                                            choice = Some(None);
                                        } else {
                                            action = Some(Action::Runner(name));
                                        }
                                    }
                                }
                            }
                        }
                        Kind::At | Kind::Skill => {
                            if !ready {
                                ui.weak("Connect to the host to load its catalog.");
                            } else if let Some(error) = &self.catalog_error {
                                ui.colored_label(SIDEBAR_ACCENT, error);
                                if ui.button("Retry").clicked() {
                                    self.catalog_error = None;
                                }
                            } else if let Some(catalog) = &self.catalog {
                                let q = trigger.query.to_lowercase();
                                let entries: Vec<_> = catalog
                                    .entries
                                    .iter()
                                    .filter(|entry| {
                                        (trigger.kind == Kind::At || entry.kind == "skill")
                                            && entry.name.to_lowercase().contains(&q)
                                    })
                                    .collect();
                                if entries.is_empty() {
                                    ui.weak("No matching entries");
                                }
                                if trigger.kind == Kind::At
                                    && let Some(error) = &catalog.apps_error
                                {
                                    ui.weak(format!("Apps unavailable · {error}"));
                                }
                                if let Some(error) = &catalog.skills_error {
                                    ui.weak(format!("Skills unavailable · {error}"));
                                }
                                if !entries.is_empty() {
                                    self.selected = if self.selected == usize::MAX {
                                        entries.len() - 1
                                    } else {
                                        self.selected % entries.len()
                                    };
                                    for (index, entry) in entries.into_iter().enumerate() {
                                        let selected = index == self.selected;
                                        if row(
                                            ui,
                                            &entry.name,
                                            if entry.kind == "skill" {
                                                "Skill"
                                            } else {
                                                "App"
                                            },
                                            selected,
                                        ) || (self.accept && selected)
                                        {
                                            choice = Some(Some(entry.clone()));
                                        }
                                        if selected
                                            && ui.input(|input| {
                                                input.key_pressed(egui::Key::ArrowDown)
                                                    || input.key_pressed(egui::Key::ArrowUp)
                                            })
                                        {
                                            ui.scroll_to_cursor(Some(egui::Align::Center));
                                        }
                                    }
                                }
                            } else {
                                ui.weak("Loading…");
                            }
                        }
                        Kind::Goal => unreachable!(),
                    });
            });
        });
        self.accept = false;
        if let Some(entry) = choice {
            self.insert(draft, trigger, entry);
        } else if matches!(action, Some(Action::Runner(_))) {
            draft.text.clear();
            draft.references.clear();
            self.draft_changed = true;
            self.requested_cursor = Some(0);
            self.edited("", Some(0));
        } else if close {
            self.dismiss();
        }
        action
    }

    fn show_goal_details(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        objective_draft: &str,
        ready: bool,
    ) -> Option<Action> {
        let mut action = None;
        let mut close = false;
        let mut confirming = self.confirm_clear;
        let is_modal = self.goal_modal;
        let content_width = if is_modal {
            (rect.width() - 32.0).max(1.0)
        } else {
            (rect.width() - 22.0).max(1.0)
        };
        let body_height = if is_modal {
            (rect.height() - 90.0).clamp(60.0, 235.0)
        } else {
            (rect.height() - 58.0).max(1.0)
        };
        let mut content = |ui: &mut Ui| {
            ui.set_width(content_width);
            if is_modal {
                let (grip, response) =
                    ui.allocate_exact_size(egui::vec2(content_width, 14.0), egui::Sense::drag());
                let handle = Rect::from_center_size(grip.center(), egui::vec2(34.0, 3.0));
                ui.painter().rect_filled(handle, 1, Color32::from_gray(113));
                if response.dragged()
                    && ui.input(|input| {
                        input
                            .pointer
                            .press_origin()
                            .zip(input.pointer.interact_pos())
                            .is_some_and(|(start, now)| now.y - start.y > 35.0)
                    })
                {
                    close = true;
                }
            }
            ui.horizontal(|ui| {
                let (icon, _) =
                    ui.allocate_exact_size(egui::vec2(23.0, 30.0), egui::Sense::hover());
                for radius in [8.0, 4.5, 1.2] {
                    ui.painter().circle_stroke(
                        icon.center(),
                        radius,
                        Stroke::new(1.2, SIDEBAR_ACCENT),
                    );
                }
                ui.label(
                    RichText::new("Codex goal")
                        .size(16.0)
                        .strong()
                        .color(ui.visuals().strong_text_color()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let button = ui
                        .add_sized([32.0, 30.0], Button::new("×").frame(false))
                        .on_hover_text("Close goal details");
                    close |= button.clicked();
                });
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt("goal-details-body")
                .auto_shrink([false, true])
                .max_height(body_height)
                .show(ui, |ui| {
                    let goal = self.goal_summary();
                    if let Some(summary) = &goal {
                        let muted = ui.visuals().weak_text_color();
                        let tint = match (summary.confirmed, summary.state) {
                            (true, "Active") => Color32::from_rgb(136, 201, 161),
                            (true, "Paused" | "Blocked") => SIDEBAR_ACCENT,
                            _ => muted,
                        };
                        let state = if summary.confirmed {
                            summary.state
                        } else {
                            "Last known"
                        };
                        ui.horizontal(|ui| {
                            egui::Frame::new()
                                .fill(tint.gamma_multiply(0.13))
                                .stroke(Stroke::new(1.0, tint.gamma_multiply(0.38)))
                                .inner_margin(egui::Margin::symmetric(7, 3))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(state).size(11.0).color(tint))
                                });
                            if is_modal {
                                if let Some(seconds) = summary.elapsed {
                                    ui.label(RichText::new("·").color(muted));
                                    ui.label(
                                        RichText::new(super::elapsed_goal_time(seconds))
                                            .monospace()
                                            .size(12.0)
                                            .color(Color32::from_gray(170)),
                                    );
                                }
                            } else {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if let Some(seconds) = summary.elapsed {
                                            ui.label(
                                                RichText::new(super::elapsed_goal_time(seconds))
                                                    .monospace()
                                                    .size(12.0),
                                            );
                                            ui.label(
                                                RichText::new("Elapsed").size(11.0).color(muted),
                                            );
                                        }
                                    },
                                );
                            }
                        });
                        ui.add_space(5.0);
                        if !is_modal {
                            ui.label(RichText::new("Objective").size(11.0).color(muted));
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(summary.objective)
                                    .size(14.0)
                                    .color(ui.visuals().strong_text_color()),
                            )
                            .wrap()
                            .selectable(true),
                        );
                        ui.add_space(if is_modal { 10.0 } else { 3.0 });
                        if !is_modal {
                            ui.separator();
                        }
                    }

                    if let Some(error) = &self.goal_error {
                        ui.colored_label(SIDEBAR_ACCENT, error);
                        if ui.add_enabled(ready, goal_button("Refresh")).clicked() {
                            action = Some(Action::Goal("get"));
                        }
                    } else if !ready {
                        ui.weak("Connect to the host to manage this goal.");
                    } else if !self.goal_known {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(14.0));
                            ui.weak("Loading goal…");
                        });
                    }
                    let enabled = ready
                        && self.goal_known
                        && self.goal_error.is_none()
                        && self
                            .goal_request
                            .as_ref()
                            .is_none_or(|(operation, _, _)| operation == "get");
                    if let Some(summary) = goal {
                        if confirming {
                            ui.label("Clear this goal from the chat?");
                        }
                        ui.add_enabled_ui(enabled, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if confirming {
                                    if ui
                                        .add(
                                            goal_button("Clear goal")
                                                .fill(Color32::from_rgb(75, 40, 39)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(Action::Goal("clear"));
                                    }
                                    if ui.add(goal_button("Cancel")).clicked() {
                                        confirming = false;
                                    }
                                } else if is_modal {
                                    let overflow_width = 42.0;
                                    if let Some(operation) = summary.action {
                                        let action_width = (ui.available_width()
                                            - overflow_width
                                            - ui.spacing().item_spacing.x)
                                            .max(1.0);
                                        let label = if operation == "pause" {
                                            "Pause goal"
                                        } else {
                                            "Resume goal"
                                        };
                                        if ui
                                            .add_sized(
                                                [action_width, 40.0],
                                                goal_primary_button(label),
                                            )
                                            .clicked()
                                        {
                                            action = Some(Action::Goal(operation));
                                        }
                                    }
                                    let menu = ui
                                        .add_sized([overflow_width, 40.0], goal_button("…"))
                                        .on_hover_text("Goal actions");
                                    let frame = square_popup_frame(ui);
                                    egui::Popup::menu(&menu)
                                        .frame(frame)
                                        .align(egui::RectAlign::TOP_END)
                                        .show(|ui| {
                                            if ui.add(goal_button("Clear goal…")).clicked() {
                                                confirming = true;
                                                ui.close();
                                            }
                                        });
                                } else {
                                    if let Some(operation) = summary.action {
                                        let label = if operation == "pause" {
                                            "Pause goal"
                                        } else {
                                            "Resume goal"
                                        };
                                        if ui.add(goal_primary_button(label)).clicked() {
                                            action = Some(Action::Goal(operation));
                                        }
                                    }
                                    if ui.add(goal_button("Clear…")).clicked() {
                                        confirming = true;
                                    }
                                }
                            })
                        });
                    } else if self.goal_known {
                        ui.label("Type your objective after /goal.");
                        if ui
                            .add_enabled(
                                enabled && !objective_draft.is_empty(),
                                goal_primary_button("Create goal"),
                            )
                            .clicked()
                        {
                            action = Some(Action::Goal("create"));
                        }
                    }
                });
        };
        let backdrop_close = if is_modal {
            let id = ui.scope_id().with("chat-goal-details-modal");
            let area = egui::Area::new(id)
                .kind(egui::UiKind::Modal)
                .sense(egui::Sense::hover())
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::CENTER_BOTTOM)
                .fixed_pos(rect.center_bottom());
            egui::Modal::new(id)
                .area(area)
                .backdrop_color(Color32::from_black_alpha(160))
                .frame(square_popup_frame(ui).inner_margin(egui::Margin {
                    left: 15,
                    right: 15,
                    top: 4,
                    bottom: 16,
                }))
                .show(ui.ctx(), content)
                .should_close()
        } else {
            ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(rect));
                square_popup_frame(ui)
                    .inner_margin(10)
                    .show(ui, &mut content);
            });
            false
        };
        self.confirm_clear = confirming;
        if close || backdrop_close {
            self.dismiss();
        }
        action
    }
}

fn goal_button(label: &str) -> Button<'_> {
    Button::new(label)
        .min_size(egui::vec2(0.0, 32.0))
        .corner_radius(0)
}

fn goal_primary_button(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).color(SIDEBAR_ACCENT))
        .min_size(egui::vec2(0.0, 32.0))
        .corner_radius(0)
        .fill(Color32::from_rgb(60, 44, 37))
        .stroke(Stroke::new(1.0, Color32::from_rgb(103, 73, 53)))
}

fn row(ui: &mut Ui, name: &str, detail: &str, selected: bool) -> bool {
    ui.add_sized([ui.available_width(), 32.0], {
        let label = RichText::new(format!("{name}  ·  {detail}"));
        let button = Button::new(if selected {
            label.color(SIDEBAR_ACCENT)
        } else {
            label
        })
        .truncate()
        .corner_radius(0);
        if selected {
            button
                .fill(Color32::from_rgb(54, 44, 40))
                .stroke(Stroke::new(1.0, Color32::from_rgb(104, 77, 61)))
        } else {
            button
        }
    })
    .clicked()
}

fn value_is_active(result: &Result<Option<Value>, ()>) -> bool {
    matches!(result, Ok(Some(value)) if value["goal"]["status"] == "active")
}

fn reply(result: Result<Option<Value>, ()>, fallback: &str) -> Result<Value, String> {
    let value = result.ok().flatten().ok_or_else(|| fallback.to_owned())?;
    if let Some(error) = value["error"].as_str() {
        Err(error.to_owned())
    } else {
        Ok(value)
    }
}

fn response(stream: &mut Option<Stream>, error: &str) -> Option<Result<Value, String>> {
    let result = stream.as_mut()?.read();
    if matches!(result, Ok(None)) {
        return None;
    }
    *stream = None;
    Some(reply(result, error))
}
