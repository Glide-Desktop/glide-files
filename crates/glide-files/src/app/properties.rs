use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use iced::Task;

use super::{App, Dialog, Message, Modal, blocking};
use crate::fs::FileEntry;
use crate::i18n;

#[derive(Debug, Clone, PartialEq)]
pub struct Properties {
    pub entry: FileEntry,
    pub created: Option<SystemTime>,
    pub target: Option<PathBuf>,
    pub contents: Option<usize>,
    pub original: Option<PathBuf>,
    pub total: Option<(u64, usize)>,
    pub error: Option<String>,
    pub tab: PropertiesTab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PropertiesTab {
    #[default]
    General,
    Permissions,
}

impl App {
    pub(super) fn toggle_executable(&mut self) {
        if let Some(mode) = self.properties_mut().map(|properties| properties.entry.mode) {
            let granted = if mode & 0o111 == 0 { (mode & 0o444) >> 2 | 0o100 } else { 0 };
            self.toggle_permission((mode & 0o111) ^ granted);
        }
    }

    pub(super) fn properties(&mut self) -> Task<Message> {
        let target = if self.selection.is_empty() { Some(self.current.clone()) } else { self.primary() };
        match target {
            Some(path) => self.properties_of(path),
            None => Task::none(),
        }
    }

    pub(super) fn properties_of(&mut self, path: PathBuf) -> Task<Message> {
        let Some(entry) = FileEntry::from_path(path) else {
            return Task::none();
        };
        let meta = std::fs::symlink_metadata(&entry.path).ok();
        let properties = Properties {
            created: std::fs::metadata(&entry.path).ok().and_then(|meta| meta.created().ok()),
            target: meta
                .filter(|meta| meta.file_type().is_symlink())
                .and_then(|_| std::fs::read_link(&entry.path).ok()),
            contents: None,
            original: self.trash.original_path(&entry.path),
            total: None,
            error: None,
            tab: PropertiesTab::General,
            entry,
        };
        let counting = properties.entry.is_dir.then(|| {
            let dir = properties.entry.path.clone();
            Task::perform(
                blocking(move || {
                    let contents = std::fs::read_dir(&dir).map(Iterator::count).ok();
                    (dir, contents)
                }),
                |result| {
                    let (dir, contents) = result.unwrap_or_default();
                    Message::FolderContents(dir, contents)
                },
            )
        });
        self.sizing.store(true, Ordering::Relaxed);
        self.sizing = Arc::new(AtomicBool::new(false));
        let sizing = properties.entry.is_dir.then(|| {
            let dir = properties.entry.path.clone();
            let closed = Arc::clone(&self.sizing);
            Task::perform(
                blocking(move || {
                    let total = crate::fs::jobs::tree_size_until(&dir, &closed);
                    (!closed.load(Ordering::Relaxed)).then_some((dir, total))
                }),
                |result| match result.flatten() {
                    Some((dir, total)) => Message::FolderSize(dir, total),
                    None => Message::FolderSize(PathBuf::new(), (0, 0)),
                },
            )
        });
        let shown = self.prompt(Dialog::Properties(Box::new(properties)), String::new(), None);
        Task::batch([shown, counting.unwrap_or_else(Task::none), sizing.unwrap_or_else(Task::none)])
    }

    pub(super) fn properties_mut(&mut self) -> Option<&mut Properties> {
        match &mut self.modal {
            Some(Modal { dialog: Dialog::Properties(properties), .. }) => Some(properties),
            _ => None,
        }
    }

    pub(super) fn toggle_permission(&mut self, bit: u32) {
        use std::os::unix::fs::PermissionsExt;
        let lang = self.lang;
        let Some(properties) = self.properties_mut() else {
            return;
        };
        let mode = properties.entry.mode ^ bit;
        let path = properties.entry.path.clone();
        match std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o7777)) {
            Ok(()) => {
                properties.entry.mode = mode;
                properties.error = None;
            }
            Err(err) => properties.error = Some(i18n::io_error(&err, lang)),
        }
    }
}
