use std::path::PathBuf;

use iced::Task;

use super::{App, Dialog, Message};
use crate::fs::tags;
use crate::i18n::{self, Key};

impl App {
    pub(super) fn submit_tags(&mut self, paths: &[PathBuf], input: &str) -> Task<Message> {
        let words = tags::parse(input);
        let updates: Vec<(PathBuf, Vec<String>)> = paths
            .iter()
            .map(|path| {
                let mut kept: Vec<String> =
                    tags::read(path).into_iter().filter(|tag| tags::Color::of(tag).is_some()).collect();
                kept.extend(words.iter().cloned());
                (path.clone(), kept)
            })
            .collect();
        self.write_tags(updates.into_iter())
    }

    pub(super) fn edit_tags(&mut self) -> Task<Message> {
        let paths = self.selected();
        let words = self.selected_entries().next().map(|entry| tags::words(&entry.tags).join(", ")).unwrap_or_default();
        if !paths.is_empty() {
            return self.prompt(Dialog::Tags(paths), words, None);
        }
        Task::none()
    }

    pub(super) fn toggle_tag(&mut self, color: tags::Color) -> Task<Message> {
        let entries: Vec<(PathBuf, Vec<String>)> =
            self.selected_entries().map(|entry| (entry.path.clone(), entry.tags.clone())).collect();
        let on = !entries.iter().all(|(_, tags)| tags::colors(tags).contains(&color));
        self.write_tags(entries.into_iter().map(|(path, mut current)| {
            tags::set(&mut current, color.tag(), on);
            (path, current)
        }))
    }

    fn write_tags(&mut self, updates: impl Iterator<Item = (PathBuf, Vec<String>)>) -> Task<Message> {
        let mut failed = None;
        for (path, tags) in updates {
            if let Err(err) = tags::write(&path, &tags) {
                failed.get_or_insert(err);
            }
        }
        let refresh = self.refresh_listing();
        match failed {
            Some(err) if err.raw_os_error() == Some(libc::ENOTSUP) => {
                Task::batch([refresh, self.notify(Key::TagsUnsupported.text(self.lang).to_string(), None)])
            }
            Some(err) => Task::batch([refresh, self.notify(i18n::io_error(&err, self.lang), None)]),
            None => refresh,
        }
    }
}
