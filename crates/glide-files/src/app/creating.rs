use std::path::{Path, PathBuf};

use iced::Task;
use iced::widget::operation;

use super::{App, Dialog, MODAL_ID, Message, Modal, Outcome, blocking, file_name, run};
use crate::fs::{templates_dir, unique_path};
use crate::i18n::{self, Key};

impl App {
    fn free_name(&self, key: Key, splits: bool) -> String {
        file_name(&unique_path(&self.current, key.text(self.lang).as_ref(), splits, crate::fs::operations::occupied))
    }

    pub(super) fn ask_new_folder(&mut self) -> Task<Message> {
        if self.chooser.as_ref().is_some_and(|chooser| !chooser.new_folder_offered()) {
            return Task::none();
        }
        let name = self.free_name(Key::NewFolder, false);
        self.prompt(Dialog::NewFolder, name, None)
    }

    pub(super) fn ask_new_file(&mut self) -> Task<Message> {
        let name = self.free_name(Key::UntitledFile, true);
        self.prompt(Dialog::NewFile, name, None)
    }

    pub(super) fn create_links(&self) -> Task<Message> {
        let (paths, dir, prefix) = (self.selected(), self.current.clone(), Key::LinkTo.text(self.lang));
        let lang = self.lang;
        run(move || {
            let mut outcome = Outcome::default();
            for path in &paths {
                match crate::fs::create_link(path, &dir, prefix) {
                    Ok(link) => outcome.select.push(link),
                    Err(err) => outcome.text = Some(i18n::io_error(&err, lang)),
                }
            }
            outcome
        })
    }

    pub(super) fn ask_template_name(&mut self, template: PathBuf) -> Task<Message> {
        let name = file_name(&template);
        let stem = Path::new(&name).file_stem().map(|stem| stem.to_string_lossy().chars().count());
        self.prompt(Dialog::NewFromTemplate(template), name, stem)
    }

    pub(super) fn open_templates(&mut self) -> Task<Message> {
        if let Some(dir) = templates_dir() {
            let _ = std::fs::create_dir_all(&dir);
            return self.navigate(dir);
        }
        Task::none()
    }

    pub(super) fn template_created(&mut self, result: Result<PathBuf, String>) -> Task<Message> {
        let open = self.modal.as_ref().is_some_and(|modal| matches!(modal.dialog, Dialog::NewFromTemplate(_)));
        match result {
            Ok(path) => {
                if open {
                    self.modal = None;
                }
                Task::batch([self.start_survey(), self.show(path)])
            }
            Err(error) => match self.modal.as_mut().filter(|_| open) {
                Some(modal) => {
                    modal.error = Some(error);
                    operation::focus(MODAL_ID)
                }
                None => self.notify(error, None),
            },
        }
    }

    pub(super) fn template_job(&mut self, modal: Modal, template: PathBuf) -> Task<Message> {
        let (folder, name, lang) = (self.current.clone(), modal.input.clone(), self.lang);
        self.modal = Some(modal);
        Task::perform(
            blocking(move || {
                crate::fs::create_from_template(&template, &folder, &name).map_err(|err| i18n::io_error(&err, lang))
            }),
            |result| Message::TemplateCreated(result.unwrap_or_else(|| Err(String::new()))),
        )
    }
}
