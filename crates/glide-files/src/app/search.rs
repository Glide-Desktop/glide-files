use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use iced::Task;
use iced::widget::operation;

use super::{App, Field, Message, SEARCH_ID, blocking};
use crate::fs::{FileEntry, home_dir, search_recursive, sort_entries};

const SEARCH_LIMIT: usize = 500;
const SEARCH_REST: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Search {
    pub query: String,
    pub pending: bool,
}

impl App {
    pub(super) fn search_found(&mut self, mut found: Vec<FileEntry>) -> Task<Message> {
        sort_entries(&mut found, self.sort);
        *self.entries = found;
        self.filter_for_chooser();
        let listed: HashSet<&Path> = self.entries.iter().map(|entry| entry.path.as_path()).collect();
        self.selection.retain(|selected| listed.contains(selected.as_path()));
        self.forget_vanished();
        if let Some(search) = &mut self.search {
            search.pending = false;
        }
        self.searched_at = Some(Instant::now());
        if self.refresh_pending { search_later(SEARCH_REST) } else { Task::none() }
    }

    pub(super) fn search_waits(&mut self) -> Option<Task<Message>> {
        let pending = self.search.as_ref().filter(|_| self.is_searching())?.pending;
        let rest = self.searched_at.map_or(Duration::ZERO, |at| SEARCH_REST.saturating_sub(at.elapsed()));
        if !pending && rest.is_zero() {
            self.refresh_pending = false;
            return None;
        }
        let known = std::mem::replace(&mut self.refresh_pending, true);
        Some(if pending || known { Task::none() } else { search_later(rest) })
    }

    #[must_use]
    pub(crate) fn is_searching(&self) -> bool {
        self.search.as_ref().is_some_and(|search| !search.query.trim().is_empty())
    }

    pub(super) fn open_search(&mut self, query: String) -> Task<Message> {
        self.menu = None;
        self.path_edit = None;
        self.field = Some(Field::Search);
        Task::batch([self.set_query(query), operation::focus(SEARCH_ID), operation::move_cursor_to_end(SEARCH_ID)])
    }

    pub(super) fn close_search(&mut self) -> Task<Message> {
        self.search = None;
        if self.field == Some(Field::Search) {
            self.field = None;
        }
        self.search_generation.fetch_add(1, Ordering::Relaxed);
        self.reload()
    }

    pub(super) fn search_home(&mut self) -> Task<Message> {
        let query = self.search.as_ref().map(|search| search.query.clone()).unwrap_or_default();
        let Some(home) = home_dir().filter(|home| *home != self.current && !query.trim().is_empty()) else {
            return Task::none();
        };
        self.nav_generation += 1;
        self.navigating = false;
        self.refreshing = false;
        self.refresh_pending = false;
        self.enter(home.clone());
        self.history.truncate(self.history_index + 1);
        self.history.push(home);
        self.history_index = self.history.len() - 1;
        self.entries.clear();
        self.free_bytes = None;
        self.set_query(query)
    }

    pub(super) fn set_query(&mut self, query: String) -> Task<Message> {
        let generation = self.search_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let trimmed = query.trim().to_string();
        if query.is_empty() {
            return self.close_search();
        }
        let search = self.search.get_or_insert_default();
        search.query = query;
        search.pending = !trimmed.is_empty();
        if trimmed.is_empty() {
            return self.reload();
        }
        let root = self.current.clone();
        let hidden = self.show_hidden;
        let latest = Arc::clone(&self.search_generation);
        Task::perform(
            blocking(move || {
                let cancelled = || latest.load(Ordering::Relaxed) != generation;
                search_recursive(&root, &trimmed, hidden, SEARCH_LIMIT, &cancelled)
            }),
            move |found| Message::SearchResults(generation, found.unwrap_or_default()),
        )
    }
}

fn search_later(rest: Duration) -> Task<Message> {
    Task::perform(blocking(move || std::thread::sleep(rest)), |_| Message::DirChanged)
}
