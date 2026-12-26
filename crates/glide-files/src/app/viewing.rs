use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use glide_sdk::window::Window;
use iced::{Size, Task};

use super::{App, Hover, Message, ThumbKey};
use crate::config::{self, ListColumn, Look};
use crate::fs::{FileEntry, SortConfig, mounted_drives, sort_entries, standard_places, thumbs};
use crate::i18n;
use crate::native_icons::{Art, IconTheme};
use crate::theme::ThemeState;
use crate::widgets;
use crate::widgets::content::{self, Metrics};

const CONTENT_TOP: f32 = widgets::HEADER_HEIGHT + 1.0;
pub(crate) const THUMB_MIN: f32 = 32.0;

pub(super) type ThumbWindow = (u64, Range<usize>, Range<usize>, Option<usize>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

impl App {
    pub(super) fn resort(&mut self, sort: SortConfig) {
        self.sort = sort;
        sort_entries(&mut self.entries, self.sort);
        self.save_prefs();
    }

    pub(super) fn set_zoom(&mut self, level: u8) {
        let (current, levels) = match self.view {
            ViewMode::Grid => (&mut self.grid_zoom, config::GRID_ZOOMS),
            ViewMode::List => (&mut self.list_zoom, config::LIST_ZOOMS),
        };
        let level = level.min(u8::try_from(levels - 1).unwrap_or(0));
        if *current != level {
            *current = level;
            self.save_prefs();
        }
    }

    pub(super) fn toggle_column(&mut self, column: ListColumn) {
        if self.columns.contains(&column) {
            self.columns.retain(|shown| *shown != column);
        } else {
            self.columns.push(column);
        }
        self.save_prefs();
    }

    #[must_use]
    pub fn art(&self, entry: &FileEntry) -> Option<Art> {
        let place = entry
            .is_dir
            .then(|| self.places.iter().find(|place| place.path == entry.path))
            .flatten()
            .map(|place| place.icon);
        let db = &self.extensions.mime;
        let mime = (!entry.is_dir)
            .then(|| db.of_name(&entry.path, false))
            .filter(|mime| mime != crate::fs::mime::OCTET_STREAM);
        let by_mime = mime.map(|mime| db.icon_names(&mime)).unwrap_or_default();
        self.icons.lookup(&self.icons.names(entry, place, &by_mime))
    }

    #[must_use]
    pub fn iced_theme(&self) -> iced::Theme {
        self.theme.iced_theme()
    }

    #[must_use]
    pub fn inspector_fits(&self) -> bool {
        self.chooser.is_none() && self.window.size.width >= widgets::INSPECTOR_MIN_WINDOW
    }

    #[must_use]
    pub fn inspector_shown(&self) -> bool {
        self.inspector && self.inspector_fits()
    }

    #[must_use]
    pub fn zoom_level(&self) -> (usize, usize) {
        match self.view {
            ViewMode::Grid => (usize::from(self.grid_zoom), config::GRID_ZOOMS),
            ViewMode::List => (usize::from(self.list_zoom), config::LIST_ZOOMS),
        }
    }

    #[must_use]
    pub fn is_maximized(&self) -> bool {
        self.window.edge_to_edge()
    }

    #[must_use]
    pub const fn window_size(&self) -> Size {
        self.window.size
    }

    #[must_use]
    pub const fn window(&self) -> Window {
        self.window
    }

    #[must_use]
    pub fn corner(&self) -> f32 {
        self.window.corner()
    }

    #[must_use]
    pub fn content_top(&self) -> f32 {
        let banner = if self.in_trash() { widgets::TRASH_BANNER + 1.0 } else { 0.0 };
        let tabs = if self.tabs_shown() { widgets::TAB_STRIP + 1.0 } else { 0.0 };
        CONTENT_TOP + tabs + banner
    }

    #[must_use]
    pub const fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    #[must_use]
    pub fn metrics(&self) -> Metrics {
        Metrics::new(self.grid_zoom, self.list_zoom)
    }

    pub(super) fn zoom(&mut self, step: i8) {
        let (level, levels) = match self.view {
            ViewMode::Grid => (&mut self.grid_zoom, config::GRID_ZOOMS),
            ViewMode::List => (&mut self.list_zoom, config::LIST_ZOOMS),
        };
        *level = match step {
            0 => match self.view {
                ViewMode::Grid => config::DEFAULT_GRID_ZOOM,
                ViewMode::List => config::DEFAULT_LIST_ZOOM,
            },
            _ => level.saturating_add_signed(step).min(u8::try_from(levels - 1).unwrap_or(0)),
        };
        self.save_prefs();
    }

    pub(super) fn save_prefs(&self) {
        if self.chooser.is_some() {
            return;
        }
        config::save_prefs(&config::ViewPrefs {
            view: self.view,
            sort: self.sort,
            show_hidden: self.show_hidden,
            grid_zoom: self.grid_zoom,
            list_zoom: self.list_zoom,
            columns: self.columns.clone(),
            queue: self.queue,
            inspector: self.inspector,
        });
    }

    #[must_use]
    pub(crate) fn is_column_target(&self, column: ListColumn) -> bool {
        self.column_drag.is_some_and(|dragged| dragged != column) && self.hover_target == Some(Hover::Column(column))
    }

    pub(super) fn column_released(&mut self, column: ListColumn) -> Task<Message> {
        match &self.hover_target {
            Some(Hover::Column(target)) if *target != column => {
                let target = *target;
                if let (Some(from), Some(to)) =
                    (self.columns.iter().position(|c| *c == column), self.columns.iter().position(|c| *c == target))
                {
                    let moved = self.columns.remove(from);
                    self.columns.insert(to, moved);
                    self.save_prefs();
                }
                Task::none()
            }
            Some(Hover::Column(_)) => column.sort().map_or_else(Task::none, |by| self.handle(Message::SortBy(by))),
            _ => Task::none(),
        }
    }

    fn thumb_rows(&self) -> (Range<usize>, Range<usize>) {
        let metrics = self.metrics();
        let (size, columns, pitch, padding) = match self.view {
            ViewMode::Grid => (
                metrics.icon,
                metrics.columns(self.pane.width),
                metrics.tile_h + content::ROW_GAP,
                content::GRID_PADDING,
            ),
            ViewMode::List => (metrics.row_icon, 1, metrics.row, content::LIST_PADDING),
        };
        if size < THUMB_MIN {
            return (0..0, 0..0);
        }
        let (count, page) = (self.entries.len(), self.pane.height);
        let total = count.div_ceil(columns);
        let around = content::visible_rows(total, pitch, padding, self.scroll_y - page, 3.0 * page);
        let first = content::visible_rows(total, pitch, padding, self.scroll_y, page).start;
        let entry = |row: usize| (row * columns).min(count);
        (entry(first)..entry(around.end), entry(around.start)..entry(first))
    }

    pub(super) fn request_thumbs(&mut self) -> Option<Task<Message>> {
        let (near, above) = self.thumb_rows();
        let first = self.picked().first().copied();
        let window = Some((self.entries.revision(), near.clone(), above.clone(), first));
        if self.thumbs_for == window {
            return None;
        }
        self.thumbs_for = window;
        let searching = self.is_searching();
        let wanted: Vec<&FileEntry> = first
            .into_iter()
            .chain(near)
            .chain(above)
            .map(|row| &self.entries[row])
            .filter(|entry| !entry.is_dir && (!searching || entry.path.parent() == Some(self.current.as_path())))
            .collect();
        let paths: HashSet<&Path> = wanted.iter().map(|entry| entry.path.as_path()).collect();
        let dropped = thumbs::withdraw(&self.thumb_generation, |path| paths.contains(path));
        self.thumbs_asked.retain(|(path, _)| !dropped.contains(path));
        let thumbnailers = Arc::clone(&self.extensions.thumbnailers);
        let mut modified: HashMap<PathBuf, Option<SystemTime>> = HashMap::new();
        let mut requests = Vec::new();
        for key in wanted.into_iter().map(thumb_key) {
            if self.thumbs.contains_key(&key) || self.thumbs_asked.contains(&key) {
                continue;
            }
            let mime = self.extensions.mime.of_name(&key.0, false);
            if thumbs::can_thumbnail(&mime, &thumbnailers) {
                modified.insert(key.0.clone(), key.1);
                requests.push((key.0.clone(), mime));
                self.thumbs_asked.insert(key);
            } else {
                self.thumbs.insert(key, None);
            }
        }
        if requests.is_empty() {
            return None;
        }
        let generation = self.thumb_generation.load(Ordering::Relaxed);
        let stream = thumbs::generate(requests, &thumbnailers, &self.thumb_generation, generation);
        Some(Task::run(stream, move |(path, thumb)| {
            let stamp = modified.get(&path).copied().flatten();
            Message::Thumb((path, stamp), thumb)
        }))
    }

    #[must_use]
    pub fn thumbnail(&self, entry: &FileEntry) -> Option<&PathBuf> {
        self.thumbs.get(&thumb_key(entry))?.as_ref()
    }

    pub fn follow_look(&mut self, look: &Look, paint: ThemeState) -> Task<Message> {
        self.theme = paint;
        if look.icon_theme != self.look.icon_theme
            || look.accent != self.look.accent
            || look.appearance_now() != self.look.appearance_now()
        {
            self.icons = IconTheme::new(look.icon_theme.as_deref(), look.appearance_now(), look.accent);
        }
        self.look = look.clone();
        let lang = i18n::lang_of(look);
        if lang == self.lang {
            return Task::none();
        }
        self.lang = lang;
        self.places = standard_places(lang, &self.trash);
        self.drives = mounted_drives(lang);
        self.bookmarks = self.fresh_bookmarks();
        self.load_extensions()
    }
}

fn thumb_key(entry: &FileEntry) -> ThumbKey {
    (entry.path.clone(), entry.modified)
}
