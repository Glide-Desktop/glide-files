use std::io;
use std::path::PathBuf;
use std::time::Duration;

use iced::Task;

use super::{App, Hover, Message, Outcome, blocking, file_name, run};
use crate::dnd;
use crate::fs::operations::{move_path, occupied};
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
            *self.selection = here.into_iter().collect();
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
                let (left, error) = move_back(pairs);
                Outcome {
                    text: error.map(|err| i18n::io_error(&err, lang)),
                    undo: (!left.is_empty()).then_some(Undo::MoveBack(left)),
                    ..Outcome::default()
                }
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

fn move_back(pairs: Vec<(PathBuf, PathBuf)>) -> (Vec<(PathBuf, PathBuf)>, Option<io::Error>) {
    let mut left = Vec::new();
    let mut error = None;
    for (original, now) in pairs {
        let moved = if occupied(&original) {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, "name taken"))
        } else {
            original.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| move_path(&now, &original))
        };
        if let Err(err) = moved {
            error.get_or_insert(err);
            if occupied(&now) {
                left.push((original, now));
            }
        }
    }
    (left, error)
}

fn expire(id: u64) -> Task<Message> {
    Task::perform(blocking(|| std::thread::sleep(NOTICE_TIMEOUT)), move |_| Message::NoticeExpired(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_a_move_returns_every_file_it_can_and_keeps_the_rest_for_another_try() {
        let root = std::env::temp_dir().join(format!("glide-move-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("from")).expect("from");
        std::fs::create_dir_all(root.join("to")).expect("to");
        let pair = |name: &str| (root.join("from").join(name), root.join("to").join(name));
        for name in ["a", "b", "c"] {
            std::fs::write(pair(name).1, name).expect("moved file");
        }
        std::fs::write(pair("b").0, "newer").expect("a new file under the old name");
        let (left, error) = move_back(vec![pair("a"), pair("b"), pair("gone"), pair("c")]);
        assert_eq!(left, vec![pair("b")], "a file that is no longer there cannot be tried again");
        assert_eq!(error.map(|err| err.kind()), Some(io::ErrorKind::AlreadyExists), "the first error is told");
        let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
        assert_eq!((read(pair("a").0), read(pair("c").0)), (String::from("a"), String::from("c")));
        assert_eq!((read(pair("b").0), read(pair("b").1)), (String::from("newer"), String::from("b")));

        std::fs::remove_file(pair("b").0).expect("out of the way");
        let (left, error) = move_back(left);
        assert!(left.is_empty() && error.is_none());
        assert_eq!(read(pair("b").0), "b");
        let _ = std::fs::remove_dir_all(root);
    }
}
