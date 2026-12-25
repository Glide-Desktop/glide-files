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
    assert!(!app.takes_requests_here(now + super::navigation::PRISTINE));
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

#[test]
fn picking_a_file_in_a_dialog_keeps_the_list_scrolled_where_it_was() {
    use iced::Element;
    use iced::advanced::widget::tree::{State, Tag, Tree};

    fn scrollables(tree: &Tree, tag: Tag, found: &mut Vec<*const ()>) {
        if tree.tag == tag
            && let State::Some(state) = &tree.state
        {
            found.push(std::ptr::from_ref(state.as_ref()).cast());
        }
        for child in &tree.children {
            scrollables(child, tag, found);
        }
    }

    let (mut app, _) = App::new();
    app.chooser = Some(crate::chooser::State::new(crate::chooser::Request::default()));
    let _ = app.open_as_dialog();
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    app.entries = vec![FileEntry::from_path(file.clone()).expect("this crate's manifest")];
    let plain: Element<'_, Message> = iced::widget::scrollable(iced::widget::text("")).into();
    let tag = Tree::new(&plain).tag;

    let mut tree = Tree::new(crate::widgets::chooser::base(&app).expect("a dialog"));
    let mut before = Vec::new();
    scrollables(&tree, tag, &mut before);
    assert!(!before.is_empty(), "the file list scrolls");

    app.select_only(file);
    assert!(crate::widgets::chooser::preview(&app).is_some(), "the picked file is previewed");
    tree.diff(crate::widgets::chooser::base(&app).expect("a dialog"));
    let mut after = Vec::new();
    scrollables(&tree, tag, &mut after);
    assert_eq!(before, after, "the scroll state is kept, not made anew at the top");
}
