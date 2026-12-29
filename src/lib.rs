#![cfg(target_os = "android")]

use eframe::egui;
use jni::{jni_sig, jni_str, objects::JObject};
use semver::Version;
use serde::Deserialize;
use std::{io::Read, sync::mpsc, time::Duration};
use winit::platform::android::activity::AndroidApp;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_API: &str = "https://api.github.com/repos/builtbyorb/orb-app/releases/latest";
const DOWNLOAD_BASE: &str = "https://github.com/builtbyorb/orb-app/releases/download";
const APK: &str = "Orb-android-arm64.apk";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

enum Update {
    Idle,
    Checking(mpsc::Receiver<Update>),
    Current,
    Available { version: Version, url: String },
    Failed(&'static str),
}

fn check_update() -> Update {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(12))
        .redirects(0)
        .build();
    let response = match agent
        .get(RELEASES_API)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", concat!("Orb/", env!("CARGO_PKG_VERSION")))
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(404, _)) => return Update::Failed("No release is published yet."),
        Err(_) => return Update::Failed("Couldn’t check GitHub. Try again."),
    };
    let Ok(release) =
        serde_json::from_reader::<_, Release>(response.into_reader().take(512 * 1024))
    else {
        return Update::Failed("GitHub returned an invalid release.");
    };
    let Some(version) = release
        .tag_name
        .strip_prefix('v')
        .and_then(|tag| Version::parse(tag).ok())
    else {
        return Update::Failed("The release has an invalid version.");
    };
    if version <= Version::parse(VERSION).expect("Cargo package version is valid") {
        return Update::Current;
    }
    let url = format!("{DOWNLOAD_BASE}/v{version}/{APK}");
    if !release
        .assets
        .iter()
        .any(|asset| asset.name == APK && asset.browser_download_url == url)
    {
        return Update::Failed("This release has no Android APK.");
    }
    Update::Available { version, url }
}

struct Orb {
    activity: AndroidApp,
    update: Update,
}

impl Orb {
    fn open_update(&self, url: &str) -> jni::errors::Result<bool> {
        // AndroidApp owns these borrowed Java references while Orb is running.
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let url = env.new_string(url)?;
            env.call_method(
                activity,
                jni_str!("openUpdate"),
                jni_sig!("(Ljava/lang/String;)Z"),
                &[(&url).into()],
            )?
            .z()
        })
    }
}

impl eframe::App for Orb {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if let Update::Checking(reply) = &self.update {
            match reply.try_recv() {
                Ok(result) => self.update = result,
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.update = Update::Failed("Update check interrupted. Try again.");
                }
            }
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let center = ui.max_rect().center();
            let greeting = egui::RichText::new("Hello world").size(30.0).strong();
            ui.put(
                egui::Rect::from_center_size(center, egui::vec2(ui.available_width(), 44.0)),
                egui::Label::new(greeting).halign(egui::Align::Center),
            );

            let controls = egui::Rect::from_min_max(
                egui::pos2(ui.max_rect().left() + 12.0, center.y + 32.0),
                egui::pos2(ui.max_rect().right() - 12.0, ui.max_rect().bottom()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(controls), |ui| {
                ui.vertical_centered(|ui| {
                    let checking = matches!(self.update, Update::Checking(_));
                    if ui
                        .add_enabled(
                            !checking,
                            egui::Button::new("Update").min_size(egui::vec2(120.0, 44.0)),
                        )
                        .clicked()
                    {
                        let (send, reply) = mpsc::channel();
                        let context = ui.ctx().clone();
                        self.update = Update::Checking(reply);
                        std::thread::spawn(move || {
                            let _ = send.send(check_update());
                            context.request_repaint();
                        });
                    }
                    match &self.update {
                        Update::Idle => {
                            ui.weak(format!("v{VERSION}"));
                        }
                        Update::Checking(_) => {
                            ui.weak("Checking GitHub…");
                        }
                        Update::Current => {
                            ui.weak(format!("You’re up to date · v{VERSION}"));
                        }
                        Update::Failed(message) => {
                            ui.label(*message);
                        }
                        Update::Available { version, url } => {
                            if ui.button(format!("Download v{version}")).clicked()
                                && !matches!(self.open_update(url), Ok(true))
                            {
                                self.update = Update::Failed("Couldn’t open the APK download.");
                            }
                        }
                    }
                });
            });
        });
    }
}

#[unsafe(no_mangle)]
fn android_main(activity: AndroidApp) {
    let options = eframe::NativeOptions {
        android_app: Some(activity.clone()),
        ..Default::default()
    };
    eframe::run_native(
        "Orb",
        options,
        Box::new(move |context| {
            context.egui_ctx.set_theme(egui::ThemePreference::Dark);
            Ok(Box::new(Orb {
                activity,
                update: Update::Idle,
            }))
        }),
    )
    .expect("Orb startup failed");
}
