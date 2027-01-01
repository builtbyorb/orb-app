#[cfg(target_os = "linux")]
#[path = "inline_media.rs"]
mod inline_media;
#[cfg(target_os = "linux")]
pub(super) use inline_media::MediaPlayer;

use super::{Stream, Value, json};
use base64::Engine;
use eframe::egui;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::{
    io::Write,
    path::{Component, Path},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct Source {
    pub(super) host: String,
    pub(super) pid: String,
    pub(super) path: String,
}

pub(super) fn media_type(extension: &str) -> Option<&'static str> {
    match extension {
        "mp4" | "webm" | "m4v" | "mov" | "mkv" | "ogv" | "avi" | "flv" | "mpeg" | "mpg"
        | "m2ts" => Some("video"),
        "mp3" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "flac" => Some("audio"),
        "pdf" => Some("pdf"),
        _ => None,
    }
}

pub(super) fn extension(path: &str) -> Option<String> {
    path.split(['?', '#'])
        .next()
        .unwrap_or(path)
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_ascii_lowercase())
}

pub(super) fn card(
    ui: &mut egui::Ui,
    source: &Source,
    directory: Option<&Path>,
    #[cfg(target_os = "linux")] player: &mut MediaPlayer,
    #[cfg(target_os = "linux")] connected: bool,
) {
    let path = &source.path;
    let id = ui.scope_id().with(("artifact-download", path));
    let preview_id = id.with("text-preview");
    let extension = extension(path);
    let text_file = matches!(
        extension.as_deref(),
        Some("txt" | "md" | "csv" | "tsv" | "json" | "xml" | "yaml" | "yml" | "log")
    );
    let media = extension.as_deref().and_then(media_type);
    #[cfg(target_os = "linux")]
    if let (Some("video"), Some(directory), Some(extension)) =
        (media, directory, extension.as_deref())
    {
        player.show_video(ui, source, directory, extension, connected);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(path.rsplit('/').next().unwrap_or(path));
        if text_file && ui.button("Preview").clicked() {
            let (ctx, source) = (ui.ctx().clone(), source.clone());
            ctx.data_mut(|data| data.insert_temp(preview_id, String::from("Loading preview…")));
            std::thread::spawn(move || {
                let preview = text_preview(&source).unwrap_or_else(|error| error);
                ctx.data_mut(|data| data.insert_temp(preview_id, preview));
                ctx.request_repaint();
            });
        }
        if let Some(directory) = directory {
            let status = ui.ctx().data(|data| data.get_temp::<String>(id));
            #[cfg(target_os = "linux")]
            let media = if media == Some("audio") {
                if let Some(extension) = extension.as_deref() {
                    player.show_audio(ui, source, directory, extension);
                }
                None
            } else {
                media.filter(|kind| *kind != "video")
            };
            if let (Some(kind), Some(extension)) = (media, extension.as_deref())
                && ui
                    .add_enabled(
                        status.as_deref() != Some("Opening…"),
                        egui::Button::new("Preview"),
                    )
                    .clicked()
            {
                let (ctx, source) = (ui.ctx().clone(), source.clone());
                let directory = directory.join("previews");
                let suffix = format!(".{extension}");
                ctx.data_mut(|data| data.insert_temp(id, String::from("Opening…")));
                std::thread::spawn(move || {
                    let result = prepare_preview(&source, &directory, &suffix, kind)
                        .and_then(|preview| show_preview(&ctx, preview));
                    ctx.data_mut(|data| {
                        data.remove::<String>(id);
                        if let Err(error) = result {
                            data.insert_temp(id, error);
                        }
                    });
                    ctx.request_repaint();
                });
            }
            if ui
                .add_enabled(
                    status.as_deref() != Some("Downloading…"),
                    egui::Button::new("Save file"),
                )
                .clicked()
            {
                ui.ctx()
                    .data_mut(|data| data.insert_temp(id, String::from("Downloading…")));
                let directory = directory.join("downloads");
                let (ctx, source) = (ui.ctx().clone(), source.clone());
                std::thread::spawn(move || {
                    let result = save_file(&ctx, &source, &directory);
                    ctx.data_mut(|data| {
                        data.remove::<String>(id);
                        match result {
                            Ok(Some(status)) | Err(status) => {
                                data.insert_temp(id, status);
                            }
                            Ok(None) => {}
                        }
                    });
                    ctx.request_repaint();
                });
            }
            if let Some(status) = status {
                ui.weak(status);
            }
        }
    });
    if let Some(preview) = ui.ctx().data(|data| data.get_temp::<String>(preview_id)) {
        let mut open = true;
        egui::Window::new("Text attachment")
            .id(preview_id)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                egui::ScrollArea::both().max_height(440.0).show(ui, |ui| {
                    ui.monospace(preview);
                });
            });
        if !open {
            ui.ctx().data_mut(|data| data.remove::<String>(preview_id));
        }
    }
}

struct Preview {
    file: tempfile::TempPath,
    title: String,
    kind: &'static str,
}

fn prepare_preview(
    source: &Source,
    directory: &Path,
    suffix: &str,
    kind: &'static str,
) -> Result<Preview, String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let mut file = tempfile::Builder::new()
        .suffix(suffix)
        .tempfile_in(directory)
        .map_err(|error| error.to_string())?;
    let (title, _) = transfer(source, false, &mut file)?;
    Ok(Preview {
        file: file.into_temp_path(),
        title,
        kind,
    })
}

#[cfg(target_os = "linux")]
fn show_preview(ctx: &egui::Context, preview: Preview) -> Result<(), String> {
    let mut viewer = std::process::Command::new("python3")
        .args(["-c", include_str!("attachment_viewer.py")])
        .arg(&*preview.file)
        .args([preview.kind, &preview.title])
        .spawn()
        .map_err(|error| format!("Couldn’t start the preview: {error}"))?;
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let output = viewer.wait();
        drop(preview);
        if !output.is_ok_and(|status| status.success()) {
            ctx.data_mut(|data| data.insert_temp(
                egui::Id::unique("attachment-viewer-error"),
                String::from("Preview failed. Linux media previews require GTK 3 and WebKitGTK 4.1. PDF previews also need pdftoppm."),
            ));
            ctx.request_repaint();
        }
    });
    Ok(())
}

#[cfg(target_os = "android")]
fn show_preview(ctx: &egui::Context, preview: Preview) -> Result<(), String> {
    use std::sync::{Arc, Mutex};
    let pending = ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<Mutex<Option<Preview>>>>(egui::Id::unique(
            "attachment-preview",
        ))
        .clone()
    });
    *pending.lock().unwrap() = Some(preview);
    Ok(())
}

#[cfg(target_os = "android")]
pub(super) fn open_android(ctx: &egui::Context, platform: &crate::OrbPlatform) {
    use jni::{jni_sig, jni_str, objects::JObject};
    use std::sync::{Arc, Mutex};
    let pending = ctx.data(|data| {
        data.get_temp::<Arc<Mutex<Option<Preview>>>>(egui::Id::unique("attachment-preview"))
    });
    let Some(preview) = pending.and_then(|pending| pending.lock().unwrap().take()) else {
        return;
    };
    let vm = unsafe { jni::JavaVM::from_raw(platform.vm_as_ptr().cast()) };
    let raw = platform.activity_as_ptr() as jni::sys::jobject;
    let Ok(local) = preview.file.keep() else {
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique("attachment-viewer-error"),
                String::from("Couldn’t prepare the attachment."),
            )
        });
        return;
    };
    let result = vm.attach_current_thread(|env| {
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        let file = env.new_string(local.to_string_lossy())?;
        let kind = env.new_string(preview.kind)?;
        let title = env.new_string(&preview.title)?;
        env.call_method(
            activity,
            if preview.kind == "save" {
                jni_str!("exportOrbAttachment")
            } else {
                jni_str!("previewOrbAttachment")
            },
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
            &[(&file).into(), (&kind).into(), (&title).into()],
        )?
        .v()
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&local);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique("attachment-viewer-error"),
                String::from("Couldn’t start the preview."),
            )
        });
    }
}

pub(super) fn show_error(ui: &mut egui::Ui) {
    let id = egui::Id::unique("attachment-viewer-error");
    if let Some(error) = ui.ctx().data(|data| data.get_temp::<String>(id)) {
        let mut open = true;
        egui::Window::new("Attachment preview")
            .id(id)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(error);
            });
        if !open {
            ui.ctx().data_mut(|data| data.remove::<String>(id));
        }
    }
}

fn next_frame(stream: &mut Stream) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(43);
    while Instant::now() < deadline {
        match stream.read() {
            Ok(Some(frame)) => {
                return match frame["error"].as_str() {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(frame),
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(()) => return Err("Attachment transfer ended early.".into()),
        }
    }
    Err("Attachment transfer timed out.".into())
}

fn text_preview(source: &Source) -> Result<String, String> {
    let mut bytes = Vec::new();
    let (_, size) = transfer(source, true, &mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if size > bytes.len() as u64 {
        text.push_str("\n\nPreview truncated. Save the file to read the rest.");
    }
    Ok(text)
}

fn transfer(
    source: &Source,
    preview: bool,
    output: &mut impl Write,
) -> Result<(String, u64), String> {
    let invalid = || "Invalid attachment response.".to_owned();
    let mut stream = Stream::open(
        &source.host,
        json!({"mode":"chat_attachment","url":source.path,"pid":source.pid,"preview":preview}),
    )
    .ok_or_else(|| "Couldn’t connect to the attachment server.".to_owned())?;
    let header = next_frame(&mut stream)?;
    let name = header["name"].as_str().ok_or_else(invalid)?;
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(Component::Normal(part)) if part == name)
        || components.next().is_some()
    {
        return Err(invalid());
    }
    let size = header["size"].as_u64().ok_or_else(invalid)?;
    let mut remaining = if preview { size.min(32 * 1024) } else { size };
    while remaining != 0 {
        let frame = next_frame(&mut stream)?;
        let encoded = frame["data"].as_str().ok_or_else(invalid)?;
        if encoded.len() > (512_usize * 1024).div_ceil(3) * 4 {
            return Err(invalid());
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| invalid())?;
        if data.len() as u64 != remaining.min(512 * 1024) {
            return Err(invalid());
        }
        output.write_all(&data).map_err(|error| error.to_string())?;
        remaining -= data.len() as u64;
    }
    if next_frame(&mut stream)?["complete"].as_bool() != Some(true) {
        return Err(invalid());
    }
    Ok((name.to_owned(), size))
}

#[cfg(target_os = "android")]
fn save_file(
    ctx: &egui::Context,
    source: &Source,
    directory: &Path,
) -> Result<Option<String>, String> {
    let preview = prepare_preview(source, directory, "", "save")?;
    show_preview(ctx, preview)?;
    Ok(None)
}

#[cfg(target_os = "linux")]
fn save_file(
    _ctx: &egui::Context,
    source: &Source,
    fallback: &Path,
) -> Result<Option<String>, String> {
    let downloads = std::process::Command::new("xdg-user-dir")
        .arg("DOWNLOAD")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| PathBuf::from(path.trim()))
        .filter(|path| path.is_absolute());
    let destination = download(source, downloads.as_deref().unwrap_or(fallback))?;
    Ok(Some(format!("Saved to {}", destination.display())))
}

#[cfg(target_os = "linux")]
fn download(source: &Source, directory: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    let (name, _) = transfer(source, false, &mut file)?;
    let destination = directory.join(name);
    file.persist_noclobber(&destination)
        .map_err(|error| error.error.to_string())?;
    Ok(destination)
}
