use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::widget::Id;
use iced::{Point, Size, Task};

use super::dragging::{DRAG_THRESHOLD, DragArm};
use super::{App, FILES_ID, MenuKind, Message, Modal, ViewMode, file_name};
use crate::fs::FileEntry;
use crate::i18n::Key;
use crate::widgets::{self, content};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const KEY_MENU_INSET: f32 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Band {
    start: Option<Point>,
    end: Point,
    base: HashSet<PathBuf>,
}

#[derive(Debug, Default)]
pub(super) struct Picked {
    of: Option<(u64, u64)>,
    rows: Arc<[usize]>,
}

impl App {
    pub(super) fn press_secondary(&mut self, path: PathBuf) {
        if !self.selection.contains(&path) {
            self.select_only(path);
        }
        self.menu_target = Some(MenuKind::Selection);
    }

    pub(super) fn press_background(&mut self) {
        self.menu = None;
        self.path_edit = None;
        if !self.modifiers.command() && !self.modifiers.shift() {
            self.selection.clear();
        }
        self.band = Some(Band { start: None, end: Point::ORIGIN, base: self.selection.clone() });
    }

    pub(super) fn select_all(&mut self) {
        *self.selection = self.entries.iter().map(|e| e.path.clone()).collect();
        self.anchor = self.entries.first().map(|entry| entry.path.clone());
        self.cursor = self.entries.last().map(|entry| entry.path.clone());
    }

    pub(super) fn invert_selection(&mut self) {
        let inverted: HashSet<PathBuf> = self
            .entries
            .iter()
            .filter(|entry| !self.selection.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect();
        *self.selection = inverted;
        let edge = |entry: &&FileEntry| self.selection.contains(&entry.path);
        self.anchor = self.entries.iter().find(edge).map(|entry| entry.path.clone());
        self.cursor = self.entries.iter().rev().find(edge).map(|entry| entry.path.clone());
    }

    #[must_use]
    pub fn selected(&self) -> Vec<PathBuf> {
        self.selected_entries().map(|entry| entry.path.clone()).collect()
    }

    pub(crate) fn selected_entries(&self) -> impl Iterator<Item = &FileEntry> {
        let picked = self.picked();
        (0..picked.len()).map(move |at| &self.entries[picked[at]])
    }

    pub(super) fn picked(&self) -> Arc<[usize]> {
        let now = Some((self.selection.revision(), self.entries.revision()));
        let mut known = self.picked.borrow_mut();
        if known.of != now {
            let chosen = |(_, entry): &(usize, &FileEntry)| self.selection.contains(&entry.path);
            known.rows = self.entries.iter().enumerate().filter(chosen).map(|(row, _)| row).collect();
            known.of = now;
        }
        Arc::clone(&known.rows)
    }

    pub(super) fn primary(&self) -> Option<PathBuf> {
        self.cursor
            .clone()
            .filter(|cursor| self.selection.contains(cursor))
            .or_else(|| self.selected_entries().next().map(|entry| entry.path.clone()))
    }

    #[must_use]
    pub fn cursor(&self) -> Option<&Path> {
        self.cursor.as_deref()
    }

    #[must_use]
    pub fn anchor(&self) -> Option<&Path> {
        self.anchor.as_deref()
    }

    pub(super) fn select_only(&mut self, path: PathBuf) {
        self.selection.clear();
        self.selection.insert(path.clone());
        self.place_cursor(path);
    }

    pub(super) fn place_cursor(&mut self, path: PathBuf) {
        self.anchor = Some(path.clone());
        self.cursor = Some(path);
    }

    pub(super) fn press(&mut self, path: PathBuf) -> Task<Message> {
        self.menu = None;
        self.path_edit = None;
        self.pending_select = None;
        if let Some(chooser) = self.chooser.as_mut()
            && chooser.request.mode == crate::chooser::Mode::Save
            && !path.is_dir()
        {
            chooser.name = file_name(&path);
            chooser.confirm = None;
        }
        let now = Instant::now();
        let double = self
            .last_click
            .as_ref()
            .is_some_and(|(last, at)| last == &path && now.saturating_duration_since(*at) < DOUBLE_CLICK);
        if double && !self.modifiers.command() && !self.modifiers.shift() {
            self.last_click = None;
            self.select_only(path.clone());
            return self.navigate(path);
        }
        self.last_click = Some((path.clone(), now));
        if !self.in_trash() {
            self.drag_arm = Some(DragArm::Pressed);
        }
        if self.modifiers.shift()
            && let Some(range) = self.range_to(&path)
        {
            if !self.modifiers.command() {
                self.selection.clear();
            }
            self.selection.extend(range);
            self.cursor = Some(path);
        } else if self.modifiers.command() {
            if !self.selection.remove(&path) {
                self.selection.insert(path.clone());
            }
            self.place_cursor(path);
        } else if self.selection.contains(&path) && self.drag_arm.is_some() {
            self.place_cursor(path.clone());
            self.pending_select = Some(path);
        } else {
            self.select_only(path);
        }
        Task::none()
    }

    pub(super) fn index_of(&self, path: &Path) -> Option<usize> {
        self.entries.iter().position(|entry| entry.path == path)
    }

    fn range_to(&self, path: &Path) -> Option<Vec<PathBuf>> {
        let from = self.index_of(self.anchor.as_deref()?)?;
        let to = self.index_of(path)?;
        Some(self.entries[from.min(to)..=from.max(to)].iter().map(|entry| entry.path.clone()).collect())
    }

    pub(super) fn step(&mut self, step: Step, extend: bool) -> Task<Message> {
        if self.entries.is_empty() || self.modal.is_some() {
            return Task::none();
        }
        let last = self.entries.len() - 1;
        let columns = match self.view {
            ViewMode::Grid => self.metrics().columns(self.pane.width),
            ViewMode::List => 1,
        };
        let current = self.cursor.as_deref().and_then(|cursor| self.index_of(cursor));
        let next = match (current, step) {
            (_, Step::First) | (None, Step::Down | Step::Right) => 0,
            (_, Step::Last) | (None, Step::Up | Step::Left) => last,
            (Some(index), Step::Up) => index.saturating_sub(columns),
            (Some(index), Step::Down) => (index + columns).min(last),
            (Some(index), Step::Left) if self.view == ViewMode::Grid => index.saturating_sub(1),
            (Some(index), Step::Right) if self.view == ViewMode::Grid => (index + 1).min(last),
            (Some(index), Step::Left | Step::Right) => index,
        };
        let path = self.entries[next].path.clone();
        match self.range_to(&path).filter(|_| extend) {
            Some(range) => {
                *self.selection = range.into_iter().collect();
                self.cursor = Some(path);
            }
            None => self.select_only(path),
        }
        self.reveal_cursor()
    }

    pub(super) fn reveal_cursor(&self) -> Task<Message> {
        let Some(index) = self.cursor.as_deref().and_then(|cursor| self.index_of(cursor)) else {
            return Task::none();
        };
        let (top, bottom) = self.metrics().span(self.view, index, self.pane.width);
        glide_sdk::widget::reveal(Id::new(FILES_ID), top, bottom)
    }

    pub(super) fn cursor_point(&self) -> Point {
        let left = widgets::SIDEBAR_WIDTH + 1.0;
        let top = self.content_top() + if self.view == ViewMode::List { content::LIST_HEADER } else { 0.0 };
        let centre = Point::new(left + self.pane.width / 2.0, self.content_top() + self.pane.height / 2.0);
        let Some(index) = self.cursor.as_deref().and_then(|cursor| self.index_of(cursor)) else {
            return centre;
        };
        let metrics = self.metrics();
        let (x, y) = metrics.origin(self.view, index, self.pane.width);
        let (dx, dy) = match self.view {
            ViewMode::Grid => (metrics.tile_width(self.pane.width) / 2.0, metrics.tile_h),
            ViewMode::List => (KEY_MENU_INSET, metrics.row),
        };
        let y = (top + y + dy - self.scroll_y).clamp(top, self.content_top() + self.pane.height);
        Point::new(left + x + dx, y)
    }

    pub(super) fn band_motion(&mut self, at: Point) {
        let Some(band) = self.band.as_mut() else {
            return;
        };
        let start = *band.start.get_or_insert(at);
        band.end = at;
        if start.distance(at) < DRAG_THRESHOLD {
            return;
        }
        let from = self.content_point(start.x, start.y);
        let to = self.content_point(at.x, at.y);
        let width = self.pane.width;
        let hits = self.metrics().entries_in(self.view, width, self.entries.len(), from, to);
        let mut selection = self.band.as_ref().map(|band| band.base.clone()).unwrap_or_default();
        selection.extend(hits.into_iter().map(|index| self.entries[index].path.clone()));
        *self.selection = selection;
    }

    #[must_use]
    pub(crate) fn band_rect(&self) -> Option<iced::Rectangle> {
        let band = self.band.as_ref()?;
        let start = band.start?;
        (start.distance(band.end) >= DRAG_THRESHOLD).then(|| {
            iced::Rectangle::new(
                Point::new(start.x.min(band.end.x), start.y.min(band.end.y)),
                Size::new((start.x - band.end.x).abs(), (start.y - band.end.y).abs()),
            )
        })
    }

    pub(super) fn submit_pattern(&mut self, modal: Modal) -> Task<Message> {
        let picked: Vec<PathBuf> = self
            .entries
            .iter()
            .filter(|entry| matches_pattern(&modal.input, &entry.name))
            .map(|entry| entry.path.clone())
            .collect();
        let (Some(first), Some(last)) = (picked.first().cloned(), picked.last().cloned()) else {
            return self.reject(modal, Key::NothingMatches.text(self.lang).to_string());
        };
        *self.selection = picked.into_iter().collect();
        self.anchor = Some(first.clone());
        self.cursor = Some(first);
        let reveal = self.reveal_cursor();
        self.cursor = Some(last);
        reveal
    }
}

#[must_use]
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    let name = name.to_lowercase();
    if pattern.contains(['*', '?', '[']) {
        crate::fs::mime::glob_match(&pattern, &name)
    } else {
        !pattern.is_empty() && name.contains(&pattern)
    }
}
