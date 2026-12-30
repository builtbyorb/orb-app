use super::ssh_identity;
use crate::OrbPlatform;
use eframe::egui::{Button, Color32, Frame, Label, Margin, RichText, Ui, vec2};
#[cfg(target_os = "android")]
use eframe::egui::{Direction, Layout, Sense, Stroke, UiBuilder};
#[cfg(target_os = "android")]
use jni::{jni_sig, jni_str, objects::JObject};
use std::path::{Path, PathBuf};

pub(super) struct SshKeyCard {
    path: Option<PathBuf>,
    public_key: Option<String>,
    feedback: Option<(&'static str, bool)>,
}

impl SshKeyCard {
    pub fn new(root: Option<&Path>) -> Self {
        let path = root.map(|root| root.join("orb-ed25519"));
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

    pub fn show(&mut self, ui: &mut Ui, activity: &OrbPlatform) {
        let accent = Color32::from_rgb(255, 193, 142);
        let muted = Color32::from_rgb(173, 169, 179);
        #[cfg(target_os = "android")]
        let frame = Frame::NONE
            .fill(Color32::from_rgb(22, 22, 27))
            .stroke(Stroke::new(1.0, Color32::from_gray(49)))
            .corner_radius(12.0)
            .inner_margin(Margin::same(16));
        #[cfg(target_os = "linux")]
        let frame = crate::linux::settings::panel();
        frame.show(ui, |ui| {
                #[cfg(target_os = "linux")]
                ui.set_min_width(ui.available_width());
                #[cfg(target_os = "android")]
                {
                    ui.label(RichText::new("SSH key").size(19.0).strong());
                    ui.add_space(4.0);
                }
                let label = if self.public_key.is_some() { "Copy public key" } else { "Generate SSH key" };
                #[cfg(target_os = "linux")]
                let clicked = ui.horizontal_wrapped(|ui| {
                    crate::linux::settings::row_title(ui, crate::linux::settings::SettingRow::Ssh);
                    ui.separator();
                    ui.add_enabled(
                        self.path.is_some(),
                        Button::new(RichText::new(label).color(accent)).min_size(vec2(134.0, 28.0)),
                    ).clicked()
                }).inner;
                if let Some(value) = &self.public_key {
                    #[cfg(target_os = "linux")]
                    ui.add_space(8.0);
                    ui.colored_label(muted, "Paste the public key into ~/.ssh/authorized_keys for the user you’ll sign in as.");
                    ui.add_space(8.0);
                    Frame::NONE
                        .fill(Color32::from_gray(20))
                        .corner_radius(if cfg!(target_os = "linux") { 0 } else { 8 })
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(Label::new(RichText::new(value).monospace().size(12.0)).wrap().selectable(true));
                        });
                }
                #[cfg(target_os = "android")]
                if self.public_key.is_none() {
                    ui.colored_label(muted, "Create an Ed25519 key for SSH access to your servers.");
                }

                #[cfg(target_os = "android")]
                ui.add_space(8.0);
                #[cfg(target_os = "android")]
                let clicked = {
                let (button, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                let layout = UiBuilder::new()
                    .max_rect(button)
                    .layout(Layout::centered_and_justified(Direction::TopDown));
                ui.scope_builder(layout, |ui| {
                    ui.add_enabled(
                        self.path.is_some(),
                        Button::new(RichText::new(label).color(accent).strong())
                            .corner_radius(9.0),
                    )
                }).inner.clicked()
                };
                if clicked {
                    if let Some(key) = &self.public_key {
                        #[cfg(target_os = "android")]
                        let copied = matches!(copy_public_key(activity, key), Ok(true));
                        #[cfg(target_os = "linux")]
                        let copied = { let _ = activity; ui.copy_text(key.clone()); true };
                        self.feedback = Some(if copied {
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

#[cfg(target_os = "android")]
fn copy_public_key(activity: &OrbPlatform, key: &str) -> jni::errors::Result<bool> {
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
