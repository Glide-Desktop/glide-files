use std::path::PathBuf;
use std::time::Duration;

use iced::Task;

use super::{App, Hover, Message, Outcome, blocking, file_name, run};
use crate::dnd;
use crate::fs::rename;
use crate::fs::rename_item;
use crate::i18n;

const NOTICE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    pub action: Option<NoticeAction>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NoticeAction {
    Undo,
    Repair(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Undo {
    Restore(Vec<PathBuf>),
    MoveBack(Vec<(PathBuf, PathBuf)>),
    TrashCopies(Vec<PathBuf>),
    Rename(PathBuf, PathBuf),
    RenameMany(Vec<(PathBuf, PathBuf)>),
}

impl App {
    pub(super) fn notice_chosen(&mut self, action: NoticeAction) -> Task<Message> {
        self.path_edit = None;
        self.handle(match action {
            NoticeAction::Undo => Message::Undo,
            NoticeAction::Repair(object) => Message::Repair(object),
        })
    }

    pub(super) fn notice_expired(&mut self, id: u64) -> Task<Message> {
        if self.hover_target == Some(Hover::Toast) || self.operations_shown() {
            return expire(id);
        }
        self.notice = None;
        Task::none()
    }

    pub(super) fn undo_last(&mut self) -> Task<Message> {
        if self.notice.as_ref().is_some_and(|notice| notice.action == Some(NoticeAction::Undo)) {
            self.notice = None;
        }
        if let Some(undo) = self.last_undo.take() {
            return self.undo(undo);
        }
        Task::none()
    }

    pub(super) fn finish(&mut self, outcome: Outcome) -> Task<Message> {
        if outcome.clear_clipboard {
            self.clipboard = None;
            if let Some(link) = &self.dnd {
                link.send(dnd::Command::ClearSelection);
            }
        }
        let task = self.refresh_listing();
        let here: Vec<PathBuf> =
            outcome.select.into_iter().filter(|path| path.parent() == Some(self.current.as_path())).collect();
        if let Some(last) = here.last().cloned() {
            self.selection = here.into_iter().collect();
            self.place_cursor(last);
        }
        if let Some(text) = outcome.text {
            return Task::batch([task, self.notify(text, outcome.undo)]);
        }
        if outcome.undo.is_some() {
            self.last_undo = outcome.undo;
        }
        task
    }

    pub(super) fn notify(&mut self, text: String, undo: Option<Undo>) -> Task<Message> {
        let action = undo.is_some().then_some(NoticeAction::Undo);
        if undo.is_some() {
            self.last_undo = undo;
        }
        self.notify_with(text, action)
    }

    pub(super) fn notify_with(&mut self, text: String, action: Option<NoticeAction>) -> Task<Message> {
        self.notices += 1;
        let id = self.notices;
        self.notice = Some(Notice { id, text, action });
        expire(id)
    }

    fn undo(&mut self, undo: Undo) -> Task<Message> {
        let lang = self.lang;
        match undo {
            Undo::Restore(paths) => self.restore(paths),
            Undo::TrashCopies(paths) => self.trash_paths(paths),
            Undo::MoveBack(pairs) => run(move || {
                let error = pairs.iter().find_map(|(original, now)| {
                    if crate::fs::operations::occupied(original) {
                        Some(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "name taken"))
                    } else {
                        original
                            .parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .and_then(|()| crate::fs::operations::move_path(now, original))
                            .err()
                    }
                });
                Outcome { text: error.map(|err| i18n::io_error(&err, lang)), ..Outcome::default() }
            }),
            Undo::RenameMany(pairs) => run(move || {
                let back: Vec<(PathBuf, PathBuf)> = pairs.into_iter().map(|(original, now)| (now, original)).collect();
                let (done, failure) = rename::apply(&back);
                Outcome {
                    text: failure.map(|err| i18n::io_error(&err, lang)),
                    select: done.into_iter().map(|(_, original)| original).collect(),
                    ..Outcome::default()
                }
            }),
            Undo::Rename(now, original) => run(move || {
                let name = file_name(&original);
                Outcome {
                    text: rename_item(&now, &name).err().map(|err| i18n::io_error(&err, lang)),
                    ..Outcome::default()
                }
            }),
        }
    }
}

fn expire(id: u64) -> Task<Message> {
    Task::perform(blocking(|| std::thread::sleep(NOTICE_TIMEOUT)), move |_| Message::NoticeExpired(id))
}
