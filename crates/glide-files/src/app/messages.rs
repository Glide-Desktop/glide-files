use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use glide_sdk::window::Action as WindowAction;
use iced::keyboard::Modifiers;
use iced::{Point, Size};

use super::{
    DiskOutcome, Field, Hover, JobEvent, Listed, MenuKind, NoticeAction, PropertiesTab, Step, Survey, Undo, ViewMode,
};
use crate::config::ListColumn;
use crate::dnd;
use crate::fs::archive::Format;
use crate::fs::jobs::Choice;
use crate::fs::run::Runnable;
use crate::fs::{Extensions, FileEntry, Offer, SortBy, Volume, tags};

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

pub(crate) type ThumbKey = (PathBuf, Option<SystemTime>);

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub text: Option<String>,
    pub select: Vec<PathBuf>,
    pub undo: Option<Undo>,
    pub clear_clipboard: bool,
}
