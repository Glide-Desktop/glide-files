use std::sync::atomic::Ordering;
use std::time::Instant;

use glide_sdk::window::Action as WindowAction;
use iced::Task;
use iced::widget::{Id, operation};

use super::bookmarks::marks;
use super::events::probe_focus;
use super::opening::{new_window, terminal};
use super::{App, Dialog, DiskAction, FILES_ID, Field, JOB_CARDS, Message, Modal, SEARCH_ID, quit};
use crate::fs::archive;
use crate::fs::{ClipboardAction, SortConfig, file_uri, home_dir};

impl App {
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
            link.set_accepting(!self.in_trash() && self.chooser.is_none() && !self.drop_refused);
        }
        match self.request_thumbs() {
            Some(thumbs) => Task::batch([task, thumbs]),
            None => task,
        }
    }

    #[allow(clippy::too_many_lines)] // One arm per message; each arm delegates to a helper
    pub(super) fn handle(&mut self, message: Message) -> Task<Message> {
        if self.chooser.is_some() && !message.chooser_allows() {
            return Task::none();
        }
        if let Some(task) = self.modal_key(&message) {
            return task;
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
            Message::Up => return self.go_up(),
            Message::Reload => return self.reload(),
            Message::DirChanged => return self.dir_changed(),
            Message::ReloadExtensions => return self.load_extensions(),
            Message::Listed(listed) => return self.arrive(*listed),
            Message::Pressed(path) => return self.press(path),
            Message::Secondary(path) => self.press_secondary(path),
            Message::MenuTarget(kind) => {
                self.menu_target.get_or_insert(kind);
            }
            Message::PressedBackground => self.press_background(),
            Message::ContextMenu(at) => return self.open_menu(at),
            Message::MenuDetails(selected, offers, runnable) => self.fill_menu(&selected, offers, runnable),
            Message::RunAction(offer) => return self.run_action(*offer),
            Message::ExtensionsLoaded(extensions) => return self.extensions_loaded(extensions),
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
            Message::Executable => self.toggle_executable(),
            Message::Run(terminal) if !self.in_trash() => return self.run_selected(terminal),
            Message::PropertiesTab(tab) => {
                if let Some(properties) = self.properties_mut() {
                    properties.tab = tab;
                }
            }
            Message::VolumesChanged => return self.volumes_changed(),
            Message::Hover(key, on) => self.hovered(key, on),
            Message::TerminalAt(dir) => return terminal(dir, self.lang),
            Message::NewWindow(dir) => {
                return new_window(dir.unwrap_or_else(|| self.current.clone()), None, self.lang);
            }
            Message::NewTab(dir) => return self.new_tab(dir.unwrap_or_else(|| self.current.clone())),
            Message::SelectTab(index) => return self.select_tab(index),
            Message::CloseTab(index) => return self.close_tab(index),
            Message::CloseCurrent if self.tabs.len() > 1 => return self.close_tab(self.active_tab),
            Message::CloseCurrent => return self.handle(Message::Quit),
            Message::NextTab(forward) => return self.cycle_tab(forward),
            Message::MoveTab(from, to) => self.move_tab(from, to),
            Message::TabHover(index) => self.tab_hover = index,
            Message::PropertiesOf(path) => return self.properties_of(path),
            Message::CopyText(text) => return iced::clipboard::write(text),
            Message::CopyPath => return self.copy_path(),
            Message::BookmarkHere => return self.bookmark_here(),
            Message::AddBookmark(path) => {
                return self.edit_bookmarks(|lines| lines.push(file_uri(&path)));
            }
            Message::RemoveBookmark(path) => {
                return self.edit_bookmarks(|lines| lines.retain(|line| !marks(line, &path)));
            }
            Message::ToggleOptions => self.toggle_options(),
            Message::CloseMenu | Message::Window(WindowAction::Drag) => self.menu = None,
            Message::MenuHover(index, inside) => return self.menu_hover(index, inside),
            Message::Menu(message) => return self.menu_chosen(*message),
            Message::MenuStay(message) => return self.menu_stepped(*message),
            Message::NoticeChosen(action) => return self.notice_chosen(action),
            Message::OpenSelection => return self.open_selection(),
            Message::SelectAll => self.select_all(),
            Message::Move(step, extend) => return self.step(step, extend),
            Message::SetView(view) => {
                self.view = view;
                self.save_prefs();
            }
            Message::SortBy(by) => {
                self.resort(SortConfig { by, ascending: self.sort.by != by || !self.sort.ascending });
            }
            Message::SortKey(by) => self.resort(SortConfig { by, ..self.sort }),
            Message::ToggleReverse => self.resort(SortConfig { ascending: !self.sort.ascending, ..self.sort }),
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
            Message::SearchResults(generation, found)
                if generation == self.search_generation.load(Ordering::Relaxed) =>
            {
                return self.search_found(found);
            }
            Message::EditPath => return self.edit_path(),
            Message::PathChanged(text) => self.path_edit = Some(text),
            Message::PathSubmitted => return self.submit_path(),
            Message::Cut => self.fill_clipboard(ClipboardAction::Cut),
            Message::Copy => self.fill_clipboard(ClipboardAction::Copy),
            Message::Paste => return self.paste(),
            Message::NewFolder | Message::NewFile | Message::NewFromTemplate(_) if self.in_trash() => {}
            Message::NewFolder => return self.ask_new_folder(),
            Message::NewFile => return self.ask_new_file(),
            Message::Rename => return self.start_rename(),
            Message::RenameInput(text) => {
                if let Some(renaming) = &mut self.renaming {
                    renaming.text = text;
                }
            }
            Message::RenameSubmit => return self.commit_rename(),
            Message::Duplicate if !self.in_trash() => return self.duplicate(),
            Message::Extract if !self.in_trash() && archive::available() => return self.extract_selection(),
            Message::Compress if !self.in_trash() && archive::available() => return self.ask_compress(),
            Message::CompressFormat(picked) => self.pick_format(picked),
            Message::RenameMode(by_replace) => return self.set_rename_mode(by_replace),
            Message::RenameWith(text) => self.set_replacement(text),
            Message::InvertSelection => self.invert_selection(),
            Message::SelectPattern if !self.entries.is_empty() => {
                return self.prompt(Dialog::SelectPattern, String::from("*"), None);
            }
            Message::CreateLink if !self.in_trash() => return self.create_links(),
            Message::SubMenu(kind) => return self.open_submenu(kind, false),
            Message::SubMenuHover(index, inside) => self.submenu_hover(index, inside),
            Message::SubMenuExpired(generation) => self.submenu_expired(generation),
            Message::NewFromTemplate(template) => return self.ask_template_name(template),
            Message::OpenTemplates => return self.open_templates(),
            Message::ToggleTag(color) => return self.toggle_tag(color),
            Message::EditTags => return self.edit_tags(),
            Message::Zoom(step) => self.zoom(step),
            Message::SetZoom(level) => self.set_zoom(level),
            Message::ToggleInspector => {
                self.inspector = !self.inspector;
                self.save_prefs();
            }
            Message::SearchHome => return self.search_home(),
            Message::ToggleColumn(column) => self.toggle_column(column),
            Message::ColumnPressed(column) => self.column_drag = Some(column),
            Message::BookmarkPressed(path) => self.bookmark_drag = Some(path),
            Message::ShowShortcuts => self.shortcuts_asked = self.modal.is_none(),
            Message::ToggleQueue => self.toggle_queue(),
            Message::Phones(phones) => {
                self.disk_watch.phones = false;
                self.phones = phones;
            }
            Message::OpenPhone(id) => return self.open_phone(&id),
            Message::PhoneOpened(id, result) => return self.phone_opened(&id, result),
            Message::ClosePhone(id) => return self.close_phone(&id),
            Message::PasteText(text) => return self.paste_text(text),
            Message::Trash => return self.trash_selection(),
            Message::Delete => return self.ask_delete(),
            Message::EmptyTrash if self.trash_count > 0 => {
                return self.prompt(Dialog::EmptyTrash, String::new(), None);
            }
            Message::Restore => return self.restore(self.selected()),
            Message::Properties => return self.properties(),
            Message::Terminal => return self.open_terminal_here(),
            Message::ModalInput(text) => self.modal_input(&text),
            Message::OpenWithDialog => return self.ask_open_with(),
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
            Message::TemplateCreated(result) => return self.template_created(result),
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
                return self.notice_expired(id);
            }
            Message::Undo => return self.undo_last(),
            Message::Job(id, event) => return self.on_job(id, event),
            Message::JobCancel(id) => self.cancel_job(id),
            Message::Resolve(choice) => self.resolve(choice),
            Message::Service(request) => return self.serve(request),
            Message::ToggleForAll => {
                if let Some(Modal { dialog: Dialog::Conflict { for_all, .. }, .. }) = &mut self.modal {
                    *for_all = !*for_all;
                }
            }
            Message::Volumes(volumes) => return self.volumes_found(volumes),
            Message::Mount(object, read_only) => return self.mount(&object, read_only),
            Message::Unmount(object) => return self.disk_job(&object, DiskAction::Unmount),
            Message::Eject(object) => return self.disk_job(&object, DiskAction::Eject),
            Message::Repair(object) => return self.ask_repair(object),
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
            Message::Released => return self.released(),
            Message::DragTick => return self.drag_tick(),
            Message::FocusProbe => return probe_focus(),
            Message::FieldFocus(field, focused) => self.field_focus(field, focused),
            Message::Surveyed(Some(survey)) => return self.surveyed(*survey),
            Message::JobPause(id) => self.toggle_pause(id),
            Message::PauseAll => self.toggle_pause_all(),
            Message::StopAll => {
                self.stop_jobs();
                self.operations = false;
            }
            Message::JobStartNow(id) => self.start_now(id),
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
}
