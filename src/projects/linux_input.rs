use super::{Attachment, Chat, Draft, new_id};
use eframe::egui::{self, Key, Modifiers, Rect, TextEdit, Ui, UiBuilder};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
};

type PickResult = (String, Result<Option<Attachment>, String>);

#[derive(Default)]
pub(super) struct Picker(Option<mpsc::Receiver<PickResult>>);

impl Picker {
    pub(super) fn start(&mut self, ctx: &egui::Context, key: String, directory: PathBuf) {
        if self.0.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.0 = Some(receiver);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = pick(&directory).map_err(|error| format!("Couldn’t attach file: {error}"));
            let _ = sender.send((key, result));
            ctx.request_repaint();
        });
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

pub(super) fn editor(ui: &mut Ui, rect: Rect, chat: &mut Chat, draft: &mut Draft) {
    let id = ui.make_persistent_id(("linux-composer", chat.selected.key()));
    if ui.memory(|memory| memory.has_focus(id)) {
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
        if ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Enter)) {
            chat.submit(draft, false);
        }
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
}
