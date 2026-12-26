use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use glide_sdk::window::Action as WindowAction;
use iced::Task;
use iced::widget::operation;

use super::opening::new_window;
use super::{App, Field, Message, PATH_ID, blocking, file_name};
use crate::fs::{
    FileEntry, SortConfig, Trash, home_dir, path_from_arg, query_disk_space, read_directory, sort_entries,
};
use crate::i18n::{self, Key};

pub(super) const PRISTINE: Duration = Duration::from_secs(5);
const REFRESH_REST: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    Initial,
    Refresh,
    Push,
    Jump(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub(super) generation: u64,
    pub(super) revision: u64,
    pub(super) path: PathBuf,
    pub(super) arrival: Arrival,
    pub(super) sort: SortConfig,
    pub(super) select: Option<PathBuf>,
    pub(super) result: Result<(Vec<FileEntry>, Option<u64>), String>,
}

impl App {
    pub(super) fn go_up(&mut self) -> Task<Message> {
        if let Some(parent) = self.current.parent().filter(|_| !self.trash.is_files_dir(&self.current)) {
            let child = self.current.clone();
            return self.navigate_select(parent.to_path_buf(), Some(child));
        }
        Task::none()
    }

    pub(super) fn edit_path(&mut self) -> Task<Message> {
        self.menu = None;
        self.field = Some(Field::Path);
        self.path_edit = Some(self.current.display().to_string());
        Task::batch([operation::focus(PATH_ID), operation::select_all(PATH_ID)])
    }

    #[must_use]
    pub fn sidebar_active(&self) -> Option<&Path> {
        if self.search.is_some() {
            return None;
        }
        let phone =
            self.phones.iter().filter_map(|phone| phone.mount.as_deref()).find(|mount| self.current.starts_with(mount));
        Some(phone.unwrap_or(&self.current))
    }

    #[must_use]
    pub fn title(&self) -> String {
        if let Some(chooser) = &self.chooser {
            let title = chooser.request.title.trim();
            return if title.is_empty() { Key::ChooserTitle.text(self.lang).to_string() } else { title.to_string() };
        }
        format!("{} — {}", self.place_title(), Key::AppName.text(self.lang))
    }

    #[must_use]
    pub(crate) fn place_title(&self) -> String {
        match &self.search {
            Some(search) if !search.query.trim().is_empty() => {
                format!("{} «{}»", Key::Search.text(self.lang), search.query.trim())
            }
            _ => self.location_name(&self.current),
        }
    }

    #[must_use]
    pub fn location_name(&self, path: &Path) -> String {
        if let Some(volume) = self.volume_at(path) {
            return volume.name(self.lang);
        }
        if self.trash.is_files_dir(path) {
            return Key::Trash.text(self.lang).to_string();
        }
        self.places
            .iter()
            .chain(&self.drives)
            .find(|place| place.path == path)
            .map_or_else(|| file_name(path), |place| place.name.clone())
    }

    #[must_use]
    pub(crate) fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    #[must_use]
    pub(crate) fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    pub(super) fn list(&mut self, path: PathBuf, arrival: Arrival, select: Option<PathBuf>) -> Task<Message> {
        self.list_after(Duration::ZERO, path, arrival, select)
    }

    fn list_after(
        &mut self, rest: Duration, path: PathBuf, arrival: Arrival, select: Option<PathBuf>,
    ) -> Task<Message> {
        if arrival == Arrival::Refresh && self.navigating {
            self.refresh_pending = true;
            return Task::none();
        }
        self.refresh_pending = false;
        self.refreshing = arrival == Arrival::Refresh;
        if arrival != Arrival::Refresh {
            self.nav_generation += 1;
            self.navigating = true;
        }
        self.listing_revision += 1;
        let generation = self.nav_generation;
        let revision = self.listing_revision;
        let (hidden, sort, lang) = (self.show_hidden, self.sort, self.lang);
        let dir = path.clone();
        let merged = (path == self.trash.files()).then(|| (self.trash.clone(), self.mounts()));
        Task::perform(
            blocking(move || {
                std::thread::sleep(rest);
                let elsewhere: Vec<PathBuf> = merged
                    .map(|(trash, mounts)| {
                        let _ = trash.ensure();
                        trash.elsewhere(&mounts).iter().map(Trash::files).collect()
                    })
                    .unwrap_or_default();
                read_directory(&dir, hidden, sort)
                    .map(|mut entries| {
                        if !elsewhere.is_empty() {
                            for files in &elsewhere {
                                entries.extend(read_directory(files, hidden, sort).unwrap_or_default());
                            }
                            sort_entries(&mut entries, sort);
                        }
                        (entries, query_disk_space(&dir).map(|(free, _)| free))
                    })
                    .map_err(|err| i18n::io_error(&err, lang))
            }),
            move |result| {
                Message::Listed(Box::new(Listed {
                    generation,
                    revision,
                    path,
                    arrival,
                    sort,
                    select,
                    result: result.unwrap_or_else(|| Err(String::new())),
                }))
            },
        )
    }

    pub(super) fn arrive(&mut self, listed: Listed) -> Task<Message> {
        if listed.generation != self.nav_generation {
            return Task::none();
        }
        let refresh = listed.arrival == Arrival::Refresh;
        if refresh {
            if listed.revision != self.listing_revision {
                return Task::none();
            }
            self.refreshing = false;
            if self.navigating || listed.path != self.current || self.is_searching() {
                return Task::none();
            }
        } else {
            self.navigating = false;
        }
        let rest = if refresh { REFRESH_REST } else { Duration::ZERO };
        let (mut entries, free) = match listed.result {
            Ok(found) => found,
            Err(_) if refresh => return self.catch_up(rest),
            Err(text) => {
                if let Arrival::Jump(index) = listed.arrival {
                    self.history.remove(index);
                    if index <= self.history_index {
                        self.history_index = self.history_index.saturating_sub(1);
                    }
                }
                let refresh = self.catch_up(rest);
                return Task::batch([self.notify(text, None), refresh]);
            }
        };
        if listed.sort != self.sort {
            sort_entries(&mut entries, self.sort);
        }
        if refresh {
            let listed: HashSet<&Path> = entries.iter().map(|entry| entry.path.as_path()).collect();
            self.selection.retain(|selected| listed.contains(selected.as_path()));
        } else {
            self.enter(listed.path.clone());
        }
        match listed.arrival {
            Arrival::Push if self.history.get(self.history_index) == Some(&listed.path) => {}
            Arrival::Push => {
                self.history.truncate(self.history_index + 1);
                self.history.push(listed.path);
                self.history_index = self.history.len() - 1;
            }
            Arrival::Jump(index) => self.history_index = index,
            Arrival::Initial | Arrival::Refresh => {}
        }
        *self.entries = entries;
        self.filter_for_chooser();
        self.free_bytes = free;
        self.forget_vanished();
        if !refresh {
            let current = &self.current;
            self.thumbs.retain(|(path, _), _| path.parent() == Some(current.as_path()));
            self.thumbs_asked.clear();
            self.thumb_generation.fetch_add(1, Ordering::Relaxed);
        }
        let refresh = self.catch_up(rest);
        match listed.select.filter(|path| self.index_of(path).is_some()) {
            Some(path) => {
                self.select_only(path);
                let more: Vec<PathBuf> = std::mem::take(&mut self.reveal_more)
                    .into_iter()
                    .filter(|extra| self.index_of(extra).is_some())
                    .collect();
                self.selection.extend(more);
                Task::batch([self.reveal_cursor(), refresh])
            }
            None => refresh,
        }
    }

    pub(super) fn forget_vanished(&mut self) {
        if self.renaming.as_ref().is_some_and(|renaming| self.index_of(&renaming.path).is_none()) {
            self.renaming = None;
        }
        if self.cursor.as_deref().is_some_and(|cursor| self.index_of(cursor).is_none()) {
            self.cursor = None;
        }
        if self.anchor.as_deref().is_some_and(|anchor| self.index_of(anchor).is_none()) {
            self.anchor = None;
        }
    }

    #[must_use]
    pub fn watched(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.current.clone()];
        if self.current == self.trash.files() {
            dirs.extend(self.trash_elsewhere.iter().cloned());
        }
        dirs
    }

    pub(super) fn dir_changed(&mut self) -> Task<Message> {
        if let Some(waiting) = self.search_waits() {
            return waiting;
        }
        if self.refreshing {
            self.refresh_pending = true;
            return Task::none();
        }
        self.reload()
    }

    fn catch_up(&mut self, rest: Duration) -> Task<Message> {
        if std::mem::take(&mut self.refresh_pending) { self.reload_after(rest) } else { Task::none() }
    }

    pub(super) fn reload(&mut self) -> Task<Message> {
        self.reload_after(Duration::ZERO)
    }

    fn reload_after(&mut self, rest: Duration) -> Task<Message> {
        let survey = self.start_survey();
        if let Some(search) = &self.search
            && !search.query.trim().is_empty()
        {
            let query = search.query.clone();
            return Task::batch([survey, self.set_query(query)]);
        }
        Task::batch([survey, self.list_after(rest, self.current.clone(), Arrival::Refresh, None)])
    }

    pub(super) fn show(&mut self, path: PathBuf) -> Task<Message> {
        if self.is_searching() {
            return self.refresh_listing();
        }
        self.list(self.current.clone(), Arrival::Refresh, Some(path))
    }

    pub(super) fn refresh_listing(&mut self) -> Task<Message> {
        match self.search.as_ref().map(|search| search.query.clone()) {
            Some(query) if !query.trim().is_empty() => self.set_query(query),
            _ => self.reload(),
        }
    }

    pub(super) fn navigate(&mut self, path: PathBuf) -> Task<Message> {
        self.navigate_select(path, None)
    }

    fn navigate_select(&mut self, path: PathBuf, select: Option<PathBuf>) -> Task<Message> {
        if path != self.trash.files() && !path.is_dir() {
            if self.chooser.is_some() {
                return self.chooser_pick(path);
            }
            return self.open_files(vec![path]);
        }
        if path == self.current && self.search.is_none() {
            return Task::none();
        }
        self.list(path, Arrival::Push, select)
    }

    pub(super) fn jump(&mut self, index: usize) -> Task<Message> {
        let target = self.history[index].clone();
        let select = Some(self.current.clone()).filter(|previous| previous.parent() == Some(target.as_path()));
        self.list(target, Arrival::Jump(index), select)
    }

    pub(super) fn enter(&mut self, path: PathBuf) {
        self.selection.clear();
        self.current = path;
        self.anchor = None;
        self.cursor = None;
        self.last_click = None;
        self.pending_select = None;
        self.band = None;
        self.search = None;
        self.search_generation.fetch_add(1, Ordering::Relaxed);
        self.path_edit = None;
        self.renaming = None;
        self.menu = None;
        if !self.in_conflict() {
            self.modal = None;
        }
        self.scroll_y = 0.0;
        self.motion.clear_hover(Instant::now());
    }

    pub(super) fn submit_path(&mut self) -> Task<Message> {
        let Some(text) = self.path_edit.clone() else {
            return Task::none();
        };
        let target = expand_path(&text, &self.current);
        if target.is_dir() {
            self.path_edit = None;
            return self.navigate(target);
        }
        if target.exists()
            && let Some(parent) = target.parent()
        {
            self.path_edit = None;
            let parent = parent.to_path_buf();
            if parent == self.current {
                return self.list(parent, Arrival::Refresh, Some(target));
            }
            return self.navigate_select(parent, Some(target));
        }
        self.notify(Key::PathNotFound.text(self.lang).to_string(), None)
    }

    pub(super) fn serve(&mut self, request: crate::service::Request) -> Task<Message> {
        use crate::service::Request;
        let here = matches!(request, Request::Properties(..)) || self.takes_requests_here(Instant::now());
        self.pristine = None;
        let (first, token) = match &request {
            Request::Open(path, token) | Request::Properties(path, token) => (Some(path), token),
            Request::Reveal(paths, token) => (paths.first(), token),
        };
        let Some(first) = first.cloned() else {
            return Task::none();
        };
        let token = (!token.is_empty()).then(|| token.clone());
        if !here {
            return new_window(first, token, self.lang);
        }
        if let (Some(handles), Some(token)) = (self.handles, token) {
            let _ = std::thread::Builder::new().name("glide-files-activate".into()).spawn(move || {
                let _ = glide_app::activation::activate(handles, &token);
            });
        }
        let focus = Task::done(Message::Window(WindowAction::Activate));
        let task = match request {
            Request::Open(path, _) if path.is_dir() => self.navigate(path),
            Request::Open(path, _) => self.reveal(vec![path]),
            Request::Reveal(paths, _) => self.reveal(paths),
            Request::Properties(path, _) => {
                self.modal = None;
                self.properties_of(path)
            }
        };
        Task::batch([task, focus])
    }

    pub(super) fn reveal(&mut self, mut paths: Vec<PathBuf>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        let first = paths.remove(0);
        let Some(parent) = first.parent().map(Path::to_path_buf) else {
            return Task::none();
        };
        self.reveal_more = paths;
        if parent == self.current && self.search.is_none() {
            return self.list(parent, Arrival::Refresh, Some(first));
        }
        self.list(parent, Arrival::Push, Some(first))
    }

    #[must_use]
    pub fn takes_requests_here(&self, now: Instant) -> bool {
        self.history.len() == 1 && self.pristine.is_some_and(|started| now.duration_since(started) < PRISTINE)
    }
}

pub(super) fn requested_location() -> Option<PathBuf> {
    match crate::chooser::request() {
        Some(request) => request.current_folder.clone(),
        None => std::env::args().nth(1).and_then(|arg| path_from_arg(&arg)),
    }
}

pub(super) fn start_location(requested: Option<PathBuf>) -> (PathBuf, Option<PathBuf>) {
    let fallback = home_dir().unwrap_or_else(|| PathBuf::from("/"));
    match requested {
        Some(path) if path.is_dir() => (path, None),
        Some(path) if path.exists() => (path.parent().map_or(fallback, Path::to_path_buf), Some(path)),
        _ => (fallback, None),
    }
}

#[must_use]
pub fn expand_path(input: &str, base: &Path) -> PathBuf {
    let trimmed = input.trim();
    let typed = match (trimmed.strip_prefix('~'), home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ if trimmed.contains("://") => path_from_arg(trimmed).unwrap_or_else(|| PathBuf::from(trimmed)),
        _ => base.join(trimmed),
    };
    let mut normal = PathBuf::new();
    for part in typed.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}
