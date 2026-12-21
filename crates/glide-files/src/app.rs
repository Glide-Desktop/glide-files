use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::futures::channel::oneshot;
use iced::keyboard::{self, Modifiers, key::Named};
use iced::widget::{Id, operation};
use iced::{Element, Point, Size, Subscription, Task, window};

use crate::config::{self, ListColumn, Look};
use crate::dnd;
use crate::fs::archive::{self, Format};
use crate::fs::jobs::{Answer, Choice, Meter, Op, Progress, Question, Report, Sink};
use crate::fs::rename::{self, Rule};
use crate::fs::run::{self, Runnable};
use crate::fs::tags;
use crate::fs::{
    ClipboardAction, DiskError, Disks, Extensions, FileClipboard, FileEntry, MountMode, Mounted, Offer, Place, Roots,
    Run, SortBy, SortConfig, Target, Trash, Volume, bookmarks_file, create_directory, create_empty_file, file_uri,
    home_dir, load_bookmarks, mounted_drives, open_in_terminal, open_with_default, path_from_arg, query_disk_space,
    read_directory, rename_item, search_recursive, sort_entries, standard_places, templates_dir, templates_in,
    unique_path,
};
use crate::i18n::{self, Key, Lang};
use crate::icons::Icon;
use crate::native_icons::{Art, IconTheme};
use crate::theme::ThemeState;
use crate::widgets::content::Metrics;
use crate::widgets::{self, content};
use glide_sdk::anim::{Fade, Speed};
use glide_sdk::window::{Action as WindowAction, Frame, Window};

pub const SEARCH_ID: &str = "search";
pub(crate) const PATH_ID: &str = "path";
pub(crate) const MODAL_ID: &str = "modal";
pub(crate) const FILES_ID: &str = "files";
pub(crate) const RENAME_ID: &str = "rename";

const SEARCH_LIMIT: usize = 500;
const OPEN_LIMIT: usize = 20;
const OPEN_WITH_LIMIT: usize = 6;
const SNIFF_LIMIT: usize = 16;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const NOTICE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_secs(2);
const IDLE_POLL: Duration = Duration::from_secs(20);
const QUIT_GRACE: Duration = Duration::from_secs(5);
const DRAG_THRESHOLD: f32 = 6.0;
const SPRING_DELAY: Duration = Duration::from_millis(900);
const DRAG_TICK: Duration = Duration::from_millis(120);
pub const JOB_CARDS: usize = 2;
const EDGE_SCROLL: f32 = 36.0;
const SCROLL_STEP: f32 = 32.0;
const CONTENT_TOP: f32 = widgets::HEADER_HEIGHT + 1.0;
const KEY_MENU_INSET: f32 = 48.0;
const PRISTINE: Duration = Duration::from_secs(5);
const SUBMENU_GRACE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    NewFolder,
    NewFile,
    Rename(PathBuf),
    Delete(Vec<PathBuf>),
    EmptyTrash,
    Properties(Box<Properties>),
    Repair(String),
    Conflict { job: u64, question: Question, for_all: bool },
    Unlock(String),
    NewFromTemplate(PathBuf),
    Tags(Vec<PathBuf>),
    OpenWith { targets: Vec<Target>, mime: Option<String>, chosen: String, always: bool },
    Quit,
    Replace(PathBuf),
    Compress { paths: Vec<PathBuf>, format: Format },
    BatchRename { items: Vec<(PathBuf, bool)>, replace: bool, with: String },
    SelectPattern,
    AllowRun { path: PathBuf, terminal: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Modal {
    pub dialog: Dialog,
    pub input: String,
    pub shown: bool,
    pub error: Option<String>,
    pub focus: Option<usize>,
}

impl Modal {
    #[must_use]
    pub fn actions(&self) -> Vec<Message> {
        match &self.dialog {
            Dialog::Delete(_)
            | Dialog::EmptyTrash
            | Dialog::Quit
            | Dialog::Repair(_)
            | Dialog::Replace(_)
            | Dialog::AllowRun { .. } => {
                vec![Message::ModalCancel, Message::ModalSubmit]
            }
            Dialog::Conflict { question, .. } => {
                let [(_, skip), (_, both), (_, primary)] = widgets::dialogs::choices(question.folders);
                vec![
                    Message::Resolve(Choice::Cancel),
                    Message::Resolve(skip),
                    Message::Resolve(both),
                    Message::Resolve(primary),
                ]
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn focused(&self) -> Option<usize> {
        let last = self.actions().len().checked_sub(1)?;
        let safe = usize::from(matches!(self.dialog, Dialog::Conflict { .. }));
        Some(self.focus.unwrap_or(safe).min(last))
    }

    #[must_use]
    pub fn rename_plan(&self) -> Option<(Vec<(PathBuf, PathBuf)>, Rule)> {
        let Dialog::BatchRename { items, replace, with } = &self.dialog else {
            return None;
        };
        let rule = if *replace {
            Rule::Replace { find: self.input.clone(), with: with.clone() }
        } else {
            Rule::Template(self.input.clone())
        };
        Some((rename::plan(items, &rule), rule))
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Hover {
    Entry(PathBuf),
    Place(PathBuf),
    Crumb(PathBuf),
    Column(ListColumn),
    Bookmarks,
    Toast,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Undo {
    Restore(Vec<PathBuf>),
    MoveBack(Vec<(PathBuf, PathBuf)>),
    TrashCopies(Vec<PathBuf>),
    Rename(PathBuf, PathBuf),
    RenameMany(Vec<(PathBuf, PathBuf)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum NoticeAction {
    Undo,
    Repair(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobEvent {
    Progress(Progress),
    Ask(Question),
    Done(Box<Report>),
}

#[derive(Debug)]
pub struct Job {
    pub id: u64,
    pub op: Op,
    pub progress: Progress,
    target: PathBuf,
    clipboard: Option<FileClipboard>,
    cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub meter: Meter,
    pub launch: Option<Launch>,
    pub devices: Vec<u64>,
    pub sources: usize,
    pub label: String,
    answers: mpsc::Sender<Answer>,
    question: Option<Question>,
}

impl Job {
    #[must_use]
    pub const fn target(&self) -> &PathBuf {
        &self.target
    }
}

impl Job {
    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.question = None;
        let _ = self.answers.send(Answer { choice: Choice::Cancel, for_all: false });
    }
}

struct ChannelSink {
    events: UnboundedSender<JobEvent>,
    answers: mpsc::Receiver<Answer>,
    pause: Arc<AtomicBool>,
}

impl Sink for ChannelSink {
    fn progress(&self, progress: Progress) {
        let _ = self.events.unbounded_send(JobEvent::Progress(progress));
    }

    fn paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    fn ask(&self, question: Question) -> Answer {
        let _ = self.events.unbounded_send(JobEvent::Ask(question));
        self.answers.recv().unwrap_or(Answer { choice: Choice::Cancel, for_all: false })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    pub action: Option<NoticeAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskAction {
    Mount,
    Unmount,
    Eject,
    Repair,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiskOutcome {
    pub object: String,
    pub name: String,
    pub action: DiskAction,
    pub result: Result<Option<Mounted>, DiskError>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Device<'a> {
    Place(&'a Place),
    Volume(&'a Volume),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Search {
    pub query: String,
    pub pending: bool,
}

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
pub struct Survey {
    pub current: PathBuf,
    pub fallback: Option<PathBuf>,
    pub trash_count: usize,
    pub elsewhere: Vec<PathBuf>,
    pub usage: Vec<(PathBuf, (u64, u64))>,
    pub gone: Vec<PathBuf>,
}

#[must_use]
pub fn survey(trash: &Trash, mounts: &[PathBuf], current: PathBuf) -> Survey {
    let elsewhere = trash.on_volumes(mounts);
    let fallback = (!current.is_dir())
        .then(|| current.ancestors().find(|dir| dir.is_dir()).map_or_else(|| PathBuf::from("/"), Path::to_path_buf));
    let usage = std::iter::once(PathBuf::from("/"))
        .chain(mounts.iter().cloned())
        .filter_map(|mount| query_disk_space(&mount).map(|space| (mount, space)))
        .collect();
    Survey {
        usage,
        trash_count: trash.count() + elsewhere.iter().map(Trash::count).sum::<usize>(),
        elsewhere: elsewhere.iter().map(Trash::files).collect(),
        fallback,
        current,
        gone: Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub text: Option<String>,
    pub select: Vec<PathBuf>,
    pub undo: Option<Undo>,
    pub clear_clipboard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    Initial,
    Refresh,
    Push,
    Jump(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    generation: u64,
    revision: u64,
    path: PathBuf,
    arrival: Arrival,
    select: Option<PathBuf>,
    result: Result<(Vec<FileEntry>, Option<u64>), String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    ChooserName(String),
    ChooserFilter(usize),
    ChooserChoice(usize, String),
    ChooserAccept,
    ChooserCancel,
    FolderContents(PathBuf, Option<usize>),
    Navigate(PathBuf),
    Reveal(PathBuf),
    GoHome,
    Back,
    Forward,
    Up,
    Reload,
    ReloadExtensions,
    ModalFocus(bool),
    Pressed(PathBuf),
    Secondary(PathBuf),
    MenuTarget(MenuKind),
    PressedBackground,
    ContextMenu(Point),
    MenuDetails(Vec<PathBuf>, Vec<Offer>, Option<Runnable>),
    Hover(Hover, bool),
    Frame(Instant),
    TerminalAt(PathBuf),
    NewWindow(Option<PathBuf>),
    CopyPath,
    BookmarkHere,
    RunAction(Box<Offer>),
    ExtensionsLoaded(Arc<Extensions>),
    PropertiesOf(PathBuf),
    CopyText(String),
    AddBookmark(PathBuf),
    RemoveBookmark(PathBuf),
    ToggleOptions,
    ToggleInspector,
    SetZoom(u8),
    SearchHome,
    CloseMenu,
    KeyMenu,
    MenuHover(usize, bool),
    SubMenuHover(usize, bool),
    SubMenuExpired(u64),
    Menu(Box<Message>),
    MenuStay(Box<Message>),
    OpenSelection,
    SelectAll,
    Move(Step, bool),
    SetView(ViewMode),
    SortBy(SortBy),
    SortKey(SortBy),
    ToggleReverse,
    ToggleHidden,
    ToggleSearch,
    TypeToSearch(String),
    SearchChanged(String),
    SearchResults(u64, Vec<FileEntry>),
    EditPath,
    PathChanged(String),
    PathSubmitted,
    Cut,
    Copy,
    Paste,
    NewFolder,
    NewFile,
    Rename,
    Trash,
    Delete,
    EmptyTrash,
    Restore,
    Properties,
    Terminal,
    ModalInput(String),
    ModalSubmit,
    ModalCancel,
    Done(Outcome),
    TemplateCreated(Result<PathBuf, String>),
    RevealModal,
    DismissNotice(u64),
    NoticeExpired(u64),
    NoticeChosen(NoticeAction),
    Undo,
    Volumes(Vec<Volume>),
    Mount(String, bool),
    Unmount(String),
    Eject(String),
    Repair(String),
    Disk(Box<DiskOutcome>),
    Modifiers(Modifiers),
    PaneResized(Size),
    Tick,
    Escape,
    Quit,
    Window(WindowAction),
    Handles(Option<dnd::Handles>),
    Dnd(dnd::Event),
    Scrolled(f32),
    Cursor(Point),
    Released,
    DragTick,
    FocusProbe,
    FieldFocus(Field, bool),
    Surveyed(Option<Box<Survey>>),
    JobPause(u64),
    PauseAll,
    StopAll,
    JobStartNow(u64),
    ToggleOperations,
    Duplicate,
    CreateLink,
    SubMenu(MenuKind),
    NewFromTemplate(PathBuf),
    OpenTemplates,
    ToggleTag(tags::Color),
    EditTags,
    RenameInput(String),
    RenameSubmit,
    Zoom(i8),
    ToggleColumn(ListColumn),
    ColumnPressed(ListColumn),
    BookmarkPressed(PathBuf),
    ToggleQueue,
    ShowShortcuts,
    PasteText(Option<String>),
    Phones(Vec<crate::fs::mtp::Phone>),
    OpenPhone(String),
    PhoneOpened(String, Result<PathBuf, String>),
    ClosePhone(String),
    Listed(Box<Listed>),
    DirChanged,
    Job(u64, JobEvent),
    JobCancel(u64),
    Resolve(Choice),
    ToggleForAll,
    Service(crate::service::Request),
    Thumb(ThumbKey, Option<PathBuf>),
    FolderSize(PathBuf, (u64, usize)),
    Permission(u32),
    PropertiesTab(PropertiesTab),
    VolumesChanged,
    OpenWithDialog,
    PickApp(String),
    ToggleAlwaysOpen,
    NewTab(Option<PathBuf>),
    SelectTab(usize),
    CloseTab(usize),
    CloseCurrent,
    MoveTab(usize, usize),
    NextTab(bool),
    TabHover(Option<usize>),
    Extract,
    Compress,
    CompressFormat(Format),
    RenameMode(bool),
    RenameWith(String),
    InvertSelection,
    SelectPattern,
    Run(bool),
    Executable,
}

pub(crate) type ThumbKey = (PathBuf, Option<SystemTime>);

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragArm {
    Pressed,
    At(Point),
}

impl Message {
    #[must_use]
    pub(crate) const fn chooser_allows(&self) -> bool {
        if let Self::Dnd(event) = self {
            return matches!(event, dnd::Event::Ready(_));
        }
        !matches!(
            self,
            Self::Cut
                | Self::Copy
                | Self::Paste
                | Self::PasteText(_)
                | Self::CopyText(_)
                | Self::Rename
                | Self::RenameInput(_)
                | Self::RenameSubmit
                | Self::Trash
                | Self::Delete
                | Self::EmptyTrash
                | Self::Restore
                | Self::Undo
                | Self::Duplicate
                | Self::CreateLink
                | Self::NewFile
                | Self::NewFromTemplate(_)
                | Self::OpenTemplates
                | Self::ToggleTag(_)
                | Self::EditTags
                | Self::Properties
                | Self::PropertiesOf(_)
                | Self::Permission(_)
                | Self::Executable
                | Self::Run(_)
                | Self::Terminal
                | Self::TerminalAt(_)
                | Self::NewWindow(_)
                | Self::CopyPath
                | Self::BookmarkHere
                | Self::RunAction(_)
                | Self::OpenWithDialog
                | Self::PickApp(_)
                | Self::ToggleAlwaysOpen
                | Self::AddBookmark(_)
                | Self::RemoveBookmark(_)
                | Self::BookmarkPressed(_)
                | Self::Secondary(_)
                | Self::MenuTarget(_)
                | Self::ContextMenu(_)
                | Self::KeyMenu
                | Self::ToggleOptions
                | Self::SubMenu(_)
                | Self::SubMenuHover(..)
                | Self::SubMenuExpired(_)
                | Self::Menu(_)
                | Self::MenuStay(_)
                | Self::JobPause(_)
                | Self::ToggleQueue
                | Self::ToggleColumn(_)
                | Self::ColumnPressed(_)
                | Self::Service(_)
                | Self::Repair(_)
                | Self::Extract
                | Self::Compress
                | Self::CompressFormat(_)
                | Self::RenameMode(_)
                | Self::RenameWith(_)
                | Self::NewTab(_)
                | Self::SelectTab(_)
                | Self::CloseTab(_)
                | Self::MoveTab(..)
                | Self::NextTab(_)
        )
    }

    #[must_use]
    pub const fn dismisses_menu(&self) -> bool {
        matches!(
            self,
            Self::Trash
                | Self::Delete
                | Self::Rename
                | Self::Cut
                | Self::Copy
                | Self::Paste
                | Self::SelectAll
                | Self::Duplicate
                | Self::Undo
                | Self::Reload
                | Self::ToggleHidden
                | Self::Properties
                | Self::NewFolder
                | Self::SetView(_)
                | Self::Zoom(_)
                | Self::SetZoom(_)
                | Self::ToggleInspector
                | Self::ToggleSearch
                | Self::Back
                | Self::Forward
                | Self::Up
                | Self::GoHome
                | Self::TypeToSearch(_)
                | Self::Extract
                | Self::Compress
                | Self::InvertSelection
                | Self::SelectPattern
                | Self::Run(_)
                | Self::NewTab(_)
                | Self::SelectTab(_)
                | Self::CloseTab(_)
                | Self::CloseCurrent
                | Self::NextTab(_)
        )
    }

    #[must_use]
    pub fn passes_modal(&self) -> bool {
        matches!(
            self,
            Self::ModalInput(_)
                | Self::ModalSubmit
                | Self::ModalCancel
                | Self::Escape
                | Self::Done(_)
                | Self::DismissNotice(_)
                | Self::NoticeExpired(_)
                | Self::Volumes(_)
                | Self::Disk(_)
                | Self::SearchResults(..)
                | Self::ExtensionsLoaded(_)
                | Self::ReloadExtensions
                | Self::ModalFocus(_)
                | Self::Modifiers(_)
                | Self::PaneResized(_)
                | Self::Tick
                | Self::Frame(_)
                | Self::Hover(..)
                | Self::Quit
                | Self::Window(_)
                | Self::Handles(_)
                | Self::Dnd(_)
                | Self::Scrolled(_)
                | Self::Cursor(_)
                | Self::Released
                | Self::DragTick
                | Self::FocusProbe
                | Self::FieldFocus(..)
                | Self::Surveyed(_)
                | Self::JobPause(_)
                | Self::Phones(_)
                | Self::PhoneOpened(..)
                | Self::Listed(_)
                | Self::DirChanged
                | Self::Job(..)
                | Self::JobCancel(_)
                | Self::Resolve(_)
                | Self::ToggleForAll
                | Self::Service(_)
                | Self::Thumb(..)
                | Self::FolderSize(..)
                | Self::Permission(_)
                | Self::Executable
                | Self::PropertiesTab(_)
                | Self::VolumesChanged
                | Self::PickApp(_)
                | Self::ToggleAlwaysOpen
                | Self::CompressFormat(_)
                | Self::RenameMode(_)
                | Self::RenameWith(_)
        )
    }
}

pub struct Surfaces {
    hover: HashMap<Hover, (Fade, Fade)>,
    select: HashMap<PathBuf, Fade>,
    select_signature: (usize, u64),
    pub menu: Fade,
    pub menu_ghost: Option<Menu>,
    pub toast: Fade,
    pub toast_ghost: Option<Notice>,
    pub modal: Fade,
    pub modal_ghost: Option<Modal>,
    pub operations: Fade,
}

impl Surfaces {
    fn new() -> Self {
        Self {
            operations: Fade::asymmetric(false, Speed::SLIDE, Speed::FADE),
            hover: HashMap::new(),
            select: HashMap::new(),
            select_signature: (0, 0),
            menu: Fade::asymmetric(false, Speed::SLIDE, Speed::FADE),
            menu_ghost: None,
            toast: Fade::asymmetric(false, Speed::ARRIVE, Speed::FADE),
            toast_ghost: None,
            modal: Fade::asymmetric(false, Speed::EXPAND, Speed::FADE),
            modal_ghost: None,
        }
    }

    #[must_use]
    pub fn hover(&self, key: &Hover, now: Instant) -> f32 {
        self.hover.get(key).map_or(0.0, |(layer, _)| layer.progress(now))
    }

    #[must_use]
    pub fn lift(&self, key: &Hover, now: Instant) -> f32 {
        self.hover.get(key).map_or(0.0, |(_, lift)| lift.progress(now))
    }

    fn set_hover(&mut self, key: Hover, on: bool, now: Instant) {
        if on {
            for (other, (layer, lift)) in &mut self.hover {
                if other != &key {
                    layer.set(false, now);
                    lift.set(false, now);
                }
            }
        }
        let (layer, lift) = match self.hover.get_mut(&key) {
            Some(fades) => fades,
            None if on => self.hover.entry(key).or_insert_with(|| {
                (Fade::new(false, Speed::STATE), Fade::asymmetric(false, Speed::OVERSHOOT, Speed::SLIDE))
            }),
            None => return,
        };
        layer.set(on, now);
        lift.set(on, now);
    }

    #[must_use]
    pub fn selected(&self, path: &Path, now: Instant) -> f32 {
        self.select.get(path).map_or(0.0, |fade| fade.progress(now))
    }

    fn sync_selection(&mut self, selection: &HashSet<PathBuf>, now: Instant) {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hasher = BuildHasherDefault::<DefaultHasher>::default();
        let signature = (selection.len(), selection.iter().fold(0, |sum, path| sum ^ hasher.hash_one(path)));
        if signature == self.select_signature {
            return;
        }
        self.select_signature = signature;
        for path in selection {
            self.select.entry(path.clone()).or_insert_with(|| Fade::new(false, Speed::COLOR)).set(true, now);
        }
        for (path, fade) in &mut self.select {
            if !selection.contains(path) {
                fade.set(false, now);
            }
        }
    }

    fn clear_hover(&mut self, now: Instant) {
        for (layer, lift) in self.hover.values_mut() {
            layer.set(false, now);
            lift.set(false, now);
        }
    }

    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.hover.values().any(|(layer, lift)| layer.is_animating(now) || lift.is_animating(now))
            || self.select.values().any(|fade| fade.is_animating(now))
            || [&self.menu, &self.toast, &self.modal, &self.operations].into_iter().any(|fade| fade.is_animating(now))
    }

    fn prune(&mut self, now: Instant) {
        self.hover.retain(|_, (layer, lift)| !layer.is_settled_off(now) || !lift.is_settled_off(now));
        self.select.retain(|_, fade| !fade.is_settled_off(now));
        if self.menu.is_settled_off(now) {
            self.menu_ghost = None;
        }
        if self.toast.is_settled_off(now) {
            self.toast_ghost = None;
        }
        if self.modal.is_settled_off(now) {
            self.modal_ghost = None;
        }
    }
}

#[allow(clippy::struct_excessive_bools)] // Independent app state flags, not a state machine
pub struct App {
    pub theme: ThemeState,
    pub icons: IconTheme,
    pub lang: Lang,
    pub current: PathBuf,
    history: Vec<PathBuf>,
    history_index: usize,
    pub entries: Vec<FileEntry>,
    pub selection: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    cursor: Option<PathBuf>,
    last_click: Option<(PathBuf, Instant)>,
    pub clipboard: Option<FileClipboard>,
    pub view: ViewMode,
    pub sort: SortConfig,
    pub show_hidden: bool,
    pub search: Option<Search>,
    search_generation: Arc<AtomicU64>,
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
    refresh_pending: bool,
    pub chooser: Option<crate::chooser::State>,
    handles: Option<dnd::Handles>,
    pristine: Option<Instant>,
    dnd: Option<dnd::Link>,
    drag_arm: Option<DragArm>,
    scroll_y: f32,
    drop_target: Option<PathBuf>,
    pub jobs: Vec<Job>,
    next_job: u64,
    quit_requested: Option<Instant>,
    last_undo: Option<Undo>,
    thumbs: HashMap<ThumbKey, Option<PathBuf>>,
    thumbs_asked: HashSet<ThumbKey>,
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
    look: Look,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    history: Vec<PathBuf>,
    history_index: usize,
    focus: Option<PathBuf>,
}

impl Tab {
    fn at(id: u64, path: PathBuf) -> Self {
        Self { id, history: vec![path.clone()], path, history_index: 0, focus: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Renaming {
    pub path: PathBuf,
    pub text: String,
}

pub struct Launch(Box<dyn FnOnce() -> bool + Send>);

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Launch")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropAction {
    Move,
    Copy,
    Trash,
    Bookmark,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drag {
    pub paths: Vec<PathBuf>,
    pub at: Point,
    pub action: DropAction,
    folders: bool,
    dwell: Option<(PathBuf, Instant)>,
    elsewhere: Option<(PathBuf, bool)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Band {
    start: Option<Point>,
    end: Point,
    base: HashSet<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Search,
    Modal,
    Path,
}

#[derive(Debug, Clone, Copy, Default)]
struct DiskWatch {
    scan: Scan,
    live: bool,
    phones: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Scan {
    #[default]
    Idle,
    Running,
    Stale,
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

fn expire(id: u64) -> Task<Message> {
    Task::perform(blocking(|| std::thread::sleep(NOTICE_TIMEOUT)), move |_| Message::NoticeExpired(id))
}

fn new_window(target: PathBuf, token: Option<String>, lang: Lang) -> Task<Message> {
    run(move || Outcome {
        text: crate::fs::open_window(&target, token).err().map(|_| Key::NoNewWindow.text(lang).to_string()),
        ..Outcome::default()
    })
}

fn terminal(dir: PathBuf, lang: Lang) -> Task<Message> {
    run(move || Outcome {
        text: open_in_terminal(&dir).err().map(|_| Key::NoTerminal.text(lang).to_string()),
        ..Outcome::default()
    })
}

#[must_use]
pub(crate) fn volume_icon(volume: &Volume) -> Icon {
    if volume.removable { Icon::Usb } else { Icon::Drive }
}

fn requested_location() -> Option<PathBuf> {
    match crate::chooser::request() {
        Some(request) => request.current_folder.clone(),
        None => std::env::args().nth(1).and_then(|arg| path_from_arg(&arg)),
    }
}

fn start_location(requested: Option<PathBuf>) -> (PathBuf, Option<PathBuf>) {
    let fallback = home_dir().unwrap_or_else(|| PathBuf::from("/"));
    match requested {
        Some(path) if path.is_dir() => (path, None),
        Some(path) if path.exists() => (path.parent().map_or(fallback, Path::to_path_buf), Some(path)),
        _ => (fallback, None),
    }
}

fn job_label(op: Op, sources: &[PathBuf], lang: Lang) -> String {
    let what = match sources {
        [one] => format!("«{}»", file_name(one)),
        many => i18n::items_of(many.len(), lang),
    };
    let verb = match op {
        Op::Copy => Key::Copying,
        Op::Move => Key::Moving,
        Op::Delete => Key::Deleting,
        Op::Trash => Key::TrashingWhat,
        Op::Extract => Key::Extracting,
        Op::Compress(_) => Key::Compressing,
    };
    format!("{} {what}", verb.text(lang))
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy()).into_owned()
}

fn by_parent(paths: Vec<PathBuf>, fallback: &Path) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in paths {
        let parent = path.parent().map_or_else(|| fallback.to_path_buf(), Path::to_path_buf);
        match groups.iter_mut().find(|(dir, _)| *dir == parent) {
            Some((_, paths)) => paths.push(path),
            None => groups.push((parent, vec![path])),
        }
    }
    groups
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

impl App {
    pub fn new() -> (Self, Task<Message>) {
        Self::with_look(Look::load())
    }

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
            entries: Vec::new(),
            selection: HashSet::new(),
            anchor: None,
            cursor: None,
            last_click: None,
            clipboard: None,
            view: prefs.view,
            sort: prefs.sort,
            show_hidden: prefs.show_hidden,
            search: None,
            search_generation: Arc::new(AtomicU64::new(0)),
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
            refresh_pending: false,
            chooser: crate::chooser::request().cloned().map(crate::chooser::State::new),
            handles: None,
            pristine,
            dnd: None,
            drag_arm: None,
            scroll_y: 0.0,
            drop_target: None,
            jobs: Vec::new(),
            next_job: 0,
            quit_requested: None,
            last_undo: None,
            thumbs: HashMap::new(),
            thumbs_asked: HashSet::new(),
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

    fn open_as_dialog(&mut self) -> Task<Message> {
        let Some(chooser) = &self.chooser else {
            return Task::none();
        };
        self.view = ViewMode::List;
        self.motion = Surfaces::new();
        if chooser.request.mode != crate::chooser::Mode::Save {
            return Task::none();
        }
        let id = widgets::chooser::NAME_ID;
        Task::batch([operation::focus(id), operation::select_range(id, 0, chooser.name_stem())])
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

    fn volume_at(&self, path: &Path) -> Option<&Volume> {
        self.volumes.iter().find(|volume| volume.mount.as_deref() == Some(path))
    }

    #[must_use]
    pub fn volume(&self, object: &str) -> Option<&Volume> {
        self.volumes.iter().find(|volume| volume.object == object)
    }

    pub fn shown_bookmarks(&self) -> impl Iterator<Item = &Place> {
        self.bookmarks.iter().filter(|mark| !self.bookmarks_gone.contains(&mark.path) && !self.is_device(&mark.path))
    }

    #[must_use]
    pub fn is_device(&self, path: &Path) -> bool {
        self.drives.iter().any(|drive| drive.path == path)
            || self.volumes.iter().any(|volume| volume.mount.as_deref() == Some(path))
            || self.phones.iter().any(|phone| phone.mount.as_deref() == Some(path))
    }

    #[must_use]
    pub fn devices(&self) -> Vec<Device<'_>> {
        let (root, mounts) = self.drives.split_at(self.drives.len().min(1));
        root.iter()
            .map(Device::Place)
            .chain(self.volumes.iter().map(Device::Volume))
            .chain(mounts.iter().filter(|place| self.volume_at(&place.path).is_none()).map(Device::Place))
            .collect()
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

    fn fresh_bookmarks(&self) -> Vec<Place> {
        load_bookmarks().into_iter().filter(|mark| !self.places.iter().any(|place| place.path == mark.path)).collect()
    }

    #[must_use]
    pub fn iced_theme(&self) -> iced::Theme {
        self.theme.iced_theme()
    }

    #[must_use]
    pub fn in_trash(&self) -> bool {
        self.trash.contains(&self.current)
    }

    #[must_use]
    pub(crate) fn is_searching(&self) -> bool {
        self.search.as_ref().is_some_and(|search| !search.query.trim().is_empty())
    }

    #[must_use]
    pub(crate) fn is_cut(&self, path: &Path) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|clip| clip.action == ClipboardAction::Cut && clip.paths.iter().any(|cut| cut == path))
    }

    #[must_use]
    pub fn selected(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub(crate) fn selected_entries(&self) -> impl Iterator<Item = &FileEntry> {
        self.entries.iter().filter(|entry| self.selection.contains(&entry.path))
    }

    fn primary(&self) -> Option<PathBuf> {
        self.cursor
            .clone()
            .filter(|cursor| self.selection.contains(cursor))
            .or_else(|| self.selected().into_iter().next())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let awake = self.window.focused || !self.jobs.is_empty() || self.quit_requested.is_some();
        let mut subscriptions = vec![iced::time::every(if awake { POLL } else { IDLE_POLL }).map(|_| Message::Tick)];
        if self.motion.is_animating(Instant::now()) {
            subscriptions.push(window::frames().map(Message::Frame));
        }
        subscriptions.push(Subscription::run(crate::service::requests).map(Message::Service));
        subscriptions.push(Subscription::run(crate::fs::volumes::changes).map(|()| Message::VolumesChanged));
        subscriptions
            .push(Subscription::run_with(self.watched(), crate::fs::watch::changes).map(|()| Message::DirChanged));
        if let Some(handles) = self.handles {
            subscriptions.push(Subscription::run_with(handles, dnd::events).map(Message::Dnd));
        }
        subscriptions.push(iced::event::listen_with(window_events));
        if self.drag_arm.is_some() || self.band.is_some() || self.drag.is_some() {
            subscriptions.push(iced::event::listen_with(drag_motion));
        }
        if self.drag.is_some() {
            subscriptions.push(iced::time::every(DRAG_TICK).map(|_| Message::DragTick));
        }
        Subscription::batch(subscriptions)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let ends_rename = matches!(
            message,
            Message::Pressed(_)
                | Message::PressedBackground
                | Message::Navigate(_)
                | Message::GoHome
                | Message::Back
                | Message::Forward
                | Message::Up
                | Message::SetView(_)
                | Message::Move(..)
                | Message::ContextMenu(_)
                | Message::KeyMenu
                | Message::ToggleOptions
                | Message::NoticeChosen(_)
                | Message::NewTab(_)
                | Message::SelectTab(_)
                | Message::CloseTab(_)
                | Message::CloseCurrent
                | Message::NextTab(_)
        ) || matches!(message, Message::Scrolled(offset) if offset != self.scroll_y);
        if self.renaming.is_some() && ends_rename {
            let committed = self.commit_rename();
            if self.renaming.is_some() {
                let restore = if matches!(message, Message::Scrolled(_)) {
                    operation::scroll_to(
                        Id::new(FILES_ID),
                        iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(self.scroll_y) },
                    )
                } else {
                    Task::none()
                };
                return Task::batch([committed, restore]);
            }
            return Task::batch([committed, self.update(message)]);
        }
        let task = self.handle(message);
        self.surface_question();
        self.sync_motion(Instant::now());
        if let Some(link) = &self.dnd {
            link.set_accepting(!self.in_trash() && self.chooser.is_none());
        }
        task
    }

    fn sync_motion(&mut self, now: Instant) {
        if self.notice.is_none() && self.hover_target == Some(Hover::Toast) {
            self.hover_target = None;
        }
        let stale = self.menu.as_ref().is_some_and(|menu| {
            menu.highlight.is_some_and(|index| {
                widgets::menu::entries(self, menu).get(index).is_none_or(|entry| !entry.actionable())
            })
        });
        if let Some(menu) = self.menu.as_mut().filter(|_| stale) {
            menu.highlight = None;
        }
        let motion = &mut self.motion;
        motion.sync_selection(&self.selection, now);
        motion.menu.set(self.menu.is_some(), now);
        if self.menu.is_some() {
            motion.menu_ghost.clone_from(&self.menu);
        }
        motion.toast.set(self.notice.is_some(), now);
        if self.notice.is_some() {
            motion.toast_ghost.clone_from(&self.notice);
        }
        motion.modal.set(self.modal.is_some(), now);
        if self.modal.is_some() {
            motion.modal_ghost.clone_from(&self.modal);
        }
        if !matches!(self.modal, Some(Modal { dialog: Dialog::Properties(_), .. })) {
            self.sizing.store(true, Ordering::Relaxed);
        }
        self.operations &= self.jobs.len() > JOB_CARDS;
        let motion = &mut self.motion;
        motion.operations.set(self.operations, now);
        motion.prune(now);
    }

    #[must_use]
    pub fn hover(&self, key: &Hover) -> f32 {
        self.motion.hover(key, Instant::now())
    }

    #[must_use]
    pub fn selected_level(&self, path: &Path) -> f32 {
        if self.is_drop_target(path) { 1.0 } else { self.motion.selected(path, Instant::now()) }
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
    pub fn lift(&self, key: &Hover) -> f32 {
        self.motion.lift(key, Instant::now())
    }

    #[allow(clippy::too_many_lines)] // One arm per message; each arm delegates to a helper
    fn handle(&mut self, message: Message) -> Task<Message> {
        if self.chooser.is_some() && !message.chooser_allows() {
            return Task::none();
        }
        if let Some((focused, actions)) =
            self.modal.as_ref().and_then(|modal| modal.focused().map(|focused| (focused, modal.actions())))
        {
            let count = actions.len();
            let step = match &message {
                Message::OpenSelection => return self.handle(actions[focused].clone()),
                Message::TypeToSearch(text) if text == " " => return self.handle(actions[focused].clone()),
                Message::Move(Step::Left | Step::Up, _) | Message::ModalFocus(false) => Some(count - 1),
                Message::Move(Step::Right | Step::Down, _) | Message::ModalFocus(true) => Some(1),
                _ => None,
            };
            if let Some(step) = step
                && let Some(modal) = &mut self.modal
            {
                modal.focus = Some((focused + step) % count);
                return Task::none();
            }
        }
        if self.modal.is_some() && !message.passes_modal() {
            return Task::none();
        }
        if message.dismisses_menu() {
            self.menu = None;
        }
        match message {
            Message::Undo
            | Message::Duplicate
            | Message::Delete
            | Message::Trash
            | Message::Properties
            | Message::NewFolder
            | Message::Rename
                if self.renaming.is_some() || self.path_edit.is_some() => {}
            Message::Move(step, _) if self.menu.is_some() => return self.step_menu(step),
            Message::OpenSelection if self.menu.is_some() => return self.activate_menu(),
            Message::KeyMenu => return self.key_menu(),
            Message::Navigate(path) => return self.navigate(path),
            Message::GoHome => return home_dir().map_or_else(Task::none, |home| self.navigate(home)),
            Message::Reveal(path) => return self.reveal(vec![path]),
            Message::Back if self.history_index > 0 => {
                return self.jump(self.history_index - 1);
            }
            Message::Forward if self.history_index + 1 < self.history.len() => {
                return self.jump(self.history_index + 1);
            }
            Message::Up => {
                if let Some(parent) = self.current.parent().filter(|_| !self.trash.is_files_dir(&self.current)) {
                    let child = self.current.clone();
                    return self.navigate_select(parent.to_path_buf(), Some(child));
                }
            }
            Message::Reload | Message::DirChanged => return self.reload(),
            Message::ReloadExtensions => return self.load_extensions(),
            Message::Listed(listed) => return self.arrive(*listed),
            Message::Pressed(path) => return self.press(path),
            Message::Secondary(path) => {
                if !self.selection.contains(&path) {
                    self.select_only(path);
                }
                self.menu_target = Some(MenuKind::Selection);
            }
            Message::MenuTarget(kind) => {
                self.menu_target.get_or_insert(kind);
            }
            Message::PressedBackground => {
                self.menu = None;
                self.path_edit = None;
                if !self.modifiers.command() && !self.modifiers.shift() {
                    self.selection.clear();
                }
                self.band = Some(Band { start: None, end: Point::ORIGIN, base: self.selection.clone() });
            }
            Message::ContextMenu(at) => {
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
            }
            Message::MenuDetails(selected, offers, runnable) => {
                let current = selected == self.selected();
                if let Some(menu) = self.menu.as_mut().filter(|menu| current && menu.kind == MenuKind::Selection) {
                    menu.offers = offers;
                    menu.runnable = runnable;
                }
            }
            Message::RunAction(offer) => return self.run_action(*offer),
            Message::ExtensionsLoaded(extensions) => {
                self.extensions = extensions;
                if self.chooser.as_ref().is_some_and(|chooser| chooser.active_filter().is_some()) {
                    return Task::batch([self.reload(), self.request_thumbs()]);
                }
                return self.request_thumbs();
            }
            Message::ChooserName(name) => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.name = name;
                    chooser.confirm = None;
                }
            }
            Message::ChooserFilter(index) => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.set_filter(index);
                }
                return self.reload();
            }
            Message::ChooserChoice(index, value) => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.set_choice(index, value);
                }
            }
            Message::ChooserAccept => return self.chooser_accept(),
            Message::ChooserCancel => return quit(),
            Message::Thumb(key, thumb) => {
                self.thumbs.insert(key, thumb);
            }
            Message::FolderSize(path, total) => {
                if let Some(properties) = self.properties_mut().filter(|properties| properties.entry.path == path) {
                    properties.total = Some(total);
                }
            }
            Message::FolderContents(path, contents) => {
                if let Some(properties) = self.properties_mut().filter(|properties| properties.entry.path == path) {
                    properties.contents = contents;
                }
            }
            Message::Permission(bit) => self.toggle_permission(bit),
            Message::Executable => {
                if let Some(mode) = self.properties_mut().map(|properties| properties.entry.mode) {
                    let granted = if mode & 0o111 == 0 { (mode & 0o444) >> 2 | 0o100 } else { 0 };
                    self.toggle_permission((mode & 0o111) ^ granted);
                }
            }
            Message::Run(terminal) if !self.in_trash() => return self.run_selected(terminal),
            Message::PropertiesTab(tab) => {
                if let Some(Modal { dialog: Dialog::Properties(properties), .. }) = &mut self.modal {
                    properties.tab = tab;
                }
            }
            Message::VolumesChanged => {
                self.disk_watch.live = true;
                self.drives = mounted_drives(self.lang);
                return self.scan();
            }
            Message::Hover(key, on) => {
                if on {
                    self.hover_target = Some(key.clone());
                } else if self.hover_target.as_ref() == Some(&key) {
                    self.hover_target = None;
                }
                self.motion.set_hover(key, on, Instant::now());
            }
            Message::TerminalAt(dir) => return terminal(dir, self.lang),
            Message::NewWindow(dir) => {
                return new_window(dir.unwrap_or_else(|| self.current.clone()), None, self.lang);
            }
            Message::NewTab(dir) => return self.new_tab(dir.unwrap_or_else(|| self.current.clone())),
            Message::SelectTab(index) => return self.select_tab(index),
            Message::CloseTab(index) => return self.close_tab(index),
            Message::CloseCurrent if self.tabs.len() > 1 => return self.close_tab(self.active_tab),
            Message::CloseCurrent => return self.handle(Message::Quit),
            Message::NextTab(forward) => {
                let count = self.tabs.len();
                let step = if forward { 1 } else { count - 1 };
                return self.select_tab((self.active_tab + step) % count);
            }
            Message::MoveTab(from, to) => {
                if from < self.tabs.len() && to < self.tabs.len() && from != to {
                    let active = self.tabs[self.active_tab].id;
                    let moved = self.tabs.remove(from);
                    self.tabs.insert(to, moved);
                    self.active_tab = self.tabs.iter().position(|tab| tab.id == active).unwrap_or(0);
                }
            }
            Message::TabHover(index) => self.tab_hover = index,
            Message::PropertiesOf(path) => return self.properties_of(path),
            Message::CopyText(text) => return iced::clipboard::write(text),
            Message::CopyPath => {
                let paths = if self.selection.is_empty() { vec![self.current.clone()] } else { self.selected() };
                let text = paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n");
                return iced::clipboard::write(text);
            }
            Message::BookmarkHere => {
                if widgets::menu::bookmarkable(self, &self.current) {
                    return self.handle(Message::AddBookmark(self.current.clone()));
                }
            }
            Message::AddBookmark(path) => {
                return self.edit_bookmarks(|lines| {
                    lines.push(file_uri(&path));
                });
            }
            Message::RemoveBookmark(path) => {
                return self.edit_bookmarks(|lines| {
                    lines.retain(|line| {
                        let uri = line.split(' ').next().unwrap_or_default();
                        path_from_arg(uri).as_deref() != Some(path.as_path())
                    });
                });
            }
            Message::ToggleOptions => {
                self.menu_at = widgets::menu::options_at(self.window.size);
                self.menu = match &self.menu {
                    Some(Menu { kind: MenuKind::Options, .. }) => None,
                    _ => Some(Menu::new(MenuKind::Options, self.menu_at)),
                };
            }
            Message::CloseMenu | Message::Window(WindowAction::Drag) => self.menu = None,
            Message::MenuHover(index, inside) => return self.menu_hover(index, inside),
            Message::Menu(message) if matches!(*message, Message::SubMenu(_)) => {
                let Message::SubMenu(kind) = *message else { return Task::none() };
                return self.open_submenu(kind, false);
            }
            Message::Menu(message) => {
                self.menu = None;
                self.path_edit = None;
                return self.handle(*message);
            }
            Message::MenuStay(message) => {
                let open = self.menu.take();
                let task = self.handle(*message);
                if self.menu.is_none() {
                    self.menu = open;
                }
                return task;
            }
            Message::NoticeChosen(action) => {
                self.path_edit = None;
                return self.handle(match action {
                    NoticeAction::Undo => Message::Undo,
                    NoticeAction::Repair(object) => Message::Repair(object),
                });
            }
            Message::OpenSelection => return self.open_selection(),
            Message::SelectAll => {
                self.selection = self.entries.iter().map(|e| e.path.clone()).collect();
                self.anchor = self.entries.first().map(|entry| entry.path.clone());
                self.cursor = self.entries.last().map(|entry| entry.path.clone());
            }
            Message::Move(step, extend) => return self.step(step, extend),
            Message::SetView(view) => {
                self.view = view;
                self.save_prefs();
            }
            Message::SortBy(by) => {
                self.sort = SortConfig { by, ascending: self.sort.by != by || !self.sort.ascending };
                sort_entries(&mut self.entries, self.sort);
                self.save_prefs();
            }
            Message::SortKey(by) => {
                self.sort.by = by;
                sort_entries(&mut self.entries, self.sort);
                self.save_prefs();
            }
            Message::ToggleReverse => {
                self.sort.ascending = !self.sort.ascending;
                sort_entries(&mut self.entries, self.sort);
                self.save_prefs();
            }
            Message::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                self.save_prefs();
                return self.refresh_listing();
            }
            Message::ToggleSearch => {
                self.field = Some(Field::Search);
                return Task::batch([operation::focus(SEARCH_ID), operation::select_all(SEARCH_ID)]);
            }
            Message::TypeToSearch(text)
                if self.modal.is_none()
                    && self.path_edit.is_none()
                    && (self.search.is_some() || !text.trim().is_empty()) =>
            {
                let query = self.search.as_ref().map_or(text.clone(), |search| format!("{}{text}", search.query));
                return self.open_search(query);
            }
            Message::SearchChanged(query) => return self.set_query(query),
            Message::SearchResults(generation, mut found)
                if generation == self.search_generation.load(Ordering::Relaxed) =>
            {
                sort_entries(&mut found, self.sort);
                self.entries = found;
                self.filter_for_chooser();
                let listed: HashSet<&Path> = self.entries.iter().map(|entry| entry.path.as_path()).collect();
                self.selection.retain(|selected| listed.contains(selected.as_path()));
                self.forget_vanished();
                if let Some(search) = &mut self.search {
                    search.pending = false;
                }
            }
            Message::EditPath => {
                self.menu = None;
                self.field = Some(Field::Path);
                self.path_edit = Some(self.current.display().to_string());
                return Task::batch([operation::focus(PATH_ID), operation::select_all(PATH_ID)]);
            }
            Message::PathChanged(text) => self.path_edit = Some(text),
            Message::PathSubmitted => return self.submit_path(),
            Message::Cut => self.fill_clipboard(ClipboardAction::Cut),
            Message::Copy => self.fill_clipboard(ClipboardAction::Copy),
            Message::Paste => return self.paste(),
            Message::NewFolder | Message::NewFile | Message::NewFromTemplate(_) if self.in_trash() => {}
            Message::NewFolder => {
                if self.chooser.as_ref().is_some_and(|chooser| !chooser.new_folder_offered()) {
                    return Task::none();
                }
                let name = unique_path(
                    &self.current,
                    Key::NewFolder.text(self.lang).as_ref(),
                    false,
                    crate::fs::operations::occupied,
                );
                return self.prompt(Dialog::NewFolder, file_name(&name), None);
            }
            Message::NewFile => {
                let name = unique_path(
                    &self.current,
                    Key::UntitledFile.text(self.lang).as_ref(),
                    true,
                    crate::fs::operations::occupied,
                );
                return self.prompt(Dialog::NewFile, file_name(&name), None);
            }
            Message::Rename => return self.start_rename(),
            Message::RenameInput(text) => {
                if let Some(renaming) = &mut self.renaming {
                    renaming.text = text;
                }
            }
            Message::RenameSubmit => return self.commit_rename(),
            Message::Duplicate if !self.in_trash() => {
                let groups = by_parent(self.selected(), &self.current);
                let jobs: Vec<Task<Message>> =
                    groups.into_iter().map(|(dir, paths)| self.spawn_job(Op::Copy, paths, dir, false)).collect();
                return Task::batch(jobs);
            }
            Message::Extract if !self.in_trash() && archive::available() => {
                let archives: Vec<PathBuf> = self
                    .selected_entries()
                    .filter(|entry| !entry.is_dir && archive::is_archive(&entry.path))
                    .map(|entry| entry.path.clone())
                    .collect();
                let groups = by_parent(archives, &self.current);
                let jobs: Vec<Task<Message>> =
                    groups.into_iter().map(|(dir, paths)| self.spawn_job(Op::Extract, paths, dir, false)).collect();
                return Task::batch(jobs);
            }
            Message::Compress if !self.in_trash() && archive::available() => {
                let picked: Vec<(PathBuf, bool)> =
                    self.selected_entries().map(|entry| (entry.path.clone(), entry.is_dir)).collect();
                let name = match picked.as_slice() {
                    [] => return Task::none(),
                    [(one, is_dir)] => rename::split_name(&file_name(one), *is_dir).0.to_string(),
                    _ => Key::ArchiveName.text(self.lang).to_string(),
                };
                let paths = picked.into_iter().map(|(path, _)| path).collect();
                return self.prompt(Dialog::Compress { paths, format: Format::default() }, name, None);
            }
            Message::CompressFormat(picked) => {
                if let Some(Modal { dialog: Dialog::Compress { format, .. }, error, .. }) = &mut self.modal {
                    *format = picked;
                    *error = None;
                }
            }
            Message::RenameMode(by_replace) => {
                if let Some(Modal { dialog: Dialog::BatchRename { replace, .. }, input, error, .. }) = &mut self.modal
                    && *replace != by_replace
                {
                    *replace = by_replace;
                    *input = if by_replace { String::new() } else { String::from(rename::NAME_TOKEN) };
                    *error = None;
                    return Task::batch([operation::focus(MODAL_ID), operation::select_all(MODAL_ID)]);
                }
            }
            Message::RenameWith(text) => {
                if let Some(Modal { dialog: Dialog::BatchRename { with, .. }, error, .. }) = &mut self.modal {
                    *with = text;
                    *error = None;
                }
            }
            Message::InvertSelection => {
                let inverted: HashSet<PathBuf> = self
                    .entries
                    .iter()
                    .filter(|entry| !self.selection.contains(&entry.path))
                    .map(|entry| entry.path.clone())
                    .collect();
                self.selection = inverted;
                let edge = |entry: &&FileEntry| self.selection.contains(&entry.path);
                self.anchor = self.entries.iter().find(edge).map(|entry| entry.path.clone());
                self.cursor = self.entries.iter().rev().find(edge).map(|entry| entry.path.clone());
            }
            Message::SelectPattern if !self.entries.is_empty() => {
                return self.prompt(Dialog::SelectPattern, String::from("*"), None);
            }
            Message::CreateLink if !self.in_trash() => {
                let (paths, dir, prefix) = (self.selected(), self.current.clone(), Key::LinkTo.text(self.lang));
                let lang = self.lang;
                return run(move || {
                    let mut outcome = Outcome::default();
                    for path in &paths {
                        match crate::fs::create_link(path, &dir, prefix) {
                            Ok(link) => outcome.select.push(link),
                            Err(err) => outcome.text = Some(i18n::io_error(&err, lang)),
                        }
                    }
                    outcome
                });
            }
            Message::SubMenu(kind) => return self.open_submenu(kind, false),
            Message::SubMenuHover(index, inside) => {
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
            Message::SubMenuExpired(generation) => {
                if self.submenu_closing == Some(generation) {
                    self.submenu_closing = None;
                    if let Some(menu) = &mut self.menu {
                        menu.child = None;
                    }
                }
            }
            Message::NewFromTemplate(template) => {
                let name = file_name(&template);
                let stem = Path::new(&name).file_stem().map(|stem| stem.to_string_lossy().chars().count());
                return self.prompt(Dialog::NewFromTemplate(template), name, stem);
            }
            Message::OpenTemplates => {
                if let Some(dir) = templates_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    return self.navigate(dir);
                }
            }
            Message::ToggleTag(color) => return self.toggle_tag(color),
            Message::EditTags => {
                let paths = self.selected();
                let words =
                    self.selected_entries().next().map(|entry| tags::words(&entry.tags).join(", ")).unwrap_or_default();
                if !paths.is_empty() {
                    return self.prompt(Dialog::Tags(paths), words, None);
                }
            }
            Message::Zoom(step) => self.zoom(step),
            Message::SetZoom(level) => {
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
            Message::ToggleInspector => {
                self.inspector = !self.inspector;
                self.save_prefs();
            }
            Message::SearchHome => return self.search_home(),
            Message::ToggleColumn(column) => {
                if self.columns.contains(&column) {
                    self.columns.retain(|shown| *shown != column);
                } else {
                    self.columns.push(column);
                }
                self.save_prefs();
            }
            Message::ColumnPressed(column) => self.column_drag = Some(column),
            Message::BookmarkPressed(path) => self.bookmark_drag = Some(path),
            Message::ShowShortcuts => self.shortcuts_asked = self.modal.is_none(),
            Message::ToggleQueue => {
                self.queue = !self.queue;
                self.save_prefs();
                self.start_queued();
            }
            Message::Phones(phones) => {
                self.disk_watch.phones = false;
                self.phones = phones;
            }
            Message::OpenPhone(id) => {
                let Some(phone) = self.phones.iter().find(|phone| phone.id == id).cloned() else {
                    return Task::none();
                };
                if let Some(mount) = phone.mount.clone() {
                    return self.navigate(mount);
                }
                if !self.busy.insert(phone.id.clone()) {
                    return Task::none();
                }
                let lang = self.lang;
                let id = phone.id.clone();
                return Task::perform(
                    blocking(move || {
                        crate::fs::mtp::open(&phone).map_err(|err| match err {
                            crate::fs::mtp::OpenError::NoTool => Key::NoMtpTool.text(lang).to_string(),
                            crate::fs::mtp::OpenError::Failed(detail) => {
                                format!("{}: {detail}. {}", Key::CantOpenPhone.text(lang), Key::PhoneHint.text(lang))
                            }
                        })
                    }),
                    move |result| Message::PhoneOpened(id, result.unwrap_or_else(|| Err(String::new()))),
                );
            }
            Message::PhoneOpened(id, result) => {
                self.busy.remove(&id);
                let rescan = self.scan_phones();
                return match result {
                    Ok(path) => Task::batch([rescan, self.navigate(path)]),
                    Err(text) if text.is_empty() => rescan,
                    Err(text) => Task::batch([rescan, self.notify(text, None)]),
                };
            }
            Message::ClosePhone(id) => {
                let Some(phone) = self.phones.iter().find(|phone| phone.id == id).cloned() else {
                    return Task::none();
                };
                let leave = match (&phone.mount, home_dir()) {
                    (Some(mount), Some(home)) if self.current.starts_with(mount) => self.navigate(home),
                    _ => Task::none(),
                };
                let lang = self.lang;
                let closed = run(move || Outcome {
                    text: crate::fs::mtp::close(&phone)
                        .err()
                        .map(|err| format!("{} {err}", Key::CantUnmount.text(lang))),
                    ..Outcome::default()
                });
                return Task::batch([leave, closed, self.scan_phones()]);
            }
            Message::PasteText(text) => {
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    let name = format!("{}.txt", Key::PastedText.text(self.lang));
                    return self.save_pasted(name, text.into_bytes(), self.current.clone());
                }
            }
            Message::Trash => return self.trash_selection(),
            Message::Delete => {
                let paths = self.selected();
                if !paths.is_empty() {
                    return self.prompt(Dialog::Delete(paths), String::new(), None);
                }
            }
            Message::EmptyTrash if self.trash_count > 0 => {
                return self.prompt(Dialog::EmptyTrash, String::new(), None);
            }
            Message::Restore => return self.restore(self.selected()),
            Message::Properties => return self.properties(),
            Message::Terminal => {
                let dir = self
                    .primary()
                    .filter(|path| self.selection.len() == 1 && path.is_dir())
                    .unwrap_or_else(|| self.current.clone());
                return terminal(dir, self.lang);
            }
            Message::ModalInput(text) => {
                if let Some(modal) = &mut self.modal {
                    modal.input.clone_from(&text);
                    modal.error = None;
                }
                let open_with_data = self.modal.as_ref().and_then(|m| match &m.dialog {
                    Dialog::OpenWith { targets, chosen, .. } => Some((targets.clone(), chosen.clone())),
                    _ => None,
                });
                if let Some((targets, chosen)) = open_with_data {
                    let (matching, others) = self.open_with_apps(&targets, &text);
                    let all: Vec<_> = matching.into_iter().chain(others).collect();
                    let new_chosen = if all.iter().any(|app| app.id == chosen) {
                        None
                    } else {
                        Some(all.first().map_or_else(String::new, |app| app.id.clone()))
                    };
                    if let Some(new_chosen) = new_chosen
                        && let Some(modal) = &mut self.modal
                        && let Dialog::OpenWith { chosen: cur_chosen, .. } = &mut modal.dialog
                    {
                        *cur_chosen = new_chosen;
                    }
                }
            }
            Message::OpenWithDialog => {
                self.menu = None;
                let targets = self.targets();
                let files = targets.clone();
                if files.is_empty() {
                    return Task::none();
                }
                let mime = targets.first().map(|t| t.mime.clone()).filter(|m| targets.iter().all(|t| &t.mime == m));
                let (matching, others) = self.open_with_apps(&files, "");
                let chosen = matching.first().or_else(|| others.first()).map_or_else(String::new, |app| app.id.clone());
                return self.prompt(
                    Dialog::OpenWith { targets: files, mime, chosen, always: false },
                    String::new(),
                    None,
                );
            }
            Message::PickApp(id) => {
                if let Some(Modal { dialog: Dialog::OpenWith { chosen, .. }, .. }) = &mut self.modal {
                    *chosen = id;
                }
            }
            Message::ToggleAlwaysOpen => {
                if let Some(Modal { dialog: Dialog::OpenWith { always, .. }, .. }) = &mut self.modal {
                    *always = !*always;
                }
            }
            Message::ModalSubmit => return self.submit_modal(),
            Message::ModalCancel => self.dismiss_modal(),
            Message::Done(outcome) => return self.finish(outcome),
            Message::TemplateCreated(result) => {
                let open = self.modal.as_ref().is_some_and(|modal| matches!(modal.dialog, Dialog::NewFromTemplate(_)));
                return match result {
                    Ok(path) => {
                        if open {
                            self.modal = None;
                        }
                        Task::batch([self.start_survey(), self.show(path)])
                    }
                    Err(error) => match self.modal.as_mut().filter(|_| open) {
                        Some(modal) => {
                            modal.error = Some(error);
                            operation::focus(MODAL_ID)
                        }
                        None => self.notify(error, None),
                    },
                };
            }
            Message::RevealModal => {
                if let Some(modal) = &mut self.modal {
                    modal.shown = !modal.shown;
                }
                return Task::none();
            }
            Message::DismissNotice(id) => {
                if self.notice.as_ref().is_some_and(|notice| notice.id == id) {
                    self.notice = None;
                }
            }
            Message::NoticeExpired(id) if self.notice.as_ref().is_some_and(|notice| notice.id == id) => {
                if self.hover_target == Some(Hover::Toast) || self.operations_shown() {
                    return expire(id);
                }
                self.notice = None;
            }
            Message::Undo => {
                if self.notice.as_ref().is_some_and(|notice| notice.action == Some(NoticeAction::Undo)) {
                    self.notice = None;
                }
                if let Some(undo) = self.last_undo.take() {
                    return self.undo(undo);
                }
            }
            Message::Job(id, event) => return self.on_job(id, event),
            Message::JobCancel(id) => {
                if let Some(index) = self.jobs.iter().position(|job| job.id == id && job.launch.is_some()) {
                    self.jobs.remove(index);
                    self.sync_dock();
                } else if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                    job.stop();
                }
            }
            Message::Resolve(choice) => self.resolve(choice),
            Message::Service(request) => return self.serve(request),
            Message::ToggleForAll => {
                if let Some(Modal { dialog: Dialog::Conflict { for_all, .. }, .. }) = &mut self.modal {
                    *for_all = !*for_all;
                }
            }
            Message::Volumes(volumes) => {
                let stale = std::mem::take(&mut self.disk_watch.scan) == Scan::Stale;
                if volumes != self.volumes {
                    self.volumes = volumes;
                    self.drives = mounted_drives(self.lang);
                }
                if stale {
                    return self.scan();
                }
            }
            Message::Mount(object, read_only) => return self.mount(&object, read_only),
            Message::Unmount(object) => return self.disk_job(&object, DiskAction::Unmount),
            Message::Eject(object) => return self.disk_job(&object, DiskAction::Eject),
            Message::Repair(object) => {
                self.notice = None;
                if self.volume(&object).is_some() {
                    return self.prompt(Dialog::Repair(object), String::new(), None);
                }
            }
            Message::Disk(outcome) => return self.disk_done(*outcome),
            Message::Modifiers(modifiers) => self.modifiers = modifiers,
            Message::PaneResized(size) => self.pane = size,
            Message::Tick => return self.poll(),
            Message::Escape => return self.escape(),
            Message::Quit if self.jobs.is_empty() => return quit(),
            Message::Quit if self.quit_requested.is_none() => return self.prompt(Dialog::Quit, String::new(), None),
            Message::Handles(handles) => self.handles = handles,
            Message::Dnd(event) => return self.on_dnd(event),
            Message::Scrolled(offset) => self.scroll_y = offset,
            Message::Cursor(at) => {
                self.drag_motion(at);
                self.band_motion(at);
            }
            Message::Released => {
                self.drag_arm = None;
                self.band = None;
                if let Some(path) = self.pending_select.take().filter(|_| self.drag.is_none()) {
                    self.select_only(path);
                }
                let released = if let Some(column) = self.column_drag.take() {
                    self.column_released(column)
                } else if let Some(path) = self.bookmark_drag.take() {
                    self.bookmark_released(path)
                } else {
                    self.release()
                };
                return Task::batch([released, probe_focus()]);
            }
            Message::DragTick => return self.drag_tick(),
            Message::FocusProbe => return probe_focus(),
            Message::FieldFocus(field, focused) => {
                if focused {
                    self.field = Some(field);
                } else if self.field == Some(field) {
                    self.field = None;
                }
            }
            Message::Surveyed(Some(survey)) => return self.surveyed(*survey),
            Message::JobPause(id) => {
                if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                    let paused = !job.pause.load(Ordering::Relaxed);
                    job.pause.store(paused, Ordering::Relaxed);
                    job.meter.pause(paused);
                }
            }
            Message::PauseAll => {
                let paused = !self.all_paused();
                for job in self.jobs.iter_mut().filter(|job| job.launch.is_none()) {
                    job.pause.store(paused, Ordering::Relaxed);
                    job.meter.pause(paused);
                }
            }
            Message::StopAll => {
                self.jobs.retain(|job| job.launch.is_none());
                self.jobs.iter_mut().for_each(Job::stop);
                self.operations = false;
                self.sync_dock();
            }
            Message::JobStartNow(id) => {
                if let Some(index) = self.jobs.iter().position(|job| job.id == id && job.launch.is_some()) {
                    self.launch_job(index);
                }
            }
            Message::ToggleOperations => self.operations = !self.operations && self.jobs.len() > JOB_CARDS,
            Message::ModalFocus(forward)
                if matches!(self.modal, Some(Modal { dialog: Dialog::BatchRename { replace: true, .. }, .. })) =>
            {
                return if forward { operation::focus_next() } else { operation::focus_previous() };
            }
            Message::Back
            | Message::Forward
            | Message::EmptyTrash
            | Message::Duplicate
            | Message::CreateLink
            | Message::Extract
            | Message::Compress
            | Message::SelectPattern
            | Message::Run(_)
            | Message::TypeToSearch(_)
            | Message::SearchResults(..)
            | Message::NoticeExpired(_)
            | Message::Quit
            | Message::Surveyed(None)
            | Message::Frame(_)
            | Message::Window(_)
            | Message::ModalFocus(_) => {}
        }
        Task::none()
    }

    #[must_use]
    pub fn view(&self) -> Element<'_, Message> {
        widgets::window(self)
    }

    #[must_use]
    pub const fn is_quitting(&self) -> bool {
        self.quit_requested.is_some()
    }

    #[must_use]
    pub const fn is_idle(&self) -> bool {
        !self.window.focused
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
    pub fn usage_of(&self, mount: &Path) -> Option<f32> {
        let &(free, total) = self.usage.get(mount)?;
        (total > 0).then(|| 1.0 - free as f32 / total as f32)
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

    pub fn follow_window(&mut self, window: Window) {
        if self.window.focused && !window.focused {
            self.modifiers = Modifiers::empty();
        }
        self.window = window;
    }

    #[must_use]
    pub fn focused_field(&self) -> Option<Field> {
        self.field.filter(|field| match field {
            Field::Search => true,
            Field::Modal => self.modal.is_some(),
            Field::Path => self.path_edit.is_some(),
        })
    }

    #[must_use]
    pub fn is_search_focused(&self) -> bool {
        self.focused_field() == Some(Field::Search)
    }

    #[must_use]
    pub fn corner(&self) -> f32 {
        self.window.corner()
    }

    #[must_use]
    pub(crate) fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    #[must_use]
    pub(crate) fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    fn list(&mut self, path: PathBuf, arrival: Arrival, select: Option<PathBuf>) -> Task<Message> {
        if arrival != Arrival::Refresh {
            self.nav_generation += 1;
            self.navigating = true;
            self.refresh_pending = false;
        } else if self.navigating {
            self.refresh_pending = true;
            return Task::none();
        }
        self.listing_revision += 1;
        let generation = self.nav_generation;
        let revision = self.listing_revision;
        let (hidden, sort, lang) = (self.show_hidden, self.sort, self.lang);
        let dir = path.clone();
        let merged = (path == self.trash.files()).then(|| (self.trash.clone(), self.mounts()));
        Task::perform(
            blocking(move || {
                let elsewhere: Vec<PathBuf> = merged
                    .map(|(trash, mounts)| trash.on_volumes(&mounts).iter().map(Trash::files).collect())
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
                    select,
                    result: result.unwrap_or_else(|| Err(String::new())),
                }))
            },
        )
    }

    fn arrive(&mut self, listed: Listed) -> Task<Message> {
        if listed.generation != self.nav_generation {
            return Task::none();
        }
        let refresh = listed.arrival == Arrival::Refresh;
        if refresh
            && (listed.revision != self.listing_revision
                || self.navigating
                || listed.path != self.current
                || self.is_searching())
        {
            return Task::none();
        }
        if !refresh {
            self.navigating = false;
        }
        let (entries, free) = match listed.result {
            Ok(found) => found,
            Err(_) if refresh => return Task::none(),
            Err(text) => {
                if let Arrival::Jump(index) = listed.arrival {
                    self.history.remove(index);
                    if index <= self.history_index {
                        self.history_index = self.history_index.saturating_sub(1);
                    }
                }
                let refresh = if std::mem::take(&mut self.refresh_pending) { self.reload() } else { Task::none() };
                return Task::batch([self.notify(text, None), refresh]);
            }
        };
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
        self.entries = entries;
        self.filter_for_chooser();
        self.free_bytes = free;
        self.forget_vanished();
        if !refresh {
            let current = &self.current;
            self.thumbs.retain(|(path, _), _| path.parent() == Some(current.as_path()));
            self.thumbs_asked.clear();
            self.thumb_generation.fetch_add(1, Ordering::Relaxed);
        }
        let thumbs = self.request_thumbs();
        let refresh = if std::mem::take(&mut self.refresh_pending) { self.reload() } else { Task::none() };
        match listed.select.filter(|path| self.index_of(path).is_some()) {
            Some(path) => {
                self.select_only(path);
                let more: Vec<PathBuf> = std::mem::take(&mut self.reveal_more)
                    .into_iter()
                    .filter(|extra| self.index_of(extra).is_some())
                    .collect();
                self.selection.extend(more);
                Task::batch([thumbs, self.reveal_cursor(), refresh])
            }
            None => Task::batch([thumbs, refresh]),
        }
    }

    fn forget_vanished(&mut self) {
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
    pub fn cursor(&self) -> Option<&Path> {
        self.cursor.as_deref()
    }

    #[must_use]
    pub fn anchor(&self) -> Option<&Path> {
        self.anchor.as_deref()
    }

    fn mounts(&self) -> Vec<PathBuf> {
        self.drives
            .iter()
            .map(|place| place.path.clone())
            .chain(self.volumes.iter().filter_map(|volume| volume.mount.clone()))
            .collect()
    }

    fn start_survey(&self) -> Task<Message> {
        if self.surveying.swap(true, Ordering::AcqRel) {
            return Task::none();
        }
        let (trash, mounts, current) = (self.trash.clone(), self.mounts(), self.current.clone());
        let marks: Vec<PathBuf> = self.bookmarks.iter().map(|mark| mark.path.clone()).collect();
        let done = Arc::clone(&self.surveying);
        let look = move || {
            let mut found = survey(&trash, &mounts, current);
            found.gone = marks.into_iter().filter(|mark| !mark.is_dir()).collect();
            found
        };
        Task::perform(blocking(look), move |found| {
            done.store(false, Ordering::Release);
            Message::Surveyed(found.map(Box::new))
        })
    }

    fn surveyed(&mut self, survey: Survey) -> Task<Message> {
        self.trash_count = survey.trash_count;
        self.trash_elsewhere = survey.elsewhere;
        self.usage = survey.usage.into_iter().collect();
        self.bookmarks_gone = survey.gone.into_iter().collect();
        match survey.fallback {
            Some(fallback) if survey.current == self.current => self.navigate(fallback),
            _ => Task::none(),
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

    fn reload(&mut self) -> Task<Message> {
        let survey = self.start_survey();
        if let Some(search) = &self.search
            && !search.query.trim().is_empty()
        {
            let query = search.query.clone();
            return Task::batch([survey, self.set_query(query)]);
        }
        Task::batch([survey, self.list(self.current.clone(), Arrival::Refresh, None)])
    }

    fn show(&mut self, path: PathBuf) -> Task<Message> {
        if self.is_searching() {
            return self.refresh_listing();
        }
        self.list(self.current.clone(), Arrival::Refresh, Some(path))
    }

    fn refresh_listing(&mut self) -> Task<Message> {
        match self.search.as_ref().map(|search| search.query.clone()) {
            Some(query) if !query.trim().is_empty() => self.set_query(query),
            _ => self.reload(),
        }
    }

    fn navigate(&mut self, path: PathBuf) -> Task<Message> {
        self.navigate_select(path, None)
    }

    fn navigate_select(&mut self, path: PathBuf, select: Option<PathBuf>) -> Task<Message> {
        if !path.is_dir() {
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

    fn jump(&mut self, index: usize) -> Task<Message> {
        let target = self.history[index].clone();
        let select = Some(self.current.clone()).filter(|previous| previous.parent() == Some(target.as_path()));
        self.list(target, Arrival::Jump(index), select)
    }

    fn enter(&mut self, path: PathBuf) {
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

    fn select_only(&mut self, path: PathBuf) {
        self.selection.clear();
        self.selection.insert(path.clone());
        self.place_cursor(path);
    }

    fn place_cursor(&mut self, path: PathBuf) {
        self.anchor = Some(path.clone());
        self.cursor = Some(path);
    }

    fn press(&mut self, path: PathBuf) -> Task<Message> {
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

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.entries.iter().position(|entry| entry.path == path)
    }

    fn range_to(&self, path: &Path) -> Option<Vec<PathBuf>> {
        let from = self.index_of(self.anchor.as_deref()?)?;
        let to = self.index_of(path)?;
        Some(self.entries[from.min(to)..=from.max(to)].iter().map(|entry| entry.path.clone()).collect())
    }

    fn step(&mut self, step: Step, extend: bool) -> Task<Message> {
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
                self.selection = range.into_iter().collect();
                self.cursor = Some(path);
            }
            None => self.select_only(path),
        }
        self.reveal_cursor()
    }

    fn reveal_cursor(&self) -> Task<Message> {
        let Some(index) = self.cursor.as_deref().and_then(|cursor| self.index_of(cursor)) else {
            return Task::none();
        };
        let (top, bottom) = self.metrics().span(self.view, index, self.pane.width);
        glide_sdk::widget::reveal(Id::new(FILES_ID), top, bottom)
    }

    fn cursor_point(&self) -> Point {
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

    #[must_use]
    pub fn content_top(&self) -> f32 {
        let banner = if self.in_trash() { widgets::TRASH_BANNER + 1.0 } else { 0.0 };
        let tabs = if self.tabs_shown() { widgets::TAB_STRIP + 1.0 } else { 0.0 };
        CONTENT_TOP + tabs + banner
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

    fn new_tab(&mut self, dir: PathBuf) -> Task<Message> {
        self.park();
        self.next_tab += 1;
        let index = (self.active_tab + 1).min(self.tabs.len());
        self.tabs.insert(index, Tab::at(self.next_tab, dir));
        self.unpark(index)
    }

    fn select_tab(&mut self, index: usize) -> Task<Message> {
        if index == self.active_tab || index >= self.tabs.len() {
            return Task::none();
        }
        self.park();
        self.unpark(index)
    }

    fn close_tab(&mut self, index: usize) -> Task<Message> {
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

    fn key_menu(&mut self) -> Task<Message> {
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

    fn open_submenu(&mut self, kind: MenuKind, keyboard: bool) -> Task<Message> {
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

    fn menu_hover(&mut self, index: usize, inside: bool) -> Task<Message> {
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

    fn close_submenu(&mut self) -> bool {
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

    fn step_menu(&mut self, step: Step) -> Task<Message> {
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

    fn activate_menu(&mut self) -> Task<Message> {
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

    fn chooser_pick(&mut self, path: PathBuf) -> Task<Message> {
        let saving = self.chooser.as_ref().is_some_and(|chooser| chooser.request.mode == crate::chooser::Mode::Save);
        if saving {
            if let Some(chooser) = self.chooser.as_mut() {
                chooser.name = file_name(&path);
            }
        } else {
            self.select_only(path);
        }
        self.chooser_accept()
    }

    fn chooser_accept(&mut self) -> Task<Message> {
        use crate::chooser::Mode;
        let Some(chooser) = self.chooser.as_ref() else {
            return Task::none();
        };
        let selected = self.selected();
        let request = &chooser.request;
        let mut picked: Vec<PathBuf> = match request.mode {
            Mode::Open if request.directory => {
                let folders: Vec<PathBuf> = selected.into_iter().filter(|path| path.is_dir()).collect();
                if folders.is_empty() { vec![self.current.clone()] } else { folders }
            }
            Mode::Open => {
                let files: Vec<PathBuf> = selected.iter().filter(|path| !path.is_dir()).cloned().collect();
                if files.is_empty() {
                    return match selected.as_slice() {
                        [folder] => self.navigate(folder.clone()),
                        _ => Task::none(),
                    };
                }
                files
            }
            Mode::Save => {
                let name = chooser.name.trim().to_string();
                if !crate::chooser::valid_name(&name) {
                    return self.notify(Key::ChooserBadName.text(self.lang).to_string(), None);
                }
                let target = self.current.join(&name);
                if target.is_dir() {
                    return self.navigate(target);
                }
                if target.exists() && chooser.confirm.as_ref() != Some(&target) {
                    return self.prompt(Dialog::Replace(target), String::new(), None);
                }
                vec![target]
            }
            Mode::SaveFiles => {
                let folder = match selected.as_slice() {
                    [folder] if folder.is_dir() => folder.clone(),
                    _ => self.current.clone(),
                };
                if !request.files.iter().all(|name| crate::chooser::valid_name(name)) {
                    return self.notify(Key::ChooserBadName.text(self.lang).to_string(), None);
                }
                request
                    .files
                    .iter()
                    .map(|name| {
                        unique_path(&folder, std::ffi::OsStr::new(name.trim()), true, crate::fs::operations::occupied)
                    })
                    .collect()
            }
        };
        if request.mode == Mode::Open && !request.multiple {
            picked.truncate(1);
        }
        let response = crate::chooser::Response {
            uris: picked.iter().map(|path| crate::fs::file_uri(path)).collect(),
            filter: chooser.filter,
            choices: chooser.answered_choices(),
        };
        crate::chooser::finish(&response);
        quit()
    }

    fn filter_for_chooser(&mut self) {
        let Some(chooser) = self.chooser.as_ref() else {
            return;
        };
        let db = &self.extensions.mime;
        self.entries.retain(|entry| chooser.shows(&entry.path, entry.is_dir, db));
    }

    fn open_selection(&mut self) -> Task<Message> {
        if self.chooser.is_some() {
            let selected = self.selected();
            if let [folder] = selected.as_slice()
                && folder.is_dir()
                && !self.chooser.as_ref().is_some_and(crate::chooser::State::picks_folders)
            {
                return self.navigate(folder.clone());
            }
            return self.chooser_accept();
        }
        let selected = self.selected();
        match selected.as_slice() {
            [] => Task::none(),
            [single] if single.is_dir() => self.navigate(single.clone()),
            _ => self.open_files(selected.into_iter().filter(|p| !p.is_dir()).collect()),
        }
    }

    fn open_files(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let lang = self.lang;
        let mut groups: Vec<(Option<Run>, Vec<Target>)> = Vec::new();
        let mut unpacked: Vec<PathBuf> = Vec::new();
        let mut started: Vec<Task<Message>> = Vec::new();
        for path in paths.into_iter().take(OPEN_LIMIT) {
            let target = self.extensions.target(&path, false);
            let app = self.extensions.apps_for(std::slice::from_ref(&target)).first().map(|app| app.run());
            if app.is_none() && archive::available() && archive::is_archive(&path) && !self.in_trash() {
                unpacked.push(path);
                continue;
            }
            let program = run::probe(&path).filter(|found| match found.kind {
                run::Kind::Program => true,
                run::Kind::Launcher => found.allowed || app.is_none(),
                run::Kind::Script => false,
            });
            if let Some(runnable) = program.filter(|_| !self.in_trash()) {
                started.push(self.start_runnable(path, runnable, false));
                continue;
            }
            match groups.iter_mut().find(|(run, _)| run.is_some() && *run == app) {
                Some((_, targets)) => targets.push(target),
                None => groups.push((app, vec![target])),
            }
        }
        let cwd = self.current.clone();
        let mut tasks: Vec<Task<Message>> = by_parent(unpacked, &cwd)
            .into_iter()
            .map(|(dir, archives)| self.spawn_job(Op::Extract, archives, dir, false))
            .collect();
        tasks.extend(started);
        tasks.extend(groups.into_iter().map(|(app, targets)| {
            let cwd = cwd.clone();
            run(move || {
                let opened = match app {
                    Some(run) => run.launch(&targets, &cwd),
                    None => open_with_default(&targets[0].path),
                };
                Outcome {
                    text: opened
                        .err()
                        .map(|_| format!("{} «{}»", Key::CantOpen.text(lang), file_name(&targets[0].path))),
                    ..Outcome::default()
                }
            })
        }));
        Task::batch(tasks)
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

    fn targets(&self) -> Vec<Target> {
        let sniff = self.selection.len() <= SNIFF_LIMIT;
        self.selected_entries()
            .map(|entry| {
                if sniff {
                    self.extensions.target(&entry.path, entry.is_dir)
                } else {
                    self.extensions.target_named(&entry.path, entry.is_dir)
                }
            })
            .collect()
    }

    fn open_with_offers(&self, targets: &[Target]) -> Vec<Offer> {
        let folders = targets.iter().any(|target| target.mime == crate::fs::mime::DIRECTORY);
        let mut apps = self.extensions.listed_apps_for(targets);
        if apps.is_empty() && !folders {
            let text_target = Target { path: PathBuf::new(), mime: String::from("text/plain") };
            apps = self.extensions.listed_apps_for(&[text_target]);
        }
        if apps.is_empty() {
            apps = self.extensions.all_listed_apps();
        }
        apps.iter()
            .take(OPEN_WITH_LIMIT)
            .map(|app| Offer { label: app.name.clone(), group: None, run: app.run() })
            .collect()
    }

    fn run_action(&mut self, offer: Offer) -> Task<Message> {
        if let Run::SetDefault { mime, app } = &offer.run {
            let targets = self.targets();
            return self.apply_default_and_open(Some(mime.clone()), app, targets);
        }
        let targets = self.targets();
        let cwd = self.current.clone();
        let lang = self.lang;
        run(move || Outcome {
            text: offer
                .run
                .launch(&targets, &cwd)
                .err()
                .map(|_| format!("{} «{}»", Key::CantRun.text(lang), offer.label)),
            ..Outcome::default()
        })
    }

    fn apply_default_and_open(&mut self, mime: Option<String>, app_id: &str, targets: Vec<Target>) -> Task<Message> {
        let app = self.extensions.apps.iter().find(|app| app.id == app_id).cloned();
        if let Some(mime) = &mime {
            Arc::make_mut(&mut self.extensions).set_default(mime, app_id);
        }
        let cwd = self.current.clone();
        let lang = self.lang;
        let app_id_owned = app_id.to_string();
        let is_default = mime.is_some();
        let task = run(move || {
            let mut text = None;
            if let Some(mime) = &mime
                && let Err(err) = crate::fs::actions::set_default_app(mime, &app_id_owned)
            {
                text = Some(i18n::io_error(&err, lang));
            }
            if let Some(app) = &app
                && !targets.is_empty()
                && let Err(_) = app.run().launch(&targets, &cwd)
            {
                text.get_or_insert_with(|| format!("{} «{}»", Key::CantRun.text(lang), app.name));
            }
            Outcome { text, ..Outcome::default() }
        });
        if is_default { task.chain(Task::done(Message::ReloadExtensions)) } else { task }
    }

    #[must_use]
    pub(crate) fn open_with_apps<'a>(
        &'a self, targets: &[Target], query: &str,
    ) -> (Vec<&'a crate::fs::DesktopApp>, Vec<&'a crate::fs::DesktopApp>) {
        let matching = self.extensions.listed_apps_for(targets);
        let mut seen = HashSet::new();
        for app in &matching {
            seen.insert(app.exec.as_str());
        }
        let all = self.extensions.all_listed_apps();
        let query = query.trim().to_lowercase();
        let filter = |app: &&crate::fs::DesktopApp| {
            if query.is_empty() {
                true
            } else {
                app.name.to_lowercase().contains(&query)
                    || app.id.to_lowercase().contains(&query)
                    || app.exec.to_lowercase().contains(&query)
            }
        };
        let matching_filtered: Vec<_> = matching.into_iter().filter(filter).collect();
        let other_filtered: Vec<_> =
            all.into_iter().filter(|app| !seen.contains(app.exec.as_str())).filter(filter).collect();
        (matching_filtered, other_filtered)
    }

    fn load_extensions(&mut self) -> Task<Message> {
        self.extensions_stamp = self.roots.stamp();
        let roots = self.roots.clone();
        let lang = self.lang;
        Task::perform(blocking(move || Extensions::load(&roots, lang)), |loaded| {
            Message::ExtensionsLoaded(Arc::new(loaded.unwrap_or_default()))
        })
    }

    fn open_search(&mut self, query: String) -> Task<Message> {
        self.menu = None;
        self.path_edit = None;
        self.field = Some(Field::Search);
        Task::batch([self.set_query(query), operation::focus(SEARCH_ID), operation::move_cursor_to_end(SEARCH_ID)])
    }

    fn close_search(&mut self) -> Task<Message> {
        self.search = None;
        if self.field == Some(Field::Search) {
            self.field = None;
        }
        self.search_generation.fetch_add(1, Ordering::Relaxed);
        self.reload()
    }

    fn search_home(&mut self) -> Task<Message> {
        let query = self.search.as_ref().map(|search| search.query.clone()).unwrap_or_default();
        let Some(home) = home_dir().filter(|home| *home != self.current && !query.trim().is_empty()) else {
            return Task::none();
        };
        self.nav_generation += 1;
        self.navigating = false;
        self.refresh_pending = false;
        self.enter(home.clone());
        self.history.truncate(self.history_index + 1);
        self.history.push(home);
        self.history_index = self.history.len() - 1;
        self.entries.clear();
        self.free_bytes = None;
        self.set_query(query)
    }

    fn set_query(&mut self, query: String) -> Task<Message> {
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

    fn submit_path(&mut self) -> Task<Message> {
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

    fn fill_clipboard(&mut self, action: ClipboardAction) {
        let paths = self.selected();
        if !paths.is_empty() && !self.in_trash() {
            if let Some(link) = &self.dnd {
                link.send(dnd::Command::SetSelection { paths: paths.clone(), cut: action == ClipboardAction::Cut });
            }
            self.clipboard = Some(FileClipboard { action, paths });
        }
    }

    fn paste(&mut self) -> Task<Message> {
        if self.in_trash() {
            return Task::none();
        }
        match (self.clipboard.clone(), &self.dnd) {
            (Some(clipboard), _) => self.paste_into(clipboard, self.current.clone(), true),
            (None, Some(link)) => {
                link.send(dnd::Command::Paste(self.current.clone()));
                Task::none()
            }
            (None, None) => iced::clipboard::read().map(Message::PasteText),
        }
    }

    fn serve(&mut self, request: crate::service::Request) -> Task<Message> {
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

    fn reveal(&mut self, mut paths: Vec<PathBuf>) -> Task<Message> {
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

    fn request_thumbs(&mut self) -> Task<Message> {
        let thumbnailers = Arc::clone(&self.extensions.thumbnailers);
        let wanted: Vec<(ThumbKey, String)> = self
            .entries
            .iter()
            .filter(|entry| !entry.is_dir)
            .map(thumb_key)
            .filter(|key| !self.thumbs.contains_key(key) && !self.thumbs_asked.contains(key))
            .map(|key| {
                let mime = self.extensions.mime.of_name(&key.0, false);
                (key, mime)
            })
            .filter(|(_, mime)| crate::fs::thumbs::can_thumbnail(mime, &thumbnailers))
            .collect();
        if wanted.is_empty() {
            return Task::none();
        }
        let requests = wanted
            .into_iter()
            .map(|(key, mime)| {
                let path = key.0.clone();
                self.thumbs_asked.insert(key);
                (path, mime)
            })
            .collect();
        let generation = self.thumb_generation.load(Ordering::Relaxed);
        let modified: HashMap<PathBuf, Option<SystemTime>> =
            self.entries.iter().map(|entry| (entry.path.clone(), entry.modified)).collect();
        let stream = crate::fs::thumbs::generate(requests, &thumbnailers, &self.thumb_generation, generation);
        Task::run(stream, move |(path, thumb)| {
            let stamp = modified.get(&path).copied().flatten();
            Message::Thumb((path, stamp), thumb)
        })
    }

    #[must_use]
    pub fn thumbnail(&self, entry: &FileEntry) -> Option<&PathBuf> {
        self.thumbs.get(&thumb_key(entry))?.as_ref()
    }

    fn save_prefs(&self) {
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
    pub fn metrics(&self) -> Metrics {
        Metrics::new(self.grid_zoom, self.list_zoom)
    }

    #[must_use]
    pub(crate) fn bookmark_drop_offered(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.folders && drag.paths.iter().any(|path| !self.is_bookmarked(path)))
    }

    #[must_use]
    pub(crate) fn bookmark_drop_active(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.action == DropAction::Bookmark)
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
    pub(crate) fn is_column_target(&self, column: ListColumn) -> bool {
        self.column_drag.is_some_and(|dragged| dragged != column) && self.hover_target == Some(Hover::Column(column))
    }

    #[must_use]
    pub fn all_paused(&self) -> bool {
        let mut running = self.jobs.iter().filter(|job| job.launch.is_none()).peekable();
        running.peek().is_some() && running.all(|job| job.meter.is_paused())
    }

    #[must_use]
    pub fn operations_shown(&self) -> bool {
        self.operations && self.jobs.len() > JOB_CARDS
    }

    fn admitted(&self, wanted: &[u64]) -> bool {
        let running: Vec<&[u64]> =
            self.jobs.iter().filter(|job| job.launch.is_none()).map(|job| job.devices.as_slice()).collect();
        crate::fs::jobs::admits(&running, wanted, self.queue)
    }

    fn start_queued(&mut self) {
        let mut index = 0;
        while index < self.jobs.len() {
            let waiting = self.jobs[index].launch.is_some();
            if !waiting || !self.admitted(&self.jobs[index].devices) {
                index += 1;
                continue;
            }
            if !self.launch_job(index) {
                continue;
            }
            index += 1;
        }
    }

    fn launch_job(&mut self, index: usize) -> bool {
        let started = self.jobs[index].launch.take().is_some_and(|launch| (launch.0)());
        if !started {
            self.jobs.remove(index);
        }
        started
    }

    fn zoom(&mut self, step: i8) {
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

    fn start_rename(&mut self) -> Task<Message> {
        if self.renaming.is_some() || self.in_trash() {
            return Task::none();
        }
        let items: Vec<(PathBuf, bool)> =
            self.selected_entries().map(|entry| (entry.path.clone(), entry.is_dir)).collect();
        if items.len() > 1 {
            let dialog = Dialog::BatchRename { items, replace: false, with: String::new() };
            return self.prompt(dialog, String::from(rename::NAME_TOKEN), None);
        }
        let Some(target) = self.primary() else {
            return Task::none();
        };
        let name = file_name(&target);
        let stem = if target.is_dir() {
            name.chars().count()
        } else {
            Path::new(&name).file_stem().map_or(0, |stem| stem.to_string_lossy().chars().count())
        };
        if self.index_of(&target).is_none() {
            return self.prompt(Dialog::Rename(target), name, Some(stem));
        }
        self.renaming = Some(Renaming { path: target, text: name });
        self.field = None;
        Task::batch([self.reveal_cursor(), operation::focus(RENAME_ID), operation::select_range(RENAME_ID, 0, stem)])
    }

    fn commit_rename(&mut self) -> Task<Message> {
        let Some(renaming) = self.renaming.take() else {
            return Task::none();
        };
        if file_name(&renaming.path) == renaming.text.trim() {
            return Task::none();
        }
        match rename_item(&renaming.path, &renaming.text) {
            Ok(path) => {
                self.last_undo = Some(Undo::Rename(path.clone(), renaming.path.clone()));
                self.show(path)
            }
            Err(err) => {
                let text = i18n::io_error(&err, self.lang);
                if self.index_of(&renaming.path).is_none() {
                    return self.notify(text, None);
                }
                self.renaming = Some(renaming);
                Task::batch([self.notify(text, None), operation::focus(RENAME_ID)])
            }
        }
    }

    fn toggle_tag(&mut self, color: tags::Color) -> Task<Message> {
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

    fn column_released(&mut self, column: ListColumn) -> Task<Message> {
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

    fn bookmark_released(&mut self, dragged: PathBuf) -> Task<Message> {
        match self.hover_target.clone() {
            Some(Hover::Place(target)) if target != dragged && self.is_bookmarked(&target) => {
                self.edit_bookmarks(|lines| {
                    let matches = |line: &String, path: &Path| {
                        path_from_arg(line.split(' ').next().unwrap_or_default()).as_deref() == Some(path)
                    };
                    let Some(from) = lines.iter().position(|line| matches(line, &dragged)) else {
                        return;
                    };
                    let Some(to) = lines.iter().position(|line| matches(line, &target)) else {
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

    fn scan_phones(&mut self) -> Task<Message> {
        if self.disk_watch.phones {
            return Task::none();
        }
        self.disk_watch.phones = true;
        Task::perform(blocking(crate::fs::mtp::scan), |phones| Message::Phones(phones.unwrap_or_default()))
    }

    fn save_pasted(&mut self, name: String, bytes: Vec<u8>, target: PathBuf) -> Task<Message> {
        let lang = self.lang;
        run(move || match crate::fs::write_new_file(&target, &name, &bytes) {
            Ok(path) => Outcome { select: vec![path], ..Outcome::default() },
            Err(err) => Outcome { text: Some(i18n::io_error(&err, lang)), ..Outcome::default() },
        })
    }

    #[must_use]
    pub const fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    #[must_use]
    pub fn drop_target(&self) -> Option<&Path> {
        self.drop_target.as_deref()
    }

    #[must_use]
    pub(crate) fn is_drop_target(&self, path: &Path) -> bool {
        self.drop_target.as_deref() == Some(path)
    }

    fn content_point(&self, x: f32, y: f32) -> (f32, f32) {
        let mut top = self.content_top();
        if self.view == ViewMode::List {
            top += content::LIST_HEADER;
        }
        let left = widgets::SIDEBAR_WIDTH + 1.0;
        (x - left, y - top + self.scroll_y)
    }

    fn band_motion(&mut self, at: Point) {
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
        self.selection = selection;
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

    fn folder_at(&self, x: f64, y: f64) -> Option<PathBuf> {
        let (x, y) = self.content_point(x as f32, y as f32);
        if x < 0.0 || y < self.scroll_y || self.in_trash() {
            return None;
        }
        let index = self.metrics().entry_at(self.view, self.pane.width, self.entries.len(), x, y)?;
        self.entries.get(index).filter(|entry| entry.is_dir).map(|entry| entry.path.clone())
    }

    fn drag_motion(&mut self, at: Point) {
        if self.drag.is_some() {
            self.track_drag(at);
            return;
        }
        let origin = match self.drag_arm {
            None => return,
            Some(DragArm::Pressed) => {
                self.drag_arm = Some(DragArm::At(at));
                return;
            }
            Some(DragArm::At(origin)) => origin,
        };
        if origin.distance(at) < DRAG_THRESHOLD || self.chooser.is_some() {
            return;
        }
        self.drag_arm = None;
        let paths = self.selected();
        if paths.is_empty() {
            return;
        }
        self.menu = None;
        let folders = paths.iter().all(|path| path.is_dir() && !self.trash.contains(path));
        self.drag = Some(Drag { paths, at, action: DropAction::Move, folders, dwell: None, elsewhere: None });
        self.track_drag(at);
    }

    fn outside_window(&self, at: Point) -> bool {
        let size = self.window.size;
        size.width > 0.0 && (at.x < 0.0 || at.y < 0.0 || at.x >= size.width || at.y >= size.height)
    }

    fn in_content(&self, at: Point) -> bool {
        let top = self.content_top();
        let left = widgets::SIDEBAR_WIDTH + 1.0;
        at.x >= left && at.x < left + self.pane.width && at.y >= top && at.y < top + self.pane.height
    }

    fn drop_candidate(&self, at: Point) -> Option<PathBuf> {
        if at.x <= widgets::SIDEBAR_WIDTH || !self.in_content(at) {
            return match &self.hover_target {
                Some(Hover::Place(path) | Hover::Crumb(path)) => Some(path.clone()),
                _ => None,
            };
        }
        self.folder_at(f64::from(at.x), f64::from(at.y)).or_else(|| (!self.in_trash()).then(|| self.current.clone()))
    }

    #[must_use]
    pub(crate) fn drag_art(&self, path: &Path) -> Option<PathBuf> {
        let entry = self.entries.iter().find(|entry| entry.path == path)?;
        if let Some(thumb) = self.thumbnail(entry) {
            return Some(thumb.clone());
        }
        self.art(entry)?.file().map(Path::to_path_buf)
    }

    fn track_drag(&mut self, at: Point) {
        if self.outside_window(at)
            && let Some(link) = &self.dnd
            && let Some(drag) = self.drag.take()
        {
            let art = drag.paths.first().and_then(|path| self.drag_art(path));
            link.send(dnd::Command::StartDrag { paths: drag.paths, art });
            self.drop_target = None;
            return;
        }
        let trash = self.trash.files();
        let candidate = self.drop_candidate(at).filter(|target| *target == trash || !self.trash.contains(target));
        let bookmarking = self.hover_target == Some(Hover::Bookmarks) && self.bookmark_drop_offered();
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        drag.at = at;

        if bookmarking {
            drag.dwell = None;
            drag.action = DropAction::Bookmark;
            self.drop_target = None;
            return;
        }
        let target = candidate.filter(|target| droppable(&drag.paths, target, &trash));
        if drag.dwell.as_ref().map(|(path, _)| path) != target.as_ref() {
            drag.dwell = target.clone().map(|path| (path, Instant::now()));
        }
        if let Some(target) = &target
            && drag.elsewhere.as_ref().is_none_or(|(known, _)| known != target)
        {
            drag.elsewhere = Some((target.clone(), !same_device(&drag.paths[0], target)));
        }
        let crossing = drag.elsewhere.as_ref().is_some_and(|(_, crossing)| *crossing);
        drag.action = match &target {
            Some(target) if *target == trash => DropAction::Trash,
            Some(_) if self.modifiers.command() || (!self.modifiers.shift() && crossing) => DropAction::Copy,
            _ => DropAction::Move,
        };
        self.drop_target = target;
    }

    fn release(&mut self) -> Task<Message> {
        let Some(drag) = self.drag.take() else {
            return Task::none();
        };
        if drag.action == DropAction::Bookmark {
            let fresh: Vec<PathBuf> = drag.paths.into_iter().filter(|path| !self.is_bookmarked(path)).collect();
            return self.edit_bookmarks(|lines| {
                lines.extend(fresh.iter().map(|path| file_uri(path)));
            });
        }
        let Some(target) = self.drop_target.take() else {
            return Task::none();
        };
        if drag.action == DropAction::Trash {
            return self.trash_paths(drag.paths);
        }
        let action = if drag.action == DropAction::Copy { ClipboardAction::Copy } else { ClipboardAction::Cut };
        self.paste_into(FileClipboard { action, paths: drag.paths }, target, false)
    }

    fn drag_tick(&mut self) -> Task<Message> {
        let Some(drag) = self.drag.as_mut() else {
            return Task::none();
        };
        let at = drag.at;
        let spring = drag
            .dwell
            .as_ref()
            .filter(|(path, since)| since.elapsed() >= SPRING_DELAY && *path != self.current)
            .map(|(path, _)| path.clone());
        if let Some(path) = spring.filter(|path| path.is_dir() && !self.trash.contains(path)) {
            drag.dwell = None;
            self.drop_target = None;
            return self.navigate(path);
        }
        let top = self.content_top();
        let bottom = top + self.pane.height;
        let step = if !self.in_content(at) {
            0.0
        } else if at.y < top + EDGE_SCROLL {
            -SCROLL_STEP
        } else if at.y > bottom - EDGE_SCROLL {
            SCROLL_STEP
        } else {
            0.0
        };
        if step == 0.0 {
            return Task::none();
        }
        operation::scroll_by(Id::new(FILES_ID), iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: step })
    }

    fn on_dnd(&mut self, event: dnd::Event) -> Task<Message> {
        match event {
            dnd::Event::Ready(link) => self.dnd = Some(link),
            dnd::Event::Hover(at) => {
                self.drop_target = at.and_then(|(x, y)| self.folder_at(x, y));
            }
            dnd::Event::Drop { paths, at, moved } => {
                self.drop_target = None;
                let target = self.folder_at(at.0, at.1).unwrap_or_else(|| self.current.clone());
                let pointless = self.in_trash()
                    || paths.iter().any(|path| path == &target)
                    || paths.iter().all(|path| path.parent() == Some(target.as_path()));
                if !pointless {
                    let action = if moved { ClipboardAction::Cut } else { ClipboardAction::Copy };
                    return self.paste_into(FileClipboard { action, paths }, target, false);
                }
            }
            dnd::Event::DroppedData { at, bytes, kind } => {
                self.drop_target = None;
                if self.in_trash() {
                    return Task::none();
                }
                let target = self.folder_at(at.0, at.1).unwrap_or_else(|| self.current.clone());
                let lang = self.lang;
                let name = match kind {
                    dnd::Dropped::Named { name: Some(name), .. } => name,
                    dnd::Dropped::Named { name: None, .. } => Key::DroppedFile.text(lang).to_string(),
                    dnd::Dropped::Data { extension, image: true, .. } => {
                        format!("{}.{extension}", Key::DroppedImage.text(lang))
                    }
                    dnd::Dropped::Data { extension, image: false, .. } => {
                        format!("{}.{extension}", Key::DroppedText.text(lang))
                    }
                    dnd::Dropped::Files => return Task::none(),
                };
                return self.save_pasted(name, bytes, target);
            }
            dnd::Event::Pasted { paths, target, cut } => {
                let action = if cut { ClipboardAction::Cut } else { ClipboardAction::Copy };
                return self.paste_into(FileClipboard { action, paths }, target, true);
            }
            dnd::Event::PastedData { target, bytes, extension, image } => {
                let stem = if image { Key::PastedImage } else { Key::PastedText };
                return self.save_pasted(format!("{}.{extension}", stem.text(self.lang)), bytes, target);
            }
            dnd::Event::SelectionLost => self.clipboard = None,
            dnd::Event::DragEnded => self.drop_target = None,
        }
        Task::none()
    }

    fn paste_into(&mut self, clipboard: FileClipboard, target: PathBuf, from_clipboard: bool) -> Task<Message> {
        let op = match clipboard.action {
            ClipboardAction::Copy => Op::Copy,
            ClipboardAction::Cut => Op::Move,
        };
        self.spawn_job(op, clipboard.paths, target, from_clipboard)
    }

    fn spawn_job(&mut self, op: Op, sources: Vec<PathBuf>, target: PathBuf, from_clipboard: bool) -> Task<Message> {
        if self.quit_requested.is_some() {
            return Task::none();
        }
        self.next_job += 1;
        let id = self.next_job;
        let clipboard = self
            .clipboard
            .as_ref()
            .filter(|clipboard| {
                from_clipboard
                    && op == Op::Move
                    && clipboard.action == ClipboardAction::Cut
                    && clipboard.paths == sources
            })
            .cloned();
        let (cancel, pause) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (answers, inbox) = mpsc::channel();
        let (events, stream) = unbounded();
        let (flag, dir, trash) = (Arc::clone(&cancel), target.clone(), self.trash.clone());
        let held = Arc::clone(&pause);
        let label = job_label(op, &sources, self.lang);
        let count = sources.len();
        let devices = crate::fs::jobs::devices(&sources, op.places().then_some(target.as_path()));
        let start = move || {
            std::thread::Builder::new()
                .name(String::from("glide-files-job"))
                .spawn(move || {
                    let sink = ChannelSink { events: events.clone(), answers: inbox, pause: held };
                    let report = match op {
                        Op::Delete => crate::fs::jobs::delete(&sources, &sink, &flag),
                        Op::Trash => crate::fs::jobs::each(&sources, &sink, &flag, |path| trash.put(path)),
                        Op::Copy | Op::Move => crate::fs::jobs::transfer(op, &sources, &dir, &sink, &flag),
                        Op::Extract => crate::fs::archive::extract(&sources, &dir, &sink, &flag),
                        Op::Compress(format) => crate::fs::archive::compress(&sources, &dir, format, &sink, &flag),
                    };
                    let _ = events.unbounded_send(JobEvent::Done(Box::new(report)));
                })
                .is_ok()
        };
        let launch = if !self.admitted(&devices) {
            Some(Launch(Box::new(start)))
        } else if start() {
            None
        } else {
            return Task::none();
        };
        self.jobs.push(Job {
            launch,
            devices,
            sources: count,
            label,
            id,
            op,
            progress: Progress::default(),
            target,
            clipboard,
            cancel,
            pause,
            meter: Meter::default(),
            answers,
            question: None,
        });
        self.sync_dock();
        Task::run(stream, move |event| Message::Job(id, event))
    }

    fn on_job(&mut self, id: u64, event: JobEvent) -> Task<Message> {
        match event {
            JobEvent::Progress(progress) => {
                if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                    job.meter.sample(progress.bytes, Instant::now());
                    job.progress = progress;
                }
                self.sync_dock();
                Task::none()
            }
            JobEvent::Ask(question) => {
                if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                    job.question = Some(question);
                }
                self.surface_question();
                Task::none()
            }
            JobEvent::Done(report) => {
                let Some(index) = self.jobs.iter().position(|job| job.id == id) else {
                    return Task::none();
                };
                let job = self.jobs.remove(index);
                if self.quit_requested.is_some() {
                    return if self.jobs.is_empty() { quit() } else { Task::none() };
                }
                self.start_queued();
                self.operations &= self.jobs.len() > JOB_CARDS;
                self.sync_dock();
                if matches!(&self.modal, Some(Modal { dialog: Dialog::Conflict { job, .. }, .. }) if *job == id) {
                    self.modal = None;
                    self.surface_question();
                }
                self.job_finished(&job, &report)
            }
        }
    }

    fn job_finished(&mut self, job: &Job, report: &Report) -> Task<Message> {
        let lang = self.lang;
        if job.op == Op::Delete {
            for (path, _) in &report.done {
                self.trash.forget(path);
            }
        }
        let count = report.done.len();
        let text = if let Some(first) = report.failures.first() {
            let name = file_name(&first.path);
            let more = report.failures.len() - 1;
            let text = format!("«{name}»: {}", i18n::io_error(&first.error(), lang));
            Some(if more > 0 { format!("{text} (+{more})") } else { text })
        } else if report.cancelled {
            Some(Key::OperationCancelled.text(lang).to_string())
        } else if count > 0 {
            let key = match job.op {
                Op::Copy => Key::Copied,
                Op::Move => Key::Moved,
                Op::Delete => Key::Deleted,
                Op::Trash => Key::MovedToTrash,
                Op::Extract => Key::Extracted,
                Op::Compress(_) => Key::Compressed,
            };
            Some(format!("{}: {}", key.text(lang), i18n::items(count, lang)))
        } else {
            None
        };
        let dests: Vec<PathBuf> = report.done.iter().map(|(_, dest)| dest.clone()).collect();
        let undo = match job.op {
            _ if report.done.is_empty() => None,
            Op::Copy | Op::Extract | Op::Compress(_) => Some(Undo::TrashCopies(dests.clone())),
            Op::Move => Some(Undo::MoveBack(report.done.clone())),
            Op::Trash => Some(Undo::Restore(dests.clone())),
            Op::Delete => None,
        };
        let select = if job.op.places() { dests } else { Vec::new() };
        self.finish(Outcome {
            text,
            select,
            undo,
            clear_clipboard: !report.cancelled
                && report.failures.is_empty()
                && job.clipboard.as_ref().is_some_and(|clipboard| self.clipboard.as_ref() == Some(clipboard)),
        })
    }

    fn surface_question(&mut self) {
        if self.modal.is_some() {
            return;
        }
        let Some((job, question)) =
            self.jobs.iter().find_map(|job| job.question.clone().map(|question| (job.id, question)))
        else {
            return;
        };
        self.menu = None;
        self.modal = Some(Modal {
            dialog: Dialog::Conflict { job, question, for_all: false },
            input: String::new(),
            shown: false,
            error: None,
            focus: None,
        });
    }

    fn in_conflict(&self) -> bool {
        matches!(self.modal, Some(Modal { dialog: Dialog::Conflict { .. }, .. }))
    }

    fn dismiss_modal(&mut self) {
        if self.in_conflict() {
            self.resolve(Choice::Cancel);
        } else {
            self.modal = None;
            self.surface_question();
        }
    }

    fn resolve(&mut self, choice: Choice) {
        let Some(Modal { dialog: Dialog::Conflict { job, for_all, .. }, .. }) = self.modal.clone() else {
            return;
        };
        self.modal = None;
        if let Some(job) = self.jobs.iter_mut().find(|candidate| candidate.id == job) {
            job.question = None;
            let _ = job.answers.send(Answer { choice, for_all });
        }
        self.surface_question();
    }

    fn undo(&mut self, undo: Undo) -> Task<Message> {
        let lang = self.lang;
        match undo {
            Undo::Restore(paths) => self.restore(paths),
            Undo::TrashCopies(paths) => self.trash_paths(paths),
            Undo::MoveBack(pairs) => run(move || {
                let error = pairs.iter().find_map(|(original, now)| {
                    if crate::fs::operations::occupied(original) {
                        Some(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "name taken"))
                    } else {
                        original
                            .parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .and_then(|()| crate::fs::operations::move_path(now, original))
                            .err()
                    }
                });
                Outcome { text: error.map(|err| i18n::io_error(&err, lang)), ..Outcome::default() }
            }),
            Undo::RenameMany(pairs) => run(move || {
                let back: Vec<(PathBuf, PathBuf)> = pairs.into_iter().map(|(original, now)| (now, original)).collect();
                let (done, failure) = rename::apply(&back);
                Outcome {
                    text: failure.map(|err| i18n::io_error(&err, lang)),
                    select: done.into_iter().map(|(_, original)| original).collect(),
                    ..Outcome::default()
                }
            }),
            Undo::Rename(now, original) => run(move || {
                let name = file_name(&original);
                Outcome {
                    text: rename_item(&now, &name).err().map(|err| i18n::io_error(&err, lang)),
                    ..Outcome::default()
                }
            }),
        }
    }

    fn trash_selection(&mut self) -> Task<Message> {
        let paths = self.selected();
        if paths.is_empty() {
            return Task::none();
        }
        if self.in_trash() {
            return self.prompt(Dialog::Delete(paths), String::new(), None);
        }
        self.trash_paths(paths)
    }

    fn trash_paths(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let target = self.trash.files();
        self.spawn_job(Op::Trash, paths, target, false)
    }

    fn sync_dock(&self) {
        let (done, total) = self.jobs.iter().fold((0.0, 0.0), |(done, total), job| {
            let weight = job.progress.total_bytes.max(1) as f64;
            (done + f64::from(job.progress.fraction()) * weight, total + weight)
        });
        crate::launcher::report((!self.jobs.is_empty()).then(|| if total > 0.0 { done / total } else { 0.0 }));
    }

    fn restore(&self, paths: Vec<PathBuf>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        let trash = self.trash.clone();
        let lang = self.lang;
        run(move || {
            let mut restored = 0;
            let mut error = None;
            for path in &paths {
                match trash.restore(path) {
                    Ok(_) => restored += 1,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        error.get_or_insert(Key::ErrNotInTrash.text(lang).to_string());
                    }
                    Err(err) => {
                        error.get_or_insert(i18n::io_error(&err, lang));
                    }
                }
            }
            let summary =
                (restored > 0).then(|| format!("{}: {}", Key::Restored.text(lang), i18n::items(restored, lang)));
            Outcome { text: error.or(summary), ..Outcome::default() }
        })
    }

    fn properties(&mut self) -> Task<Message> {
        let target = if self.selection.is_empty() { Some(self.current.clone()) } else { self.primary() };
        match target {
            Some(path) => self.properties_of(path),
            None => Task::none(),
        }
    }

    fn edit_bookmarks(&mut self, edit: impl FnOnce(&mut Vec<String>)) -> Task<Message> {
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

    #[must_use]
    pub(crate) fn is_bookmarked(&self, path: &Path) -> bool {
        self.bookmarks.iter().any(|mark| mark.path == path)
    }

    fn properties_of(&mut self, path: PathBuf) -> Task<Message> {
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

    fn properties_mut(&mut self) -> Option<&mut Properties> {
        match &mut self.modal {
            Some(Modal { dialog: Dialog::Properties(properties), .. }) => Some(properties),
            _ => None,
        }
    }

    fn toggle_permission(&mut self, bit: u32) {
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

    fn prompt(&mut self, dialog: Dialog, input: String, selected: Option<usize>) -> Task<Message> {
        self.menu = None;
        let takes_input = matches!(
            dialog,
            Dialog::NewFolder
                | Dialog::NewFile
                | Dialog::Rename(_)
                | Dialog::Unlock(_)
                | Dialog::NewFromTemplate(_)
                | Dialog::Tags(_)
                | Dialog::OpenWith { .. }
                | Dialog::Compress { .. }
                | Dialog::BatchRename { .. }
                | Dialog::SelectPattern
        );
        self.modal = Some(Modal { dialog, input, error: None, focus: None, shown: false });
        if !takes_input {
            return Task::none();
        }
        self.field = Some(Field::Modal);
        let select = match selected {
            Some(end) => operation::select_range(MODAL_ID, 0, end),
            None => operation::select_all(MODAL_ID),
        };
        Task::batch([operation::focus(MODAL_ID), select])
    }

    fn template_job(&mut self, modal: Modal, template: PathBuf) -> Task<Message> {
        let (folder, name, lang) = (self.current.clone(), modal.input.clone(), self.lang);
        self.modal = Some(modal);
        Task::perform(
            blocking(move || {
                crate::fs::create_from_template(&template, &folder, &name).map_err(|err| i18n::io_error(&err, lang))
            }),
            |result| Message::TemplateCreated(result.unwrap_or_else(|| Err(String::new()))),
        )
    }

    fn submit_modal(&mut self) -> Task<Message> {
        if self.in_conflict() {
            return Task::none();
        }
        if let Some(Modal { dialog: Dialog::OpenWith { targets, chosen, .. }, input, .. }) = &self.modal {
            let (matching, others) = self.open_with_apps(targets, input);
            if !matching.into_iter().chain(others).any(|app| &app.id == chosen) {
                return Task::none();
            }
        }
        let Some(modal) = self.modal.take() else {
            return Task::none();
        };
        let created = match &modal.dialog {
            Dialog::OpenWith { targets, mime, chosen, always } => {
                let targets = targets.clone();
                let save_mime = mime.clone().filter(|_| *always);
                return self.apply_default_and_open(save_mime, chosen, targets);
            }
            Dialog::NewFolder => create_directory(&self.current, &modal.input),
            Dialog::NewFile => create_empty_file(&self.current, &modal.input),
            Dialog::Rename(target) => rename_item(target, &modal.input),
            Dialog::NewFromTemplate(template) => {
                let template = template.clone();
                return self.template_job(modal, template);
            }
            Dialog::Tags(paths) => {
                let words = tags::parse(&modal.input);
                let updates: Vec<(PathBuf, Vec<String>)> = paths
                    .iter()
                    .map(|path| {
                        let mut kept: Vec<String> =
                            tags::read(path).into_iter().filter(|tag| tags::Color::of(tag).is_some()).collect();
                        kept.extend(words.iter().cloned());
                        (path.clone(), kept)
                    })
                    .collect();
                return self.write_tags(updates.into_iter());
            }
            Dialog::Delete(paths) => {
                let current = self.current.clone();
                return self.spawn_job(Op::Delete, paths.clone(), current, false);
            }
            Dialog::EmptyTrash => {
                let (trash, mounts, lang) = (self.trash.clone(), self.mounts(), self.lang);
                return run(move || Outcome {
                    text: std::iter::once(trash.clone())
                        .chain(trash.on_volumes(&mounts))
                        .filter_map(|trash| trash.empty().err())
                        .collect::<Vec<_>>()
                        .first()
                        .map(|err| i18n::io_error(err, lang)),
                    ..Outcome::default()
                });
            }
            Dialog::Properties(_) | Dialog::Conflict { .. } => return Task::none(),
            Dialog::Compress { .. } => return self.submit_compress(modal),
            Dialog::BatchRename { .. } => return self.submit_batch_rename(modal),
            Dialog::SelectPattern => return self.submit_pattern(modal),
            Dialog::Quit => {
                self.quit_requested = Some(Instant::now());
                self.jobs.retain(|job| job.launch.is_none());
                self.jobs.iter_mut().for_each(Job::stop);
                self.sync_dock();
                return if self.jobs.is_empty() { quit() } else { Task::none() };
            }
            Dialog::Repair(object) => return self.disk_job(object, DiskAction::Repair),
            Dialog::AllowRun { path, terminal } => return self.allow_and_run(path.clone(), *terminal),
            Dialog::Replace(target) => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.confirm = Some(target.clone());
                }
                return self.chooser_accept();
            }
            Dialog::Unlock(object) => {
                let Some(volume) = self.volume(object).cloned() else {
                    return Task::none();
                };
                let passphrase = modal.input;
                return self.spawn_disk(volume, DiskAction::Mount, move |disks, volume| {
                    disks.unlock(volume, &passphrase).map(Some)
                });
            }
        };
        match created {
            Ok(path) => {
                if let Dialog::Rename(original) = &modal.dialog
                    && *original != path
                {
                    self.last_undo = Some(Undo::Rename(path.clone(), original.clone()));
                }
                Task::batch([self.start_survey(), self.show(path)])
            }
            Err(err) => {
                self.modal = Some(Modal { error: Some(i18n::io_error(&err, self.lang)), ..modal });
                operation::focus(MODAL_ID)
            }
        }
    }

    fn run_selected(&mut self, terminal: bool) -> Task<Message> {
        let picked: Vec<PathBuf> =
            self.selected_entries().filter(|entry| !entry.is_dir).map(|entry| entry.path.clone()).take(2).collect();
        let Ok([path]) = <[PathBuf; 1]>::try_from(picked) else {
            return Task::none();
        };
        match run::probe(&path) {
            Some(runnable) => self.start_runnable(path, runnable, terminal),
            None => Task::none(),
        }
    }

    fn start_runnable(&mut self, path: PathBuf, runnable: Runnable, terminal: bool) -> Task<Message> {
        let terminal = terminal && runnable.runs_in_terminal();
        if runnable.needs_permission() {
            return self.prompt(Dialog::AllowRun { path, terminal }, String::new(), None);
        }
        self.launch_runnable(path, runnable, terminal)
    }

    fn allow_and_run(&mut self, path: PathBuf, terminal: bool) -> Task<Message> {
        if let Err(err) = run::allow(&path) {
            return self.notify(i18n::io_error(&err, self.lang), None);
        }
        let refresh = self.refresh_listing();
        match run::probe(&path) {
            Some(runnable) => Task::batch([refresh, self.launch_runnable(path, runnable, terminal)]),
            None => refresh,
        }
    }

    fn launch_runnable(&self, path: PathBuf, runnable: Runnable, terminal: bool) -> Task<Message> {
        let lang = self.lang;
        run(move || Outcome {
            text: run::run(&path, &runnable, terminal, Key::RunEnded.text(lang))
                .err()
                .map(|_| format!("{} «{}»", Key::CantRun.text(lang), file_name(&path))),
            ..Outcome::default()
        })
    }

    fn submit_compress(&mut self, modal: Modal) -> Task<Message> {
        let Dialog::Compress { paths, format } = &modal.dialog else {
            return Task::none();
        };
        let name = match crate::fs::validate_name(&modal.input) {
            Ok(name) => format!("{name}{}", format.extension()),
            Err(err) => return self.reject(modal, i18n::io_error(&err, self.lang)),
        };
        let dest = paths.first().and_then(|path| path.parent()).unwrap_or(&self.current).join(name);
        if crate::fs::operations::occupied(&dest) {
            return self.reject(modal, Key::ErrExists.text(self.lang).to_string());
        }
        self.spawn_job(Op::Compress(*format), paths.clone(), dest, false)
    }

    fn submit_batch_rename(&mut self, modal: Modal) -> Task<Message> {
        let Some((plan, rule)) = modal.rename_plan() else {
            return Task::none();
        };
        if rename::problem(&plan, &rule, crate::fs::operations::occupied).is_some() {
            self.modal = Some(modal);
            return Task::none();
        }
        let lang = self.lang;
        run(move || {
            let (done, failure) = rename::apply(&plan);
            let renamed = format!("{}: {}", Key::Renamed.text(lang), i18n::items(done.len(), lang));
            Outcome {
                text: failure.map(|err| i18n::io_error(&err, lang)).or((!done.is_empty()).then_some(renamed)),
                select: done.iter().map(|(_, to)| to.clone()).collect(),
                undo: (!done.is_empty()).then_some(Undo::RenameMany(done)),
                clear_clipboard: false,
            }
        })
    }

    fn submit_pattern(&mut self, modal: Modal) -> Task<Message> {
        let picked: Vec<PathBuf> = self
            .entries
            .iter()
            .filter(|entry| matches_pattern(&modal.input, &entry.name))
            .map(|entry| entry.path.clone())
            .collect();
        let (Some(first), Some(last)) = (picked.first().cloned(), picked.last().cloned()) else {
            return self.reject(modal, Key::NothingMatches.text(self.lang).to_string());
        };
        self.selection = picked.into_iter().collect();
        self.anchor = Some(first.clone());
        self.cursor = Some(first);
        let reveal = self.reveal_cursor();
        self.cursor = Some(last);
        reveal
    }

    fn reject(&mut self, modal: Modal, error: String) -> Task<Message> {
        self.modal = Some(Modal { error: Some(error), ..modal });
        operation::focus(MODAL_ID)
    }

    fn finish(&mut self, outcome: Outcome) -> Task<Message> {
        if outcome.clear_clipboard {
            self.clipboard = None;
            if let Some(link) = &self.dnd {
                link.send(dnd::Command::ClearSelection);
            }
        }
        let task = self.refresh_listing();
        let here: Vec<PathBuf> =
            outcome.select.into_iter().filter(|path| path.parent() == Some(self.current.as_path())).collect();
        if let Some(last) = here.last().cloned() {
            self.selection = here.into_iter().collect();
            self.place_cursor(last);
        }
        if let Some(text) = outcome.text {
            return Task::batch([task, self.notify(text, outcome.undo)]);
        }
        if outcome.undo.is_some() {
            self.last_undo = outcome.undo;
        }
        task
    }

    fn notify(&mut self, text: String, undo: Option<Undo>) -> Task<Message> {
        let action = undo.is_some().then_some(NoticeAction::Undo);
        if undo.is_some() {
            self.last_undo = undo;
        }
        self.notify_with(text, action)
    }

    fn notify_with(&mut self, text: String, action: Option<NoticeAction>) -> Task<Message> {
        self.notices += 1;
        let id = self.notices;
        self.notice = Some(Notice { id, text, action });
        expire(id)
    }

    fn scan(&mut self) -> Task<Message> {
        if self.disk_watch.scan != Scan::Idle {
            self.disk_watch.scan = Scan::Stale;
            return Task::none();
        }
        self.disk_watch.scan = Scan::Running;
        let disks = Arc::clone(&self.disks);
        Task::perform(blocking(move || disks.volumes()), |volumes| {
            Message::Volumes(volumes.and_then(Result::ok).unwrap_or_default())
        })
    }

    fn mount(&mut self, object: &str, read_only: bool) -> Task<Message> {
        let Some(volume) = self.volume(object).cloned() else {
            return Task::none();
        };
        if volume.locked {
            return self.prompt(Dialog::Unlock(volume.object), String::new(), None);
        }
        match volume.mount.clone() {
            Some(path) if !read_only => self.navigate(path),
            Some(_) => Task::none(),
            None => self
                .spawn_disk(volume, DiskAction::Mount, move |disks, volume| disks.mount(volume, read_only).map(Some)),
        }
    }

    fn disk_job(&mut self, object: &str, action: DiskAction) -> Task<Message> {
        let Some(volume) = self.volume(object).cloned() else {
            return Task::none();
        };
        let inside = volume.mount.as_deref().is_some_and(|mount| self.current.starts_with(mount));
        let leave = match home_dir().filter(|_| inside) {
            Some(home) => self.navigate(home),
            None => Task::none(),
        };
        let job = self.spawn_disk(volume, action, move |disks, volume| match action {
            DiskAction::Mount => disks.mount(volume, false).map(Some),
            DiskAction::Unmount => disks.unmount(volume).map(|()| None),
            DiskAction::Eject => disks.eject(volume).map(|()| None),
            DiskAction::Repair => disks.repair(volume).map(Some),
        });
        Task::batch([leave, job])
    }

    fn spawn_disk(
        &mut self, volume: Volume, action: DiskAction,
        job: impl FnOnce(&Disks, &Volume) -> Result<Option<Mounted>, DiskError> + Send + 'static,
    ) -> Task<Message> {
        if !self.busy.insert(volume.object.clone()) {
            return Task::none();
        }
        let disks = Arc::clone(&self.disks);
        let object = volume.object.clone();
        let name = volume.name(self.lang);
        Task::perform(blocking(move || job(&disks, &volume)), move |result| {
            Message::Disk(Box::new(DiskOutcome {
                object,
                name,
                action,
                result: result.unwrap_or(Err(DiskError::Unavailable)),
            }))
        })
    }

    fn disk_done(&mut self, outcome: DiskOutcome) -> Task<Message> {
        self.busy.remove(&outcome.object);
        let rescan = self.scan();
        self.drives = mounted_drives(self.lang);
        let lang = self.lang;
        let name = outcome.name;
        let follow = match outcome.result {
            Err(DiskError::Cancelled) => Task::none(),
            Err(err) => {
                let failed = match outcome.action {
                    DiskAction::Mount => Key::CantMount,
                    DiskAction::Unmount => Key::CantUnmount,
                    DiskAction::Eject => Key::CantEject,
                    DiskAction::Repair => Key::CantRepair,
                };
                let text = format!("{} «{name}»: {}", failed.text(lang), i18n::disk_error(&err, lang));
                let action = (outcome.action == DiskAction::Mount && matches!(err, DiskError::Failed(_)))
                    .then(|| NoticeAction::Repair(outcome.object.clone()));
                self.notify_with(text, action)
            }
            Ok(Some(mounted)) => {
                let go = self.navigate(mounted.path);
                let status = match (outcome.action, mounted.mode) {
                    (_, MountMode::ReadOnly) => Some(Key::MountedReadOnly),
                    (_, MountMode::Fallback) => Some(Key::MountedFallback),
                    (DiskAction::Repair, MountMode::Normal) => Some(Key::Repaired),
                    _ => None,
                };
                let notice = match status {
                    Some(key) => {
                        let action = (key != Key::Repaired).then(|| NoticeAction::Repair(outcome.object.clone()));
                        self.notify_with(format!("«{name}» {}", key.text(lang)), action)
                    }
                    None => Task::none(),
                };
                Task::batch([go, notice])
            }
            Ok(None) if outcome.action == DiskAction::Eject => {
                self.notify(format!("«{name}» {}", Key::SafeToRemove.text(lang)), None)
            }
            Ok(None) => Task::none(),
        };
        Task::batch([rescan, follow])
    }

    fn poll(&mut self) -> Task<Message> {
        if self.quit_requested.is_some_and(|since| since.elapsed() >= QUIT_GRACE) {
            return quit();
        }
        let drives = mounted_drives(self.lang);
        if drives != self.drives {
            self.drives = drives;
        }
        let survey = self.start_survey();
        let extensions =
            if self.roots.stamp() == self.extensions_stamp { Task::none() } else { self.load_extensions() };
        let volumes = if self.disk_watch.live { Task::none() } else { self.scan() };
        let phones = self.scan_phones();
        Task::batch([survey, extensions, volumes, phones])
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

    fn escape(&mut self) -> Task<Message> {
        self.field = None;
        if self.drag.take().is_some() {
            self.drop_target = None;
            return Task::none();
        }
        if self.renaming.take().is_some() {
            return Task::none();
        }
        if self.modal.is_some() {
            self.dismiss_modal();
            return Task::none();
        }
        if self.close_submenu() || self.menu.take().is_some() {
            return Task::none();
        }
        if self.operations_shown() {
            self.operations = false;
            return Task::none();
        }
        if self.path_edit.take().is_some() {
            return Task::none();
        }
        if self.search.is_some() {
            return self.close_search();
        }
        if self.chooser.is_some() {
            return quit();
        }
        self.selection.clear();
        Task::none()
    }
}

fn thumb_key(entry: &FileEntry) -> ThumbKey {
    (entry.path.clone(), entry.modified)
}

#[must_use]
pub fn droppable(paths: &[PathBuf], target: &Path, trash: &Path) -> bool {
    if target == trash {
        return !paths.iter().any(|path| path.starts_with(trash));
    }
    !target.starts_with(trash)
        && !paths.iter().any(|path| target.starts_with(path))
        && !paths.iter().all(|path| path.parent() == Some(target))
}

fn same_device(source: &Path, target: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| std::fs::symlink_metadata(path).map(|meta| meta.dev()).ok();
    device(source).is_some_and(|dev| Some(dev) == device(target))
}

fn probe_focus() -> Task<Message> {
    Task::batch(
        [(SEARCH_ID, Field::Search), (MODAL_ID, Field::Modal), (PATH_ID, Field::Path)]
            .map(|(id, field)| operation::is_focused(id).map(move |on| Message::FieldFocus(field, on))),
    )
}

#[must_use]
#[allow(clippy::needless_pass_by_value)] // iced::event::listen_with fixes this signature
pub fn window_events(event: iced::Event, _status: iced::event::Status, _window: window::Id) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => Some(Message::FocusProbe),
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::Released),
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Back)) => Some(Message::Back),
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Forward)) => Some(Message::Forward),
        _ => None,
    }
}

#[must_use]
pub fn key_message(event: &keyboard::Event, captured: bool) -> Option<Message> {
    match event {
        keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), .. } => Some(Message::Escape),
        _ if captured => None,
        _ => handle_shortcut(event.clone()),
    }
}

#[allow(clippy::needless_pass_by_value)] // iced::event::listen_with fixes this signature
fn drag_motion(event: iced::Event, _status: iced::event::Status, _window: window::Id) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::Cursor(position)),
        _ => None,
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

impl App {
    fn offer_shortcuts(&mut self, shell: &mut glide_sdk::Shell<Message>) {
        if std::mem::take(&mut self.shortcuts_asked) {
            shell.dialog(
                glide_sdk::Dialog::new(Key::Shortcuts.text(self.lang), Key::ShortcutsBody.text(self.lang))
                    .cancel(Key::Close.text(self.lang)),
            );
        }
    }
}

impl glide_sdk::App for App {
    type Message = Message;

    fn new(shell: &mut glide_sdk::Shell<Message>) -> (Self, Task<Message>) {
        Self::with_look(shell.look().clone())
    }

    fn look_changed(&mut self, shell: &mut glide_sdk::Shell<Message>) -> Task<Message> {
        self.follow_look(shell.look(), *shell.paint())
    }

    fn title(&self, _: &glide_sdk::Shell<Message>) -> String {
        Self::title(self)
    }

    fn update(&mut self, message: Message, shell: &mut glide_sdk::Shell<Message>) -> Task<Message> {
        if let Message::Window(action) = message {
            shell.window_action(action);
        }
        let task = Self::update(self, message);
        self.offer_shortcuts(shell);
        task
    }

    fn view<'a>(&'a self, _: &'a glide_sdk::Shell<Message>) -> Element<'a, Message> {
        Self::view(self)
    }

    fn subscription(&self) -> Subscription<Message> {
        Self::subscription(self)
    }

    fn close_requested(&mut self, _: &mut glide_sdk::Shell<Message>) -> Task<Message> {
        Self::update(self, Message::Quit)
    }

    fn window_changed(&mut self, shell: &mut glide_sdk::Shell<Message>) -> Task<Message> {
        let returned = shell.window().focused && !self.window.focused;
        self.follow_window(*shell.window());
        if returned { self.poll() } else { Task::none() }
    }

    fn key(&mut self, event: &keyboard::Event, captured: bool, shell: &mut glide_sdk::Shell<Message>) -> Task<Message> {
        let task = key_message(event, captured).map_or_else(Task::none, |message| Self::update(self, message));
        self.offer_shortcuts(shell);
        task
    }

    fn paint(&self, _: &glide_sdk::Shell<Message>) -> glide_sdk::Paint {
        self.theme
    }
}

#[must_use]
pub fn handle_shortcut(event: keyboard::Event) -> Option<Message> {
    use keyboard::Key;

    let (key, physical, modifiers, text) = match event {
        keyboard::Event::ModifiersChanged(modifiers) => {
            return Some(Message::Modifiers(modifiers));
        }
        keyboard::Event::KeyPressed { key, physical_key, modifiers, text, .. } => (key, physical_key, modifiers, text),
        keyboard::Event::KeyReleased { .. } => return None,
    };
    let command = modifiers.command();
    let shift = modifiers.shift();
    let alt = modifiers.alt();

    let message = match key.as_ref() {
        Key::Named(Named::ContextMenu) => Message::KeyMenu,
        Key::Named(Named::F10) if shift => Message::KeyMenu,
        Key::Named(Named::Enter) if alt => Message::Properties,
        Key::Named(Named::Enter) => Message::OpenSelection,
        Key::Named(Named::Tab) if command => Message::NextTab(!shift),
        Key::Named(Named::PageDown) if command => Message::NextTab(true),
        Key::Named(Named::PageUp) if command => Message::NextTab(false),
        Key::Named(Named::Tab) => Message::ModalFocus(!shift),
        Key::Named(Named::ArrowLeft) if alt => Message::Back,
        Key::Named(Named::ArrowRight) if alt => Message::Forward,
        Key::Named(Named::ArrowUp) if alt => Message::Up,
        Key::Named(Named::ArrowDown) if alt => Message::OpenSelection,
        Key::Named(Named::Backspace) => Message::Back,
        Key::Named(Named::ArrowUp) => Message::Move(Step::Up, shift),
        Key::Named(Named::ArrowDown) => Message::Move(Step::Down, shift),
        Key::Named(Named::ArrowLeft) => Message::Move(Step::Left, shift),
        Key::Named(Named::ArrowRight) => Message::Move(Step::Right, shift),
        Key::Named(Named::Home) if alt => Message::GoHome,
        Key::Named(Named::Home) => Message::Move(Step::First, shift),
        Key::Named(Named::End) => Message::Move(Step::Last, shift),
        Key::Named(Named::Delete) if shift => Message::Delete,
        Key::Named(Named::Delete) => Message::Trash,
        Key::Named(Named::F2) => Message::Rename,
        Key::Named(Named::F5) => Message::Reload,
        Key::Named(Named::F1) => Message::ShowShortcuts,
        Key::Character(_) if alt && !command => match key.to_latin(physical)?.to_digit(10) {
            Some(digit @ 1..=9) => Message::SelectTab(digit as usize - 1),
            _ => return None,
        },
        Key::Character(_) if command => match key.to_latin(physical)?.to_ascii_lowercase() {
            '/' | '?' => Message::ShowShortcuts,
            'r' => Message::Reload,
            'h' => Message::ToggleHidden,
            'l' => Message::EditPath,
            'f' => Message::ToggleSearch,
            'a' => Message::SelectAll,
            'i' if shift => Message::InvertSelection,
            's' => Message::SelectPattern,
            'c' if shift => Message::CopyPath,
            'c' => Message::Copy,
            'b' => Message::BookmarkHere,
            'x' => Message::Cut,
            'v' => Message::Paste,
            'i' => Message::ToggleInspector,
            'z' => Message::Undo,
            'd' => Message::Duplicate,
            '=' | '+' => Message::Zoom(1),
            '-' => Message::Zoom(-1),
            '0' => Message::Zoom(0),
            'n' if shift => Message::NewFolder,
            'n' => Message::NewWindow(None),
            '1' => Message::SetView(ViewMode::Grid),
            '2' => Message::SetView(ViewMode::List),
            't' => Message::NewTab(None),
            'w' => Message::CloseCurrent,
            'q' => Message::Quit,
            _ => return None,
        },
        _ if !command && !alt => {
            let text = text.filter(|t| t.chars().all(|c| !c.is_control()) && !t.is_empty())?;
            Message::TypeToSearch(text.to_string())
        }
        _ => return None,
    };
    Some(message)
}

#[cfg(test)]
mod navigation_tests {
    use super::{App, Arrival, Listed, Message, Renaming, Step};
    use crate::fs::FileEntry;

    fn background_menu() -> (App, usize) {
        let (mut app, _) = App::new();
        app.menu = Some(super::Menu::new(super::MenuKind::Background, iced::Point::ORIGIN));
        let menu = app.menu.as_ref().expect("menu");
        let wanted = Message::SubMenu(super::MenuKind::Templates);
        let row = crate::widgets::menu::entries(&app, menu)
            .iter()
            .position(|entry| entry.message() == Some(&wanted))
            .expect("New Document row");
        (app, row)
    }

    fn submenu_kind(app: &App) -> Option<super::MenuKind> {
        app.menu.as_ref().and_then(super::Menu::sub).map(|child| child.kind.clone())
    }

    #[test]
    fn a_submenu_cascades_beside_its_row_and_keeps_the_parent_open() {
        let (mut app, row) = background_menu();
        let _ = app.update(Message::MenuHover(row, true));
        assert_eq!(submenu_kind(&app), Some(super::MenuKind::Templates));
        assert_eq!(app.menu.as_ref().and_then(|menu| menu.highlight), Some(row));
        let _ = app.update(Message::Menu(Box::new(Message::SubMenu(super::MenuKind::Templates))));
        assert_eq!(app.menu.as_ref().map(|menu| menu.kind.clone()), Some(super::MenuKind::Background));
        assert!(submenu_kind(&app).is_some(), "clicking the row keeps its submenu, not replaces the menu");
    }

    #[test]
    fn leaving_the_row_closes_the_submenu_only_after_a_grace_period() {
        let (mut app, row) = background_menu();
        let _ = app.update(Message::MenuHover(row, true));
        let _ = app.update(Message::MenuHover(0, true));
        let pending = app.submenu_closing.expect("close scheduled");
        assert!(submenu_kind(&app).is_some());
        let _ = app.update(Message::SubMenuHover(0, true));
        let _ = app.update(Message::SubMenuExpired(pending));
        assert!(submenu_kind(&app).is_some(), "reaching the submenu cancels the close");
        let _ = app.update(Message::MenuHover(0, true));
        let pending = app.submenu_closing.expect("close scheduled");
        let _ = app.update(Message::SubMenuExpired(pending));
        assert!(submenu_kind(&app).is_none());
        assert!(app.menu.is_some());
    }

    #[test]
    fn keys_walk_into_a_submenu_and_back_out() {
        let (mut app, row) = background_menu();
        if let Some(menu) = &mut app.menu {
            menu.highlight = Some(row);
        }
        let _ = app.update(Message::Move(Step::Right, false));
        assert_eq!(submenu_kind(&app), Some(super::MenuKind::Templates));
        let first = app.menu.as_ref().and_then(super::Menu::sub).and_then(|child| child.highlight);
        assert!(first.is_some(), "the keyboard lands on the first submenu row");
        let _ = app.update(Message::Move(Step::Left, false));
        assert!(submenu_kind(&app).is_none());
        assert!(app.menu.is_some(), "Left leaves only the submenu");
        let _ = app.update(Message::Move(Step::Right, false));
        let _ = app.update(Message::Escape);
        assert!(submenu_kind(&app).is_none() && app.menu.is_some(), "Esc closes the submenu first");
        let _ = app.update(Message::Escape);
        assert!(app.menu.is_none());
    }

    #[test]
    fn a_file_dialog_keeps_its_wayland_link_but_takes_no_drops() {
        let (mut app, _) = App::new();
        app.chooser = Some(crate::chooser::State::new(crate::chooser::Request::default()));
        let _ = app.update(Message::Dnd(crate::dnd::Event::Ready(crate::dnd::Link::detached())));
        assert!(app.dnd.is_some(), "dropping the link ends the thread that owns the clipboard objects");
        let drop = crate::dnd::Event::Drop { paths: vec!["/etc/hostname".into()], at: (0.0, 0.0), moved: false };
        assert!(!Message::Dnd(drop).chooser_allows());
    }

    #[test]
    fn bus_requests_reuse_only_a_window_that_just_started_empty() {
        let (mut app, _) = App::new();
        let now = std::time::Instant::now();
        app.pristine = Some(now);
        assert!(app.takes_requests_here(now));
        assert!(!app.takes_requests_here(now + super::PRISTINE));
        app.history.push(std::path::PathBuf::from("/"));
        assert!(!app.takes_requests_here(now), "a window the user has browsed opens a new one");
        app.history.truncate(1);
        app.pristine = None;
        assert!(!app.takes_requests_here(now), "a window started on a folder opens a new one");
    }

    #[test]
    fn confirmation_dialogs_are_keyboard_operable_and_start_on_the_safe_choice() {
        let (mut app, _) = App::new();
        let target = std::path::PathBuf::from("/no-such-glide-folder/keyboard-delete.txt");
        let _ = app.prompt(super::Dialog::Delete(vec![target.clone()]), String::new(), None);
        assert_eq!(app.modal.as_ref().and_then(super::Modal::focused), Some(0));
        let _ = app.update(Message::OpenSelection);
        assert!(app.modal.is_none(), "Enter on the default choice cancels");
        assert!(app.jobs.is_empty());
        let _ = app.prompt(super::Dialog::Delete(vec![target]), String::new(), None);
        let _ = app.update(Message::ModalFocus(true));
        assert_eq!(app.modal.as_ref().and_then(super::Modal::focused), Some(1));
        let _ = app.update(Message::Move(Step::Right, false));
        assert_eq!(app.modal.as_ref().and_then(super::Modal::focused), Some(0), "focus wraps");
        let _ = app.update(Message::Move(Step::Left, false));
        let _ = app.update(Message::TypeToSearch(String::from(" ")));
        assert!(app.modal.is_none());
        assert_eq!(app.jobs.len(), 1, "Space confirms the focused delete");
        let conflict = super::Modal {
            dialog: super::Dialog::Conflict {
                job: 0,
                question: crate::fs::jobs::Question::new(std::path::Path::new("/a"), std::path::Path::new("/b"), false),
                for_all: false,
            },
            input: String::new(),
            shown: false,
            error: None,
            focus: None,
        };
        assert_eq!(conflict.focused(), Some(1), "a conflict starts on Skip, not Stop or Replace");
    }

    #[test]
    fn keyboard_menu_steps_scroll_the_highlight_into_view() {
        let (mut app, _) = App::new();
        let _ = app.update(Message::ToggleOptions);
        let task = app.step_menu(Step::Up);
        let menu = app.menu.as_ref().expect("options menu");
        let entries = crate::widgets::menu::entries(&app, menu);
        let last = crate::widgets::menu::next_highlight(&entries, None, Step::Last);
        assert_eq!(menu.highlight, last, "Up from nothing wraps to the last row");
        assert!(task.units() > 0, "the highlighted row is revealed");
        let hovered = app.update(Message::MenuHover(last.expect("row"), true));
        assert_eq!(hovered.units(), 0, "pointer hover never scrolls the menu");
    }

    #[test]
    fn scrolling_finishes_an_unchanged_inline_rename() {
        let (mut app, _) = App::new();
        app.renaming = Some(Renaming {
            path: std::path::PathBuf::from("/no-such-glide-folder/unchanged.txt"),
            text: String::from("unchanged.txt"),
        });
        let _ = app.update(Message::Scrolled(1200.0));
        assert!(app.renaming.is_none(), "scrolling cannot leave a virtualized rename editor alive");
        assert_eq!(app.scroll_y, 1200.0);
    }

    #[test]
    fn an_invalid_inline_rename_restores_scroll_and_keeps_its_editor() {
        let (mut app, _) = App::new();
        let path = std::env::current_dir().expect("current directory");
        app.entries = vec![FileEntry::from_path(path.clone()).expect("directory entry")];
        app.renaming = Some(Renaming { path, text: String::from("a/b") });
        let unchanged = app.update(Message::Scrolled(0.0));
        assert_eq!(unchanged.units(), 0, "a rollback notification does not retry the rename");
        assert!(app.notice.is_none());
        let task = app.update(Message::Scrolled(1200.0));
        assert!(app.renaming.is_some());
        assert_eq!(app.scroll_y, 0.0);
        assert!(app.notice.is_some());
        assert!(task.units() >= 3, "the error, editor focus and scroll rollback are all scheduled");
    }

    #[test]
    fn an_older_refresh_cannot_replace_a_newer_listing() {
        let (mut app, _) = App::new();
        let directory = std::env::current_dir().expect("current directory");
        app.current = directory.clone();
        app.navigating = false;
        let _ = app.list(directory.clone(), Arrival::Refresh, None);
        let older = app.listing_revision;
        let _ = app.list(directory.clone(), Arrival::Refresh, None);
        let newer = app.listing_revision;
        assert!(newer > older);
        let entry = FileEntry::from_path(directory.clone()).expect("directory entry");
        let _ = app.arrive(Listed {
            generation: app.nav_generation,
            revision: newer,
            path: directory.clone(),
            arrival: Arrival::Refresh,
            select: None,
            result: Ok((vec![entry.clone()], Some(20))),
        });
        let _ = app.arrive(Listed {
            generation: app.nav_generation,
            revision: older,
            path: directory,
            arrival: Arrival::Refresh,
            select: None,
            result: Ok((Vec::new(), Some(10))),
        });
        assert_eq!(app.entries, vec![entry]);
        assert_eq!(app.free_bytes, Some(20));
    }

    #[test]
    fn a_refresh_during_navigation_runs_after_arrival() {
        let (mut app, _) = App::new();
        let directory = app.current.clone();
        let revision = app.listing_revision;
        let refresh = app.list(directory.clone(), Arrival::Refresh, None);
        assert_eq!(refresh.units(), 0, "a refresh waits for navigation");
        assert!(app.refresh_pending);
        assert_eq!(app.listing_revision, revision);
        let task = app.arrive(Listed {
            generation: app.nav_generation,
            revision,
            path: directory.clone(),
            arrival: Arrival::Initial,
            select: None,
            result: Ok((Vec::new(), None)),
        });
        assert!(!app.navigating);
        assert!(!app.refresh_pending);
        assert_eq!(app.current, directory);
        assert_eq!(app.listing_revision, revision + 1, "the deferred refresh is requested");
        assert!(task.units() > 0);
    }

    #[test]
    fn a_failed_navigation_still_runs_its_deferred_refresh() {
        let (mut app, _) = App::new();
        let directory = app.current.clone();
        let revision = app.listing_revision;
        let _ = app.list(directory.clone(), Arrival::Refresh, None);
        assert!(app.refresh_pending);
        let task = app.arrive(Listed {
            generation: app.nav_generation,
            revision,
            path: directory.clone(),
            arrival: Arrival::Initial,
            select: None,
            result: Err(String::from("navigation failed")),
        });
        assert!(!app.navigating);
        assert!(!app.refresh_pending);
        assert_eq!(app.current, directory);
        assert_eq!(app.listing_revision, revision + 1);
        assert!(app.notice.is_some());
        assert!(task.units() > 0);
    }
}
