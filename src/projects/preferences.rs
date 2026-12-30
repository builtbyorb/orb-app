use super::{Draft, Permission, Stream};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub(super) type Patch = BTreeMap<String, Value>;

pub(super) fn values(draft: &Draft) -> Patch {
    BTreeMap::from([
        ("desktop".into(), json!(draft.desktop)),
        ("model".into(), json!(draft.model)),
        ("effort".into(), json!(draft.effort)),
    ])
}

#[derive(Default)]
pub(super) struct Sync {
    request: Option<(Patch, Stream)>,
    next: Option<Instant>,
    initialized: bool,
}

impl Sync {
    pub(super) fn poll(
        &mut self,
        host: &str,
        project: &str,
        connected: bool,
        draft: &mut Draft,
        pending: &mut Patch,
    ) -> bool {
        if !connected {
            self.request = None;
            self.next = None;
            return false;
        }
        if let Some((sent, stream)) = &mut self.request {
            let result = match stream.read() {
                Ok(None) => return false,
                Ok(Some(response)) => {
                    serde_json::from_value::<Patch>(response["preferences"].clone()).ok()
                }
                Err(()) => None,
            };
            let changed = if let Some(values) = result {
                self.initialized = true;
                let mut changed = false;
                for (field, value) in sent {
                    if pending.get(field) == Some(value) {
                        pending.remove(field);
                        changed = true;
                    }
                }
                for (field, value) in values {
                    if !pending.contains_key(&field) {
                        changed |= apply(draft, &field, value);
                    }
                }
                changed
            } else {
                self.next = Some(Instant::now() + Duration::from_secs(5));
                false
            };
            self.request = None;
            return changed;
        }
        if self.next.is_none_or(|time| Instant::now() >= time) {
            let sent = pending.clone();
            let defaults = if self.initialized {
                Patch::new()
            } else {
                let mut defaults = values(draft);
                if draft.desktop.is_none() {
                    defaults.remove("desktop");
                }
                if draft.model.is_empty() && draft.effort.is_empty() {
                    defaults.remove("model");
                    defaults.remove("effort");
                }
                defaults
            };
            let request = json!({
                "mode": "chat_preferences",
                "pid": project,
                "changes": sent,
                "defaults": defaults,
            });
            self.request = Stream::open(host, request).map(|stream| (sent, stream));
            self.next = Some(Instant::now() + Duration::from_secs(5));
        }
        false
    }

    pub(super) fn wake(&mut self) {
        self.next = None;
    }
}

fn apply(draft: &mut Draft, field: &str, value: Value) -> bool {
    match field {
        "desktop" => {
            let Ok(desktop) = serde_json::from_value::<Option<String>>(value) else {
                return false;
            };
            if draft.desktop == desktop {
                return false;
            }
            draft.desktop = desktop;
            draft.permission = Permission::Read;
            true
        }
        "model" | "effort" => {
            let Value::String(value) = value else {
                return false;
            };
            let current = if field == "model" {
                &mut draft.model
            } else {
                &mut draft.effort
            };
            if *current == value {
                return false;
            }
            *current = value;
            true
        }
        _ => false,
    }
}
