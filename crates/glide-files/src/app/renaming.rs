use std::path::{Path, PathBuf};

use iced::Task;
use iced::widget::operation;

use super::{App, Dialog, MODAL_ID, Message, Modal, Outcome, RENAME_ID, Undo, file_name, run};
use crate::fs::rename;
use crate::fs::rename_item;
use crate::i18n::{self, Key};

#[derive(Debug, Clone, PartialEq)]
pub struct Renaming {
    pub path: PathBuf,
    pub text: String,
}

impl App {
    pub(super) fn set_rename_mode(&mut self, by_replace: bool) -> Task<Message> {
        if let Some(Modal { dialog: Dialog::BatchRename { replace, .. }, input, error, .. }) = &mut self.modal
            && *replace != by_replace
        {
            *replace = by_replace;
            *input = if by_replace { String::new() } else { String::from(rename::NAME_TOKEN) };
            *error = None;
            return Task::batch([operation::focus(MODAL_ID), operation::select_all(MODAL_ID)]);
        }
        Task::none()
    }

    pub(super) fn set_replacement(&mut self, text: String) {
        if let Some(Modal { dialog: Dialog::BatchRename { with, .. }, error, .. }) = &mut self.modal {
            *with = text;
            *error = None;
        }
    }

    pub(super) fn start_rename(&mut self) -> Task<Message> {
        if self.renaming.is_some() || self.in_trash() {
            return Task::none();
        }
        let items: Vec<(PathBuf, bool)> =
            self.selected_entries().map(|entry| (entry.path.clone(), entry.is_dir)).collect();
        if items.len() > 1 {
            let dialog = Dialog::BatchRename { items, replace: false, with: String::new() };
            return self.prompt(dialog, String::from(rename::NAME_TOKEN), None);
        }
        let Some(target) = self.primary() else {
            return Task::none();
        };
        let name = file_name(&target);
        let stem = if target.is_dir() {
            name.chars().count()
        } else {
            Path::new(&name).file_stem().map_or(0, |stem| stem.to_string_lossy().chars().count())
        };
        if self.index_of(&target).is_none() {
            return self.prompt(Dialog::Rename(target), name, Some(stem));
        }
        self.renaming = Some(Renaming { path: target, text: name });
        self.field = None;
        Task::batch([self.reveal_cursor(), operation::focus(RENAME_ID), operation::select_range(RENAME_ID, 0, stem)])
    }

    pub(super) fn commit_rename(&mut self) -> Task<Message> {
        let Some(renaming) = self.renaming.take() else {
            return Task::none();
        };
        if file_name(&renaming.path) == renaming.text.trim() {
            return Task::none();
        }
        match rename_item(&renaming.path, &renaming.text) {
            Ok(path) => {
                self.last_undo = Some(Undo::Rename(path.clone(), renaming.path.clone()));
                self.show(path)
            }
            Err(err) => {
                let text = i18n::io_error(&err, self.lang);
                if self.index_of(&renaming.path).is_none() {
                    return self.notify(text, None);
                }
                self.renaming = Some(renaming);
                Task::batch([self.notify(text, None), operation::focus(RENAME_ID)])
            }
        }
    }

    pub(super) fn submit_batch_rename(&mut self, modal: Modal) -> Task<Message> {
        let Some((plan, rule)) = modal.rename_plan() else {
            return Task::none();
        };
        if rename::problem(&plan, &rule, crate::fs::operations::occupied).is_some() {
            self.modal = Some(modal);
            return Task::none();
        }
        let lang = self.lang;
        run(move || {
            let (done, failure) = rename::apply(&plan);
            let renamed = format!("{}: {}", Key::Renamed.text(lang), i18n::items(done.len(), lang));
            Outcome {
                text: failure.map(|err| i18n::io_error(&err, lang)).or((!done.is_empty()).then_some(renamed)),
                select: done.iter().map(|(_, to)| to.clone()).collect(),
                undo: (!done.is_empty()).then_some(Undo::RenameMany(done)),
                clear_clipboard: false,
            }
        })
    }
}
