use std::path::PathBuf;

use iced::Task;

use super::{App, Dialog, Message, Outcome, run};
use crate::fs::jobs::Op;
use crate::i18n::{self, Key};

impl App {
    pub(super) fn ask_delete(&mut self) -> Task<Message> {
        let paths = self.selected();
        if !paths.is_empty() {
            return self.prompt(Dialog::Delete(paths), String::new(), None);
        }
        Task::none()
    }

    pub(super) fn empty_trash(&self) -> Task<Message> {
        let (trash, mounts, lang) = (self.trash.clone(), self.mounts(), self.lang);
        run(move || Outcome {
            text: std::iter::once(trash.clone())
                .chain(trash.on_volumes(&mounts))
                .filter_map(|trash| trash.empty().err())
                .collect::<Vec<_>>()
                .first()
                .map(|err| i18n::io_error(err, lang)),
            ..Outcome::default()
        })
    }

    #[must_use]
    pub fn in_trash(&self) -> bool {
        self.trash.contains(&self.current)
    }

    pub(super) fn trash_selection(&mut self) -> Task<Message> {
        let paths = self.selected();
        if paths.is_empty() {
            return Task::none();
        }
        if self.in_trash() {
            return self.prompt(Dialog::Delete(paths), String::new(), None);
        }
        self.trash_paths(paths)
    }

    pub(super) fn trash_paths(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let target = self.trash.files();
        self.spawn_job(Op::Trash, paths, target, false)
    }

    pub(super) fn restore(&self, paths: Vec<PathBuf>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        let trash = self.trash.clone();
        let lang = self.lang;
        run(move || {
            let mut restored = 0;
            let mut error = None;
            for path in &paths {
                match trash.restore(path) {
                    Ok(_) => restored += 1,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        error.get_or_insert(Key::ErrNotInTrash.text(lang).to_string());
                    }
                    Err(err) => {
                        error.get_or_insert(i18n::io_error(&err, lang));
                    }
                }
            }
            let summary =
                (restored > 0).then(|| format!("{}: {}", Key::Restored.text(lang), i18n::items(restored, lang)));
            Outcome { text: error.or(summary), ..Outcome::default() }
        })
    }
}
