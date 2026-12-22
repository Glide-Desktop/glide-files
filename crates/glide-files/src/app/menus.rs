use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::widget::Id;
use iced::{Point, Task};

use super::opening::SNIFF_LIMIT;
use super::{App, Message, Step, blocking};
use crate::fs::archive;
use crate::fs::run::{self, Runnable};
use crate::fs::{Offer, Run, Target, templates_dir, templates_in};
use crate::widgets;

const SUBMENU_GRACE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuKind {
    Selection,
    Background,
    Options,
    Location(PathBuf),
    Volume(String),
    Templates,
    Tags,
    Columns,
    OpenWith,
    More,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub kind: MenuKind,
    pub at: Point,
    pub offers: Vec<Offer>,
    pub open_with: bool,
    pub runnable: Option<Runnable>,
    pub highlight: Option<usize>,
    pub child: Option<(usize, Box<Menu>)>,
}

impl Menu {
    #[must_use]
    pub fn new(kind: MenuKind, at: Point) -> Self {
        Self { kind, at, offers: Vec::new(), open_with: false, runnable: None, highlight: None, child: None }
    }

    #[must_use]
    pub fn sub(&self) -> Option<&Menu> {
        self.child.as_ref().map(|(_, child)| child.as_ref())
    }
}

impl App {
    pub(super) fn menu_chosen(&mut self, message: Message) -> Task<Message> {
        if let Message::SubMenu(kind) = message {
            return self.open_submenu(kind, false);
        }
        self.menu = None;
        self.path_edit = None;
        self.handle(message)
    }

    pub(super) fn open_menu(&mut self, at: Point) -> Task<Message> {
        if let Some(kind) = self.menu_target.take() {
            if kind == MenuKind::Background {
                self.selection.clear();
            }
            let chosen = kind == MenuKind::Selection && !self.in_trash();
            let open_with = chosen && self.selected_entries().next().is_some();
            self.menu_at = at;
            self.menu = Some(Menu { open_with, ..Menu::new(kind, at) });
            if chosen {
                return self.menu_details();
            }
        }
        Task::none()
    }

    pub(super) fn fill_menu(&mut self, selected: &[PathBuf], offers: Vec<Offer>, runnable: Option<Runnable>) {
        let current = selected == self.selected();
        if let Some(menu) = self.menu.as_mut().filter(|menu| current && menu.kind == MenuKind::Selection) {
            menu.offers = offers;
            menu.runnable = runnable;
        }
    }

    pub(super) fn toggle_options(&mut self) {
        self.menu_at = widgets::menu::options_at(self.window.size);
        self.menu = match &self.menu {
            Some(Menu { kind: MenuKind::Options, .. }) => None,
            _ => Some(Menu::new(MenuKind::Options, self.menu_at)),
        };
    }

    pub(super) fn menu_stepped(&mut self, message: Message) -> Task<Message> {
        let open = self.menu.take();
        let task = self.handle(message);
        if self.menu.is_none() {
            self.menu = open;
        }
        task
    }

    pub(super) fn submenu_hover(&mut self, index: usize, inside: bool) {
        self.submenu_closing = None;
        let enabled = self.menu.as_ref().and_then(Menu::sub).is_some_and(|child| {
            widgets::menu::entries(self, child).get(index).is_some_and(glide_sdk::menu::Item::actionable)
        });
        if let Some((_, child)) = self.menu.as_mut().and_then(|menu| menu.child.as_mut()) {
            if inside && enabled {
                child.highlight = Some(index);
            } else if !inside && child.highlight == Some(index) {
                child.highlight = None;
            }
        }
    }

    pub(super) fn submenu_expired(&mut self, generation: u64) {
        if self.submenu_closing == Some(generation) {
            self.submenu_closing = None;
            if let Some(menu) = &mut self.menu {
                menu.child = None;
            }
        }
    }

    pub(super) fn key_menu(&mut self) -> Task<Message> {
        self.menu_target =
            Some(if self.selected_entries().next().is_none() { MenuKind::Background } else { MenuKind::Selection });
        let task = self.handle(Message::ContextMenu(self.cursor_point()));
        self.highlight_first();
        task
    }

    fn highlight_first(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        let first = widgets::menu::next_highlight(&widgets::menu::entries(self, menu), None, Step::First);
        if let Some(menu) = &mut self.menu {
            menu.highlight = first;
        }
    }

    // sniffing and probing read the files, which can hang on FUSE/MTP/SSHFS, so it runs off the UI thread
    fn menu_details(&self) -> Task<Message> {
        let extensions = Arc::clone(&self.extensions);
        let picked: Vec<(PathBuf, bool)> =
            self.selected_entries().map(|entry| (entry.path.clone(), entry.is_dir)).collect();
        let sniff = self.selection.len() <= SNIFF_LIMIT;
        let selected = self.selected();
        let details = move || {
            let targets: Vec<Target> = picked
                .iter()
                .map(
                    |(path, is_dir)| {
                        if sniff { extensions.target(path, *is_dir) } else { extensions.target_named(path, *is_dir) }
                    },
                )
                .collect();
            let mut offers = extensions.offers(&targets);
            offers.retain(|offer| !(archive::available() && matches!(offer.run, Run::Tap { .. })));
            let runnable = match picked.as_slice() {
                [(path, false)] => run::probe(path),
                _ => None,
            };
            (offers, runnable)
        };
        Task::perform(blocking(details), move |details| {
            let (offers, runnable) = details.unwrap_or_default();
            Message::MenuDetails(selected, offers, runnable)
        })
    }

    pub(super) fn open_submenu(&mut self, kind: MenuKind, keyboard: bool) -> Task<Message> {
        let Some(menu) = &self.menu else {
            return Task::none();
        };
        self.submenu_closing = None;
        let open = menu.sub().is_some_and(|child| child.kind == kind);
        let wanted = Message::SubMenu(kind.clone());
        let row = widgets::menu::entries(self, menu).iter().position(|entry| entry.message() == Some(&wanted));
        let Some(row) = row.filter(|_| !open || keyboard) else {
            return Task::none();
        };
        if kind == MenuKind::Templates {
            self.templates = templates_dir().map(|dir| templates_in(&dir)).unwrap_or_default();
        }
        let offers = match kind {
            MenuKind::OpenWith => self.open_with_offers(&self.targets()),
            MenuKind::More => menu.offers.clone(),
            _ => Vec::new(),
        };
        let mut child = Menu { offers, ..Menu::new(kind, Point::ORIGIN) };
        if keyboard {
            child.highlight = widgets::menu::next_highlight(&widgets::menu::entries(self, &child), None, Step::First);
        }
        if let Some(menu) = &mut self.menu {
            menu.highlight = Some(row);
            menu.child = Some((row, Box::new(child)));
        }
        Task::none()
    }

    pub(super) fn menu_hover(&mut self, index: usize, inside: bool) -> Task<Message> {
        let Some(menu) = &self.menu else {
            return Task::none();
        };
        let entries = widgets::menu::entries(self, menu);
        let enabled = entries.get(index).is_some_and(glide_sdk::menu::Item::actionable);
        let opens = match entries.get(index).and_then(glide_sdk::menu::Item::message) {
            Some(Message::SubMenu(kind)) if inside && enabled => Some(kind.clone()),
            _ => None,
        };
        let leaves = inside && enabled && menu.child.as_ref().is_some_and(|(row, _)| *row != index);
        if let Some(menu) = &mut self.menu {
            if inside && enabled {
                menu.highlight = Some(index);
            } else if !inside && menu.highlight == Some(index) && menu.child.is_none() {
                menu.highlight = None;
            }
        }
        if let Some(kind) = opens {
            return self.open_submenu(kind, false);
        }
        if !leaves {
            return Task::none();
        }
        self.submenu_generation += 1;
        let generation = self.submenu_generation;
        self.submenu_closing = Some(generation);
        Task::perform(blocking(|| std::thread::sleep(SUBMENU_GRACE)), move |_| Message::SubMenuExpired(generation))
    }

    pub(super) fn close_submenu(&mut self) -> bool {
        self.submenu_closing = None;
        self.menu.as_mut().and_then(|menu| menu.child.take()).is_some()
    }

    fn step_submenu(&mut self, step: Step) -> Task<Message> {
        if step == Step::Left {
            self.close_submenu();
            return Task::none();
        }
        let Some(child) = self.menu.as_ref().and_then(Menu::sub) else {
            return Task::none();
        };
        let entries = widgets::menu::entries(self, child);
        let next = widgets::menu::next_highlight(&entries, child.highlight, step);
        if let Some((_, child)) = self.menu.as_mut().and_then(|menu| menu.child.as_mut()) {
            child.highlight = next;
        }
        next.map_or_else(Task::none, |index| {
            let (top, bottom) = widgets::menu::span(&entries, index);
            glide_sdk::widget::reveal(Id::new(glide_sdk::menu::SUB_SCROLL), top, bottom)
        })
    }

    pub(super) fn step_menu(&mut self, step: Step) -> Task<Message> {
        if self.menu.as_ref().is_some_and(|menu| menu.child.is_some()) {
            return self.step_submenu(step);
        }
        let Some(menu) = &self.menu else {
            return Task::none();
        };
        let entries = widgets::menu::entries(self, menu);
        if let Some(glide_sdk::menu::Item::Stepper { less, more, .. }) =
            menu.highlight.and_then(|index| entries.get(index))
            && matches!(step, Step::Left | Step::Right)
        {
            let picked = if step == Step::Right { more.clone() } else { less.clone() };
            return picked.map_or_else(Task::none, |message| self.handle(Message::MenuStay(Box::new(message))));
        }
        if step == Step::Right {
            let opens = menu.highlight.and_then(|index| entries.get(index)).is_some_and(widgets::menu::Entry::opens);
            return if opens { self.activate_menu() } else { Task::none() };
        }
        let next = widgets::menu::next_highlight(&entries, menu.highlight, step);
        if let Some(menu) = &mut self.menu {
            menu.highlight = next;
        }
        match next {
            Some(index) => {
                let (top, bottom) = widgets::menu::span(&entries, index);
                glide_sdk::widget::reveal(Id::new(glide_sdk::menu::SCROLL), top, bottom)
            }
            None => Task::none(),
        }
    }

    pub(super) fn activate_menu(&mut self) -> Task<Message> {
        let Some(root) = &self.menu else {
            return Task::none();
        };
        let menu = root.sub().unwrap_or(root);
        let highlighted = menu.highlight.and_then(|index| widgets::menu::entries(self, menu).into_iter().nth(index));
        if matches!(highlighted, Some(glide_sdk::menu::Item::Stepper { .. })) {
            return Task::none();
        }
        let chosen = highlighted.and_then(|entry| entry.message().cloned());
        let Some(message) = chosen else {
            self.menu = None;
            return Task::none();
        };
        if let Message::SubMenu(kind) = message {
            return self.open_submenu(kind, true);
        }
        let task = self.handle(Message::Menu(Box::new(message)));
        self.highlight_first();
        task
    }
}
