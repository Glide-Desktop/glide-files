use std::time::{Duration, Instant};

use glide_sdk::window::Window;
use iced::keyboard::key::Named;
use iced::keyboard::{self, Modifiers};
use iced::widget::operation;
use iced::{Element, Subscription, Task, window};

use super::{App, MODAL_ID, Message, PATH_ID, SEARCH_ID, Step, ViewMode, quit};
use crate::dnd;
use crate::fs::{mounted_drives, watch};
use crate::i18n::Key;

const POLL: Duration = Duration::from_secs(10);
const QUIT_POLL: Duration = Duration::from_secs(2);
const IDLE_POLL: Duration = Duration::from_secs(20);
const QUIT_GRACE: Duration = Duration::from_secs(5);
const DRAG_TICK: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Search,
    Modal,
    Path,
}

impl App {
    pub(super) fn field_focus(&mut self, field: Field, focused: bool) {
        if focused {
            self.field = Some(field);
        } else if self.field == Some(field) {
            self.field = None;
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![iced::time::every(self.poll_every()).map(|_| Message::Tick)];
        if self.motion.is_animating(Instant::now()) {
            subscriptions.push(window::frames().map(Message::Frame));
        }
        subscriptions.push(Subscription::run(crate::service::requests).map(Message::Service));
        subscriptions.push(Subscription::run(crate::fs::volumes::changes).map(|()| Message::VolumesChanged));
        let changes = if self.show_hidden { watch::changes } else { watch::shown_changes };
        subscriptions.push(Subscription::run_with(self.watched(), changes).map(|()| Message::DirChanged));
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

    pub(super) fn poll_every(&self) -> Duration {
        if self.quit_requested.is_some() {
            QUIT_POLL
        } else if self.window.focused {
            POLL
        } else {
            IDLE_POLL
        }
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
    pub const fn is_quitting(&self) -> bool {
        self.quit_requested.is_some()
    }

    #[must_use]
    pub const fn is_idle(&self) -> bool {
        !self.window.focused
    }

    pub(super) fn poll(&mut self) -> Task<Message> {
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

pub(super) fn probe_focus() -> Task<Message> {
    Task::batch(
        [(SEARCH_ID, Field::Search), (MODAL_ID, Field::Modal), (PATH_ID, Field::Path)]
            .map(|(id, field)| operation::is_focused(id).map(move |on| Message::FieldFocus(field, on))),
    )
}

#[allow(clippy::needless_pass_by_value)] // iced::event::listen_with fixes this signature
fn drag_motion(event: iced::Event, _status: iced::event::Status, _window: window::Id) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::Cursor(position)),
        _ => None,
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
