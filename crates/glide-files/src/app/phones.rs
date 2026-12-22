use std::path::PathBuf;

use iced::Task;

use super::{App, Message, Outcome, blocking, run};
use crate::fs::home_dir;
use crate::i18n::Key;

impl App {
    pub(super) fn open_phone(&mut self, id: &str) -> Task<Message> {
        let Some(phone) = self.phones.iter().find(|phone| phone.id == id).cloned() else {
            return Task::none();
        };
        if let Some(mount) = phone.mount.clone() {
            return self.navigate(mount);
        }
        if !self.busy.insert(phone.id.clone()) {
            return Task::none();
        }
        let lang = self.lang;
        let id = phone.id.clone();
        Task::perform(
            blocking(move || {
                crate::fs::mtp::open(&phone).map_err(|err| match err {
                    crate::fs::mtp::OpenError::NoTool => Key::NoMtpTool.text(lang).to_string(),
                    crate::fs::mtp::OpenError::Failed(detail) => {
                        format!("{}: {detail}. {}", Key::CantOpenPhone.text(lang), Key::PhoneHint.text(lang))
                    }
                })
            }),
            move |result| Message::PhoneOpened(id, result.unwrap_or_else(|| Err(String::new()))),
        )
    }

    pub(super) fn phone_opened(&mut self, id: &str, result: Result<PathBuf, String>) -> Task<Message> {
        self.busy.remove(id);
        let rescan = self.scan_phones();
        match result {
            Ok(path) => Task::batch([rescan, self.navigate(path)]),
            Err(text) if text.is_empty() => rescan,
            Err(text) => Task::batch([rescan, self.notify(text, None)]),
        }
    }

    pub(super) fn close_phone(&mut self, id: &str) -> Task<Message> {
        let Some(phone) = self.phones.iter().find(|phone| phone.id == id).cloned() else {
            return Task::none();
        };
        let leave = match (&phone.mount, home_dir()) {
            (Some(mount), Some(home)) if self.current.starts_with(mount) => self.navigate(home),
            _ => Task::none(),
        };
        let lang = self.lang;
        let closed = run(move || Outcome {
            text: crate::fs::mtp::close(&phone).err().map(|err| format!("{} {err}", Key::CantUnmount.text(lang))),
            ..Outcome::default()
        });
        Task::batch([leave, closed, self.scan_phones()])
    }

    pub(super) fn scan_phones(&mut self) -> Task<Message> {
        if self.disk_watch.phones {
            return Task::none();
        }
        self.disk_watch.phones = true;
        Task::perform(blocking(crate::fs::mtp::scan), |phones| Message::Phones(phones.unwrap_or_default()))
    }
}
