use super::{Attachment, Chat, Draft, new_id};
use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui::{self, Event, Key, KeyboardShortcut, Modifiers, Rect, TextEdit, Ui, UiBuilder};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, mpsc},
};

type PickResult = (String, Result<Option<Attachment>, String>);

#[derive(Default)]
pub(super) struct Picker(Option<mpsc::Receiver<PickResult>>);

impl Picker {
    pub(super) fn start(&mut self, ctx: &egui::Context, key: String, directory: PathBuf) {
        self.start_job(ctx, key, move || {
            pick(&directory).map_err(|error| format!("Couldn’t attach file: {error}"))
        });
    }

    fn start_job(
        &mut self,
        ctx: &egui::Context,
        key: String,
        job: impl FnOnce() -> Result<Option<Attachment>, String> + Send + 'static,
    ) -> bool {
        if self.0.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        self.0 = Some(receiver);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send((key, job()));
            ctx.request_repaint();
        });
        true
    }

    pub(super) fn poll(&mut self) -> Option<PickResult> {
        match self.0.as_ref()?.try_recv() {
            Ok(result) => {
                self.0 = None;
                Some(result)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.0 = None;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

fn pick(directory: &Path) -> io::Result<Option<Attachment>> {
    let selected = Command::new("zenity")
        .args(["--file-selection", "--title=Attach to Orb"])
        .output()?;
    if selected.status.code() == Some(1) && selected.stdout.is_empty() {
        return Ok(None);
    }
    if !selected.status.success() {
        return Err(io::Error::other("The file picker failed"));
    }
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let path = Path::new(OsStr::from_bytes(
        selected
            .stdout
            .strip_suffix(b"\n")
            .unwrap_or(&selected.stdout),
    ));
    if !path.is_file() {
        return Err(io::Error::other("Choose a regular file"));
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Invalid file name"))?;
    let name = name
        .to_string_lossy()
        .replace(|c: char| c.is_control() || c == '\\', "_");
    let id = new_id().ok_or_else(|| io::Error::other("Couldn’t create an attachment ID"))?;
    fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    let size = io::copy(&mut fs::File::open(path)?, &mut temp)?;
    temp.persist_noclobber(directory.join(&id))?;
    Ok(Some(Attachment {
        id,
        name,
        size,
        thumbnail: None,
    }))
}

fn take_clipboard_image(events: &mut Vec<Event>) -> Option<Arc<egui::ColorImage>> {
    let index = events
        .iter()
        .position(|event| matches!(event, Event::PasteImage(_)))?;
    match events.remove(index) {
        Event::PasteImage(image) => Some(image),
        _ => unreachable!(),
    }
}

fn save_screenshot(directory: &Path, screenshot: &egui::ColorImage) -> io::Result<Attachment> {
    let [width, height] = screenshot.resolution();
    const MAX_PIXELS: usize = 32 * 1024 * 1024;
    if width == 0
        || height == 0
        || width.checked_mul(height) != Some(screenshot.pixels().len())
        || screenshot.pixels().len() > MAX_PIXELS
    {
        return Err(io::Error::other(
            "The clipboard image dimensions are unsupported.",
        ));
    }
    let pixels = screenshot
        .pixels()
        .iter()
        .flat_map(|pixel| pixel.to_srgba_unmultiplied())
        .collect();
    let rgba = image::RgbaImage::from_raw(width as u32, height as u32, pixels)
        .ok_or_else(|| io::Error::other("The clipboard image is invalid."))?;
    let image = image::DynamicImage::ImageRgba8(rgba);
    let id = new_id().ok_or_else(|| io::Error::other("Couldn’t create an attachment ID."))?;
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    image
        .write_to(file.as_file_mut(), image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    let size = file.as_file().metadata()?.len();
    let preview = image.thumbnail(144, 144).into_rgb8();
    let mut thumbnail = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut thumbnail, 78)
        .encode_image(&preview)
        .map_err(io::Error::other)?;
    file.persist_noclobber(directory.join(&id))?;
    Ok(Attachment {
        id,
        name: "Screenshot.png".into(),
        size,
        thumbnail: Some(STANDARD.encode(thumbnail)),
    })
}

fn consume_submit_key(events: &mut Vec<Event>) -> bool {
    if events.iter().any(|event| {
        matches!(
            event,
            Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::Preedit { .. })
        )
    }) {
        return false;
    }

    let mut submit = false;
    events.retain(|event| {
        if let Event::Key {
            key: Key::Enter,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.mac_cmd
        {
            submit |= !repeat;
            false
        } else {
            true
        }
    });
    submit
}

pub(super) fn editor(
    ui: &mut Ui,
    rect: Rect,
    chat: &mut Chat,
    draft: &mut Draft,
    picker: &mut Picker,
) {
    let id = ui.make_persistent_id(("linux-composer", chat.selected.key()));
    let mut submit = false;
    if ui.is_enabled() && ui.memory(|memory| memory.has_focus(id)) {
        if let Some(image) = ui.input_mut(|input| take_clipboard_image(&mut input.events)) {
            if let Some(directory) = chat.attachment_dir.clone() {
                if !picker.start_job(ui.ctx(), chat.selected.key(), move || {
                    save_screenshot(&directory, &image)
                        .map(Some)
                        .map_err(|error| format!("Couldn’t paste screenshot: {error}"))
                }) {
                    chat.error = Some("An attachment is still loading. Try pasting again.".into());
                }
            } else {
                chat.error = Some("Orb’s attachment storage is unavailable.".into());
            }
        }
        if chat.commands.mode() != 0 {
            for (key, action) in [
                (Key::Escape, "command-dismiss"),
                (Key::ArrowUp, "command-up"),
                (Key::ArrowDown, "command-down"),
                (Key::Tab, "command-accept"),
            ] {
                if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
                    chat.commands.native_action(action);
                }
            }
        } else if let Some(hint) = chat.suggested_prompt(draft).map(str::to_owned) {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab)) {
                chat.commands.requested_cursor = Some(hint.encode_utf16().count());
                draft.text = hint;
                chat.suggestion = Default::default();
                chat.commands.draft_changed = true;
            } else if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                chat.suggestion = Default::default();
            }
        }
        submit = ui.input_mut(|input| consume_submit_key(&mut input.events));
    }
    if let Some(cursor) = chat.commands.requested_cursor.take() {
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let index = draft
            .text
            .chars()
            .scan(0, |offset, c| {
                *offset += c.len_utf16();
                Some(*offset)
            })
            .take_while(|offset| *offset <= cursor)
            .count();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(index),
            )));
        state.store(ui.ctx(), id);
    }
    let hint = chat
        .suggested_prompt(draft)
        .unwrap_or("Ask Codex…")
        .to_owned();
    ui.scope_builder(UiBuilder::new().max_rect(rect.shrink(5.0)), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        egui::ScrollArea::vertical()
            .max_height(rect.height() - 10.0)
            .show(ui, |ui| {
                let result = TextEdit::multiline(&mut draft.text)
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                    .id(id)
                    .hint_text(hint)
                    .desired_width(ui.available_width())
                    .desired_rows(2)
                    .frame(egui::Frame::NONE)
                    .show(ui);
                if result.response.changed() {
                    draft.references.retain(|entry| entry.retained(&draft.text));
                    chat.commands.draft_changed = true;
                }
                if result.response.has_focus() {
                    let cursor = result.cursor_range.map(|range| {
                        draft
                            .text
                            .chars()
                            .take(range.primary.index.into())
                            .map(char::len_utf16)
                            .sum()
                    });
                    chat.commands.edited(&draft.text, cursor);
                }
            });
    });
    if submit {
        chat.submit(draft, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter(modifiers: Modifiers, repeat: bool) -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed: true,
            repeat,
            modifiers,
        }
    }

    #[test]
    fn enter_sends_and_shift_enter_reaches_the_editor() {
        let mut events = vec![
            enter(Modifiers::SHIFT, false),
            enter(Modifiers::NONE, false),
            enter(Modifiers::CTRL, false),
        ];
        assert!(consume_submit_key(&mut events));
        assert_eq!(events, vec![enter(Modifiers::SHIFT, false)]);

        let mut events = vec![enter(Modifiers::NONE, true)];
        assert!(!consume_submit_key(&mut events));
        assert!(events.is_empty());
    }

    #[test]
    fn enter_during_ime_input_does_not_send() {
        let mut events = vec![
            enter(Modifiers::NONE, false),
            Event::Ime(egui::ImeEvent::Commit("入力".into())),
        ];
        assert!(!consume_submit_key(&mut events));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn pasted_image_becomes_a_png_attachment_without_consuming_text() {
        let pixels = [255, 0, 0, 128, 0, 255, 0, 255];
        let image = Arc::new(egui::ColorImage::from_rgba_unmultiplied([2, 1], &pixels));
        let mut events = vec![Event::Paste("text".into()), Event::PasteImage(image)];
        let screenshot = take_clipboard_image(&mut events).unwrap();
        assert_eq!(events, vec![Event::Paste("text".into())]);

        let directory = tempfile::tempdir().unwrap();
        let attachment = save_screenshot(directory.path(), &screenshot).unwrap();
        let data = fs::read(attachment.path(directory.path()).unwrap()).unwrap();
        assert_eq!(attachment.size, data.len() as u64);
        let decoded = image::load_from_memory_with_format(&data, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.as_raw(), &pixels);
        assert!(attachment.thumbnail.is_some());
    }
}
