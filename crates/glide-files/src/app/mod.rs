mod archiving;
mod bookmarks;
mod choosing;
mod clipboard;
mod creating;
mod devices;
mod dialogs;
mod dragging;
mod events;
mod jobs;
mod menus;
mod messages;
mod motion;
mod navigation;
#[cfg(test)]
mod navigation_tests;
mod notices;
mod opening;
mod phones;
mod properties;
mod renaming;
mod search;
mod selection;
mod tabs;
mod tagging;
mod tracked;
mod trashing;
mod update;
mod viewing;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::{Instant, SystemTime};

use glide_sdk::window::{Frame, Window};
use iced::futures::channel::oneshot;
use iced::keyboard::Modifiers;
use iced::{Element, Point, Size, Task};

use crate::config::{self, ListColumn, Look};
use crate::dnd;
use crate::fs::{
    DesktopApp, Disks, Extensions, FileClipboard, FileEntry, Place, Roots, SortConfig, Trash, Volume, mounted_drives,
    standard_places,
};
use crate::i18n::{self, Lang};
use crate::native_icons::IconTheme;
use crate::theme::ThemeState;
use crate::widgets;

use devices::DiskWatch;
pub(crate) use devices::volume_icon;
pub use devices::{Device, DiskAction, DiskOutcome, Survey, survey};
pub use dialogs::{Dialog, Modal};
use dragging::DragArm;
pub use dragging::{Drag, DropAction, droppable};
pub use events::{Field, handle_shortcut, key_message, window_events};
pub use jobs::{Job, JobEvent, Launch};
pub use menus::{Menu, MenuKind};
pub(crate) use messages::ThumbKey;
pub use messages::{Message, Outcome};
pub use motion::{Hover, Surfaces};
pub(crate) use navigation::Arrival;
pub use navigation::{Listed, expand_path};
use navigation::{requested_location, start_location};
pub use notices::{Notice, NoticeAction, Undo};
pub use properties::{Properties, PropertiesTab};
pub use renaming::Renaming;
pub use search::Search;
pub(crate) use selection::Band;
pub use selection::{Step, matches_pattern};
pub use tabs::Tab;
pub use tracked::Tracked;
pub(crate) use viewing::THUMB_MIN;
pub use viewing::ViewMode;

pub const SEARCH_ID: &str = "search";
pub(crate) const PATH_ID: &str = "path";
pub(crate) const MODAL_ID: &str = "modal";
pub(crate) const FILES_ID: &str = "files";
pub(crate) const RENAME_ID: &str = "rename";

pub const JOB_CARDS: usize = 2;

#[allow(clippy::struct_excessive_bools)] // Independent app state flags, not a state machine
pub struct App {
    pub theme: ThemeState,
    pub icons: IconTheme,
    pub lang: Lang,
    pub current: PathBuf,
    history: Vec<PathBuf>,
    history_index: usize,
    pub entries: Tracked<Vec<FileEntry>>,
    pub selection: Tracked<HashSet<PathBuf>>,
    picked: RefCell<selection::Picked>,
    anchor: Option<PathBuf>,
    cursor: Option<PathBuf>,
    last_click: Option<(PathBuf, Instant)>,
    pub clipboard: Option<FileClipboard>,
    cut: HashSet<PathBuf>,
    pub view: ViewMode,
    pub sort: SortConfig,
    pub show_hidden: bool,
    pub search: Option<Search>,
    search_generation: Arc<AtomicU64>,
    searched_at: Option<Instant>,
    pub path_edit: Option<String>,
    pub places: Vec<Place>,
    pub bookmarks: Vec<Place>,
    bookmarks_gone: HashSet<PathBuf>,
    pub drives: Vec<Place>,
    pub volumes: Vec<Volume>,
    pub busy: HashSet<String>,
    disks: Arc<Disks>,
    disk_watch: DiskWatch,
    pub trash: Trash,
    pub trash_count: usize,
    trash_elsewhere: Vec<PathBuf>,
    surveying: Arc<AtomicBool>,
    pub extensions: Arc<Extensions>,
    roots: Roots,
    extensions_stamp: Vec<Option<SystemTime>>,
    pub free_bytes: Option<u64>,
    pub modal: Option<Modal>,
    pub menu: Option<Menu>,
    menu_target: Option<MenuKind>,
    pub notice: Option<Notice>,
    notices: u64,
    pub motion: Surfaces,
    modifiers: Modifiers,
    pub pane: Size,
    nav_generation: u64,
    listing_revision: u64,
    navigating: bool,
    refreshing: bool,
    refresh_pending: bool,
    pub chooser: Option<crate::chooser::State>,
    handles: Option<dnd::Handles>,
    pristine: Option<Instant>,
    dnd: Option<dnd::Link>,
    drag_arm: Option<DragArm>,
    scroll_y: f32,
    drop_target: Option<PathBuf>,
    drop_refused: bool,
    pub jobs: Vec<Job>,
    next_job: u64,
    quit_requested: Option<Instant>,
    last_undo: Option<Undo>,
    thumbs: HashMap<ThumbKey, Option<PathBuf>>,
    thumbs_asked: HashSet<ThumbKey>,
    thumbs_for: Option<viewing::ThumbWindow>,
    thumb_generation: Arc<AtomicU64>,
    band: Option<Band>,
    pub drag: Option<Drag>,
    hover_target: Option<Hover>,
    window: Window,
    field: Option<Field>,
    pending_select: Option<PathBuf>,
    reveal_more: Vec<PathBuf>,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    next_tab: u64,
    tab_hover: Option<usize>,
    sizing: Arc<AtomicBool>,
    pub grid_zoom: u8,
    pub list_zoom: u8,
    pub columns: Vec<ListColumn>,
    pub queue: bool,
    pub operations: bool,
    pub inspector: bool,
    pub usage: HashMap<PathBuf, (u64, u64)>,
    shortcuts_asked: bool,
    pub renaming: Option<Renaming>,
    column_drag: Option<ListColumn>,
    bookmark_drag: Option<PathBuf>,
    menu_at: Point,
    submenu_closing: Option<u64>,
    submenu_generation: u64,
    pub templates: Vec<PathBuf>,
    pub phones: Vec<crate::fs::mtp::Phone>,
    pub(crate) open_with: Vec<DesktopApp>,
    look: Look,
}

fn blocking<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Option<T>> {
    let (sender, receiver) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(job());
    });
    async move { receiver.await.ok() }
}

fn run(job: impl FnOnce() -> Outcome + Send + 'static) -> Task<Message> {
    Task::perform(blocking(job), |outcome| Message::Done(outcome.unwrap_or_default()))
}

fn quit<T>() -> Task<T> {
    crate::config::flush_prefs();
    crate::launcher::finish();
    iced::exit()
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy()).into_owned()
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        Self::with_look(Look::load())
    }

    #[allow(clippy::too_many_lines)] // One line per field; the logic is in `start`
    pub fn with_look(look: Look) -> (Self, Task<Message>) {
        let lang = i18n::lang_of(&look);
        let trash = Trash::user();
        let prefs = config::load_prefs();
        let requested = requested_location();
        let pristine = requested.is_none().then(Instant::now);
        let (current, focus) = start_location(requested);
        let start = current.clone();
        let mut app = Self {
            theme: look.paint(),
            icons: IconTheme::new(look.icon_theme.as_deref(), look.appearance_now(), look.accent),
            lang,
            current: current.clone(),
            history: vec![current],
            history_index: 0,
            entries: Tracked::default(),
            selection: Tracked::default(),
            picked: RefCell::default(),
            anchor: None,
            cursor: None,
            last_click: None,
            clipboard: None,
            cut: HashSet::new(),
            view: prefs.view,
            sort: prefs.sort,
            show_hidden: prefs.show_hidden,
            search: None,
            search_generation: Arc::new(AtomicU64::new(0)),
            searched_at: None,
            path_edit: None,
            places: standard_places(lang, &trash),
            bookmarks: Vec::new(),
            bookmarks_gone: HashSet::new(),
            drives: mounted_drives(lang),
            volumes: Vec::new(),
            busy: HashSet::new(),
            disks: Arc::default(),
            disk_watch: DiskWatch::default(),
            trash_count: trash.count(),
            trash_elsewhere: Vec::new(),
            surveying: Arc::new(AtomicBool::new(false)),
            trash,
            extensions: Arc::default(),
            roots: Roots::system(),
            extensions_stamp: Vec::new(),
            free_bytes: None,
            modal: None,
            menu: None,
            menu_target: None,
            motion: Surfaces::new(),
            notice: None,
            notices: 0,
            modifiers: Modifiers::empty(),
            pane: Size::new(760.0, 560.0),
            nav_generation: 0,
            listing_revision: 0,
            navigating: false,
            refreshing: false,
            refresh_pending: false,
            chooser: crate::chooser::request().cloned().map(crate::chooser::State::new),
            handles: None,
            pristine,
            dnd: None,
            drag_arm: None,
            scroll_y: 0.0,
            drop_target: None,
            drop_refused: false,
            jobs: Vec::new(),
            next_job: 0,
            quit_requested: None,
            last_undo: None,
            thumbs: HashMap::new(),
            thumbs_asked: HashSet::new(),
            thumbs_for: None,
            thumb_generation: Arc::new(AtomicU64::new(0)),
            band: None,
            drag: None,
            hover_target: None,
            window: Window { size: Size::ZERO, focused: false, frame: Frame::Floating },
            field: None,
            pending_select: None,
            reveal_more: Vec::new(),
            tabs: vec![Tab::at(0, start)],
            active_tab: 0,
            next_tab: 0,
            tab_hover: None,
            sizing: Arc::default(),
            grid_zoom: prefs.grid_zoom,
            list_zoom: prefs.list_zoom,
            columns: prefs.columns.clone(),
            queue: prefs.queue,
            operations: false,
            inspector: prefs.inspector,
            usage: HashMap::new(),
            shortcuts_asked: false,
            renaming: None,
            column_drag: None,
            bookmark_drag: None,
            menu_at: Point::ORIGIN,
            submenu_closing: None,
            submenu_generation: 0,
            templates: Vec::new(),
            phones: Vec::new(),
            open_with: Vec::new(),
            look,
        };
        let started = app.start(focus);
        (app, started)
    }

    fn start(&mut self, focus: Option<PathBuf>) -> Task<Message> {
        self.bookmarks = self.fresh_bookmarks();
        Task::batch([
            self.open_as_dialog(),
            self.list(self.current.clone(), Arrival::Initial, focus),
            self.load_extensions(),
            self.scan(),
            glide_sdk::window::handles().map(Message::Handles),
            self.scan_phones(),
            self.start_survey(),
        ])
    }

    #[must_use]
    pub fn view(&self) -> Element<'_, Message> {
        widgets::window(self)
    }
}
