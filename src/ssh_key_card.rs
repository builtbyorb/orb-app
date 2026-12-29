use super::ssh_identity;
use eframe::egui::{
    Button, Color32, Direction, Frame, Label, Layout, Margin, RichText, Sense, Stroke, Ui,
    UiBuilder, vec2,
};
use jni::{jni_sig, jni_str, objects::JObject};
use std::path::PathBuf;
use winit::platform::android::activity::AndroidApp;

pub(super) struct SshKeyCard {
    path: Option<PathBuf>,
    public_key: Option<String>,
    feedback: Option<(&'static str, bool)>,
}

impl SshKeyCard {
    pub fn new(activity: &AndroidApp) -> Self {
        let path = activity
            .internal_data_path()
            .map(|root| root.join("orb-ed25519"));
        let mut card = Self {
            path,
            public_key: None,
            feedback: None,
        };
        if let Some(path) = &card.path {
            match ssh_identity::load_public_key(path) {
                Ok(key) => card.public_key = key,
                Err(_) => card.feedback = Some(("Couldn’t read the saved SSH key.", false)),
            }
        } else {
            card.feedback = Some(("Orb’s private storage is unavailable.", false));
        }
        card
    }

    pub fn show(&mut self, ui: &mut Ui, activity: &AndroidApp) {
        let accent = Color32::from_rgb(255, 193, 142);
        let muted = Color32::from_rgb(173, 169, 179);
        Frame::NONE
            .fill(Color32::from_rgb(22, 22, 27))
            .stroke(Stroke::new(1.0, Color32::from_gray(49)))
            .corner_radius(12.0)
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.label(RichText::new("SSH key").size(19.0).strong());
                ui.add_space(4.0);
                if let Some(value) = &self.public_key {
                    ui.colored_label(muted, "Paste the public key into ~/.ssh/authorized_keys for the user you’ll sign in as.");
                    ui.add_space(8.0);
                    Frame::NONE
                        .fill(Color32::from_gray(20))
                        .corner_radius(8.0)
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(Label::new(RichText::new(value).monospace().size(12.0)).wrap().selectable(true));
                        });
                } else {
                    ui.colored_label(muted, "Create an Ed25519 key for SSH access to your servers.");
                }

                ui.add_space(8.0);
                let label = if self.public_key.is_some() { "Copy public key" } else { "Generate SSH key" };
                let (button, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                let layout = UiBuilder::new()
                    .max_rect(button)
                    .layout(Layout::centered_and_justified(Direction::TopDown));
                let clicked = ui.scope_builder(layout, |ui| {
                    ui.add_enabled(
                        self.path.is_some(),
                        Button::new(RichText::new(label).color(accent).strong())
                            .corner_radius(9.0),
                    )
                }).inner.clicked();
                if clicked {
                    if let Some(key) = &self.public_key {
                        self.feedback = Some(if matches!(copy_public_key(activity, key), Ok(true)) {
                            ("Public key copied.", true)
                        } else {
                            ("Couldn’t copy the public key.", false)
                        });
                    } else if let Some(path) = &self.path {
                        match ssh_identity::ensure_public_key(path) {
                            Ok(key) => {
                                self.public_key = Some(key);
                                self.feedback = None;
                            }
                            Err(_) => self.feedback = Some(("Couldn’t generate or read the SSH key.", false)),
                        }
                    }
                }
                if let Some((message, success)) = self.feedback {
                    ui.colored_label(if success { muted } else { accent }, message);
                }
            });
    }
}

fn copy_public_key(activity: &AndroidApp, key: &str) -> jni::errors::Result<bool> {
    // AndroidApp owns the VM and activity references for the duration of the call.
    let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
    let raw = activity.activity_as_ptr() as jni::sys::jobject;
    vm.attach_current_thread(|env| {
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        let key = env.new_string(key)?;
        env.call_method(
            activity,
            jni_str!("copySshPublicKey"),
            jni_sig!("(Ljava/lang/String;)Z"),
            &[(&key).into()],
        )?
        .z()
    })
}
