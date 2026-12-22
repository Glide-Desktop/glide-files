use std::path::PathBuf;

use iced::Task;

use super::{App, Arrival, Message};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    history: Vec<PathBuf>,
    history_index: usize,
    focus: Option<PathBuf>,
}

impl Tab {
    pub(super) fn at(id: u64, path: PathBuf) -> Self {
        Self { id, history: vec![path.clone()], path, history_index: 0, focus: None }
    }
}

impl App {
    pub(super) fn cycle_tab(&mut self, forward: bool) -> Task<Message> {
        let count = self.tabs.len();
        let step = if forward { 1 } else { count - 1 };
        self.select_tab((self.active_tab + step) % count)
    }

    pub(super) fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() && from != to {
            let active = self.tabs[self.active_tab].id;
            let moved = self.tabs.remove(from);
            self.tabs.insert(to, moved);
            self.active_tab = self.tabs.iter().position(|tab| tab.id == active).unwrap_or(0);
        }
    }

    #[must_use]
    pub fn tabs_shown(&self) -> bool {
        self.tabs.len() > 1 && self.chooser.is_none()
    }

    #[must_use]
    pub const fn hovered_tab(&self) -> Option<usize> {
        self.tab_hover
    }

    #[must_use]
    pub fn tab_title(&self, index: usize) -> String {
        match self.tabs.get(index) {
            Some(_) if index == self.active_tab => self.place_title(),
            Some(tab) => self.location_name(&tab.path),
            None => String::new(),
        }
    }

    fn park(&mut self) {
        let focus = self.cursor.clone().or_else(|| self.selected().into_iter().next());
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.path.clone_from(&self.current);
            tab.history.clone_from(&self.history);
            tab.history_index = self.history_index;
            tab.focus = focus;
        }
    }

    fn unpark(&mut self, index: usize) -> Task<Message> {
        let Some(tab) = self.tabs.get(index).cloned() else {
            return Task::none();
        };
        self.active_tab = index;
        self.history = tab.history;
        self.history_index = tab.history_index.min(self.history.len().saturating_sub(1));
        self.entries.clear();
        self.free_bytes = None;
        self.enter(tab.path.clone());
        self.list(tab.path, Arrival::Initial, tab.focus)
    }

    pub(super) fn new_tab(&mut self, dir: PathBuf) -> Task<Message> {
        self.park();
        self.next_tab += 1;
        let index = (self.active_tab + 1).min(self.tabs.len());
        self.tabs.insert(index, Tab::at(self.next_tab, dir));
        self.unpark(index)
    }

    pub(super) fn select_tab(&mut self, index: usize) -> Task<Message> {
        if index == self.active_tab || index >= self.tabs.len() {
            return Task::none();
        }
        self.park();
        self.unpark(index)
    }

    pub(super) fn close_tab(&mut self, index: usize) -> Task<Message> {
        if index >= self.tabs.len() {
            return Task::none();
        }
        if self.tabs.len() == 1 {
            return self.handle(Message::Quit);
        }
        self.tab_hover = None;
        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
            return Task::none();
        }
        if index > self.active_tab {
            return Task::none();
        }
        self.unpark(index.min(self.tabs.len() - 1))
    }
}
