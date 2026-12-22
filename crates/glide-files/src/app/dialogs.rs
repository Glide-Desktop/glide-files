use std::path::PathBuf;
use std::time::Instant;

use iced::Task;
use iced::widget::operation;

use super::{App, DiskAction, Field, MODAL_ID, Message, Properties, Step, Undo, quit};
use crate::fs::archive::Format;
use crate::fs::jobs::{Answer, Choice, Op, Question};
use crate::fs::rename::{self, Rule};
use crate::fs::{Target, create_directory, create_empty_file, rename_item};
use crate::i18n;
use crate::widgets;

#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    NewFolder,
    NewFile,
    Rename(PathBuf),
    Delete(Vec<PathBuf>),
    EmptyTrash,
    Properties(Box<Properties>),
    Repair(String),
    Conflict { job: u64, question: Question, for_all: bool },
    Unlock(String),
    NewFromTemplate(PathBuf),
    Tags(Vec<PathBuf>),
    OpenWith { targets: Vec<Target>, mime: Option<String>, chosen: String, always: bool },
    Quit,
    Replace(PathBuf),
    Compress { paths: Vec<PathBuf>, format: Format },
    BatchRename { items: Vec<(PathBuf, bool)>, replace: bool, with: String },
    SelectPattern,
    AllowRun { path: PathBuf, terminal: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Modal {
    pub dialog: Dialog,
    pub input: String,
    pub shown: bool,
    pub error: Option<String>,
    pub focus: Option<usize>,
}

impl Modal {
    #[must_use]
    pub fn actions(&self) -> Vec<Message> {
        match &self.dialog {
            Dialog::Delete(_)
            | Dialog::EmptyTrash
            | Dialog::Quit
            | Dialog::Repair(_)
            | Dialog::Replace(_)
            | Dialog::AllowRun { .. } => {
                vec![Message::ModalCancel, Message::ModalSubmit]
            }
            Dialog::Conflict { question, .. } => {
                let [(_, skip), (_, both), (_, primary)] = widgets::dialogs::choices(question.folders);
                vec![
                    Message::Resolve(Choice::Cancel),
                    Message::Resolve(skip),
                    Message::Resolve(both),
                    Message::Resolve(primary),
                ]
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn focused(&self) -> Option<usize> {
        let last = self.actions().len().checked_sub(1)?;
        let safe = usize::from(matches!(self.dialog, Dialog::Conflict { .. }));
        Some(self.focus.unwrap_or(safe).min(last))
    }

    #[must_use]
    pub fn rename_plan(&self) -> Option<(Vec<(PathBuf, PathBuf)>, Rule)> {
        let Dialog::BatchRename { items, replace, with } = &self.dialog else {
            return None;
        };
        let rule = if *replace {
            Rule::Replace { find: self.input.clone(), with: with.clone() }
        } else {
            Rule::Template(self.input.clone())
        };
        Some((rename::plan(items, &rule), rule))
    }
}

impl App {
    pub(super) fn modal_input(&mut self, text: &str) {
        if let Some(modal) = &mut self.modal {
            text.clone_into(&mut modal.input);
            modal.error = None;
        }
        self.keep_app_listed(text);
    }

    pub(super) fn modal_key(&mut self, message: &Message) -> Option<Task<Message>> {
        let modal = self.modal.as_ref()?;
        let focused = modal.focused()?;
        let actions = modal.actions();
        let count = actions.len();
        let step = match message {
            Message::OpenSelection => return Some(self.handle(actions[focused].clone())),
            Message::TypeToSearch(text) if text == " " => return Some(self.handle(actions[focused].clone())),
            Message::Move(Step::Left | Step::Up, _) | Message::ModalFocus(false) => count - 1,
            Message::Move(Step::Right | Step::Down, _) | Message::ModalFocus(true) => 1,
            _ => return None,
        };
        self.modal.as_mut()?.focus = Some((focused + step) % count);
        Some(Task::none())
    }

    pub(super) fn prompt(&mut self, dialog: Dialog, input: String, selected: Option<usize>) -> Task<Message> {
        self.menu = None;
        let takes_input = matches!(
            dialog,
            Dialog::NewFolder
                | Dialog::NewFile
                | Dialog::Rename(_)
                | Dialog::Unlock(_)
                | Dialog::NewFromTemplate(_)
                | Dialog::Tags(_)
                | Dialog::OpenWith { .. }
                | Dialog::Compress { .. }
                | Dialog::BatchRename { .. }
                | Dialog::SelectPattern
        );
        self.modal = Some(Modal { dialog, input, error: None, focus: None, shown: false });
        if !takes_input {
            return Task::none();
        }
        self.field = Some(Field::Modal);
        let select = match selected {
            Some(end) => operation::select_range(MODAL_ID, 0, end),
            None => operation::select_all(MODAL_ID),
        };
        Task::batch([operation::focus(MODAL_ID), select])
    }

    pub(super) fn submit_modal(&mut self) -> Task<Message> {
        if self.in_conflict() {
            return Task::none();
        }
        if let Some(Modal { dialog: Dialog::OpenWith { targets, chosen, .. }, input, .. }) = &self.modal {
            let (matching, others) = self.open_with_apps(targets, input);
            if !matching.into_iter().chain(others).any(|app| &app.id == chosen) {
                return Task::none();
            }
        }
        let Some(modal) = self.modal.take() else {
            return Task::none();
        };
        let created = match &modal.dialog {
            Dialog::OpenWith { targets, mime, chosen, always } => {
                let targets = targets.clone();
                let save_mime = mime.clone().filter(|_| *always);
                return self.apply_default_and_open(save_mime, chosen, targets);
            }
            Dialog::NewFolder => create_directory(&self.current, &modal.input),
            Dialog::NewFile => create_empty_file(&self.current, &modal.input),
            Dialog::Rename(target) => rename_item(target, &modal.input),
            Dialog::NewFromTemplate(template) => {
                let template = template.clone();
                return self.template_job(modal, template);
            }
            Dialog::Tags(paths) => return self.submit_tags(paths, &modal.input),
            Dialog::Delete(paths) => {
                let current = self.current.clone();
                return self.spawn_job(Op::Delete, paths.clone(), current, false);
            }
            Dialog::EmptyTrash => return self.empty_trash(),
            Dialog::Properties(_) | Dialog::Conflict { .. } => return Task::none(),
            Dialog::Compress { .. } => return self.submit_compress(modal),
            Dialog::BatchRename { .. } => return self.submit_batch_rename(modal),
            Dialog::SelectPattern => return self.submit_pattern(modal),
            Dialog::Quit => {
                self.quit_requested = Some(Instant::now());
                self.stop_jobs();
                return if self.jobs.is_empty() { quit() } else { Task::none() };
            }
            Dialog::Repair(object) => return self.disk_job(object, DiskAction::Repair),
            Dialog::AllowRun { path, terminal } => return self.allow_and_run(path.clone(), *terminal),
            Dialog::Replace(target) => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.confirm = Some(target.clone());
                }
                return self.chooser_accept();
            }
            Dialog::Unlock(object) => {
                let Some(volume) = self.volume(object).cloned() else {
                    return Task::none();
                };
                let passphrase = modal.input;
                return self.spawn_disk(volume, DiskAction::Mount, move |disks, volume| {
                    disks.unlock(volume, &passphrase).map(Some)
                });
            }
        };
        match created {
            Ok(path) => {
                if let Dialog::Rename(original) = &modal.dialog
                    && *original != path
                {
                    self.last_undo = Some(Undo::Rename(path.clone(), original.clone()));
                }
                Task::batch([self.start_survey(), self.show(path)])
            }
            Err(err) => {
                self.modal = Some(Modal { error: Some(i18n::io_error(&err, self.lang)), ..modal });
                operation::focus(MODAL_ID)
            }
        }
    }

    pub(super) fn reject(&mut self, modal: Modal, error: String) -> Task<Message> {
        self.modal = Some(Modal { error: Some(error), ..modal });
        operation::focus(MODAL_ID)
    }

    pub(super) fn dismiss_modal(&mut self) {
        if self.in_conflict() {
            self.resolve(Choice::Cancel);
        } else {
            self.modal = None;
            self.surface_question();
        }
    }

    pub(super) fn in_conflict(&self) -> bool {
        matches!(self.modal, Some(Modal { dialog: Dialog::Conflict { .. }, .. }))
    }

    pub(super) fn resolve(&mut self, choice: Choice) {
        let Some(Modal { dialog: Dialog::Conflict { job, for_all, .. }, .. }) = self.modal.clone() else {
            return;
        };
        self.modal = None;
        if let Some(job) = self.job_mut(job) {
            job.question = None;
            let _ = job.answers.send(Answer { choice, for_all });
        }
        self.surface_question();
    }

    pub(super) fn escape(&mut self) -> Task<Message> {
        self.field = None;
        if self.drag.take().is_some() {
            self.drop_target = None;
            return Task::none();
        }
        if self.renaming.take().is_some() {
            return Task::none();
        }
        if self.modal.is_some() {
            self.dismiss_modal();
            return Task::none();
        }
        if self.close_submenu() || self.menu.take().is_some() {
            return Task::none();
        }
        if self.operations_shown() {
            self.operations = false;
            return Task::none();
        }
        if self.path_edit.take().is_some() {
            return Task::none();
        }
        if self.search.is_some() {
            return self.close_search();
        }
        if self.chooser.is_some() {
            return quit();
        }
        self.selection.clear();
        Task::none()
    }
}
