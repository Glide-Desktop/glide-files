use std::path::{Path, PathBuf};

use iced::Task;

use super::{App, DropAction, Hover, Message};
use crate::fs::{Place, bookmarks_file, load_bookmarks, path_from_arg};
use crate::i18n;
use crate::widgets;

impl App {
    pub(super) fn bookmark_here(&mut self) -> Task<Message> {
        if widgets::menu::bookmarkable(self, &self.current) {
            return self.handle(Message::AddBookmark(self.current.clone()));
        }
        Task::none()
    }

    pub(super) fn fresh_bookmarks(&self) -> Vec<Place> {
        load_bookmarks().into_iter().filter(|mark| !self.places.iter().any(|place| place.path == mark.path)).collect()
    }

    pub fn shown_bookmarks(&self) -> impl Iterator<Item = &Place> {
        self.bookmarks.iter().filter(|mark| !self.bookmarks_gone.contains(&mark.path) && !self.is_device(&mark.path))
    }

    #[must_use]
    pub(crate) fn is_bookmarked(&self, path: &Path) -> bool {
        self.bookmarks.iter().any(|mark| mark.path == path)
    }

    #[must_use]
    pub fn is_bookmark_pressed(&self, path: &Path) -> bool {
        self.bookmark_drag.as_deref() == Some(path)
    }

    #[must_use]
    pub(crate) fn is_bookmark_target(&self, path: &Path) -> bool {
        self.bookmark_drag.as_deref().is_some_and(|dragged| dragged != path)
            && self.hover_target.as_ref() == Some(&Hover::Place(path.to_path_buf()))
            && self.is_bookmarked(path)
    }

    #[must_use]
    pub(crate) fn bookmark_drop_offered(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.folders && drag.paths.iter().any(|path| !self.is_bookmarked(path)))
    }

    #[must_use]
    pub(crate) fn bookmark_drop_active(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.action == DropAction::Bookmark)
    }

    pub(super) fn bookmark_released(&mut self, dragged: PathBuf) -> Task<Message> {
        match self.hover_target.clone() {
            Some(Hover::Place(target)) if target != dragged && self.is_bookmarked(&target) => {
                self.edit_bookmarks(|lines| {
                    let Some(from) = lines.iter().position(|line| marks(line, &dragged)) else {
                        return;
                    };
                    let Some(to) = lines.iter().position(|line| marks(line, &target)) else {
                        return;
                    };
                    let moved = lines.remove(from);
                    lines.insert(to, moved);
                })
            }
            Some(Hover::Place(target)) if target == dragged => self.navigate(dragged),
            _ => Task::none(),
        }
    }

    pub(super) fn edit_bookmarks(&mut self, edit: impl FnOnce(&mut Vec<String>)) -> Task<Message> {
        let Some(file) = bookmarks_file() else {
            return Task::none();
        };
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return self.notify(i18n::io_error(&err, self.lang), None),
        };
        let mut lines: Vec<String> = text.lines().filter(|line| !line.trim().is_empty()).map(str::to_string).collect();
        edit(&mut lines);
        let mut content = lines.join("\n");
        content.push('\n');
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| glide_config::write_atomic(&file, content.as_bytes(), 0o644));
        self.bookmarks = self.fresh_bookmarks();
        match written {
            Ok(()) => Task::none(),
            Err(err) => self.notify(i18n::io_error(&err, self.lang), None),
        }
    }
}

pub(super) fn marks(line: &str, path: &Path) -> bool {
    path_from_arg(line.split(' ').next().unwrap_or_default()).as_deref() == Some(path)
}
