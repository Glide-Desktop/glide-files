use std::path::{Path, PathBuf};

use iced::Task;

use super::{App, Message, Outcome, run};
use crate::dnd;
use crate::fs::jobs::Op;
use crate::fs::{ClipboardAction, FileClipboard};
use crate::i18n::{self, Key};

impl App {
    pub(super) fn copy_path(&self) -> Task<Message> {
        let paths = if self.selection.is_empty() { vec![self.current.clone()] } else { self.selected() };
        let text = paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n");
        iced::clipboard::write(text)
    }

    pub(super) fn paste_text(&mut self, text: Option<String>) -> Task<Message> {
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            let name = format!("{}.txt", Key::PastedText.text(self.lang));
            return self.save_pasted(name, text.into_bytes(), self.current.clone());
        }
        Task::none()
    }

    #[must_use]
    pub(crate) fn is_cut(&self, path: &Path) -> bool {
        self.clipboard.as_ref().is_some_and(|clip| clip.action == ClipboardAction::Cut) && self.cut.contains(path)
    }

    pub(super) fn fill_clipboard(&mut self, action: ClipboardAction) {
        let paths = self.selected();
        if !paths.is_empty() && !self.in_trash() {
            if let Some(link) = &self.dnd {
                link.send(dnd::Command::SetSelection { paths: paths.clone(), cut: action == ClipboardAction::Cut });
            }
            self.cut = paths.iter().filter(|_| action == ClipboardAction::Cut).cloned().collect();
            self.clipboard = Some(FileClipboard { action, paths });
        }
    }

    pub(super) fn paste(&mut self) -> Task<Message> {
        if self.in_trash() {
            return Task::none();
        }
        match (self.clipboard.clone(), &self.dnd) {
            (Some(clipboard), _) => self.paste_into(clipboard, self.current.clone(), true),
            (None, Some(link)) => {
                link.send(dnd::Command::Paste(self.current.clone()));
                Task::none()
            }
            (None, None) => iced::clipboard::read().map(Message::PasteText),
        }
    }

    pub(super) fn paste_into(
        &mut self, clipboard: FileClipboard, target: PathBuf, from_clipboard: bool,
    ) -> Task<Message> {
        let op = match clipboard.action {
            ClipboardAction::Copy => Op::Copy,
            ClipboardAction::Cut => Op::Move,
        };
        self.spawn_job(op, clipboard.paths, target, from_clipboard)
    }

    pub(super) fn save_pasted(&mut self, name: String, bytes: Vec<u8>, target: PathBuf) -> Task<Message> {
        let lang = self.lang;
        run(move || match crate::fs::write_new_file(&target, &name, &bytes) {
            Ok(path) => Outcome { select: vec![path], ..Outcome::default() },
            Err(err) => Outcome { text: Some(i18n::io_error(&err, lang)), ..Outcome::default() },
        })
    }
}
