use std::path::PathBuf;

use iced::Task;

use super::jobs::by_parent;
use super::{App, Dialog, Message, Modal, file_name};
use crate::fs::archive::{self, Format};
use crate::fs::jobs::Op;
use crate::fs::rename;
use crate::i18n::{self, Key};

impl App {
    pub(super) fn extract_selection(&mut self) -> Task<Message> {
        let archives: Vec<PathBuf> = self
            .selected_entries()
            .filter(|entry| !entry.is_dir && archive::is_archive(&entry.path))
            .map(|entry| entry.path.clone())
            .collect();
        let groups = by_parent(archives, &self.current);
        let jobs: Vec<Task<Message>> =
            groups.into_iter().map(|(dir, paths)| self.spawn_job(Op::Extract, paths, dir, false)).collect();
        Task::batch(jobs)
    }

    pub(super) fn ask_compress(&mut self) -> Task<Message> {
        let picked: Vec<(PathBuf, bool)> =
            self.selected_entries().map(|entry| (entry.path.clone(), entry.is_dir)).collect();
        let name = match picked.as_slice() {
            [] => return Task::none(),
            [(one, is_dir)] => rename::split_name(&file_name(one), *is_dir).0.to_string(),
            _ => Key::ArchiveName.text(self.lang).to_string(),
        };
        let paths = picked.into_iter().map(|(path, _)| path).collect();
        self.prompt(Dialog::Compress { paths, format: Format::default() }, name, None)
    }

    pub(super) fn pick_format(&mut self, picked: Format) {
        if let Some(Modal { dialog: Dialog::Compress { format, .. }, error, .. }) = &mut self.modal {
            *format = picked;
            *error = None;
        }
    }

    pub(super) fn submit_compress(&mut self, modal: Modal) -> Task<Message> {
        let Dialog::Compress { paths, format } = &modal.dialog else {
            return Task::none();
        };
        let name = match crate::fs::validate_name(&modal.input) {
            Ok(name) => format!("{name}{}", format.extension()),
            Err(err) => return self.reject(modal, i18n::io_error(&err, self.lang)),
        };
        let dest = paths.first().and_then(|path| path.parent()).unwrap_or(&self.current).join(name);
        if crate::fs::operations::occupied(&dest) {
            return self.reject(modal, Key::ErrExists.text(self.lang).to_string());
        }
        self.spawn_job(Op::Compress(*format), paths.clone(), dest, false)
    }
}
