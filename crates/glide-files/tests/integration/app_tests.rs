use glide_files::app::{Field, Message, Step, ViewMode, handle_shortcut, key_message, window_events};
use glide_files::config::Look;
use glide_files::i18n::{self, Key, Lang};
use glide_files::theme::ThemeState;
use glide_files::widgets::content::{GRID_PADDING, LIST_PADDING, Metrics, TILE_GAP};
use glide_files::widgets::{ellipsize, menu};
use glide_theme::{Accent, Appearance};
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{Event, Key as IcedKey, Location, Modifiers};
use iced::{Point, Size};

fn press(key: IcedKey, modifiers: Modifiers, text: Option<&str>) -> Option<Message> {
    handle_shortcut(Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: Physical::Code(Code::KeyA),
        location: Location::Standard,
        modifiers,
        repeat: false,
        text: text.map(Into::into),
    })
}

fn named(key: Named, modifiers: Modifiers) -> Option<Message> {
    press(IcedKey::Named(key), modifiers, None)
}

fn chord(c: &str, modifiers: Modifiers) -> Option<Message> {
    press(IcedKey::Character(c.into()), modifiers, Some(c))
}

#[test]
fn keyboard_shortcuts_map_to_intended_messages() {
    let none = Modifiers::empty();
    let ctrl = Modifiers::COMMAND;
    let alt = Modifiers::ALT;
    let shift = Modifiers::SHIFT;

    let cases = [
        (named(Named::Backspace, none), Message::Back),
        (named(Named::ArrowLeft, alt), Message::Back),
        (named(Named::ArrowRight, alt), Message::Forward),
        (named(Named::ArrowUp, alt), Message::Up),
        (named(Named::Home, alt), Message::GoHome),
        (named(Named::ArrowDown, alt), Message::OpenSelection),
        (named(Named::ArrowDown, none), Message::Move(Step::Down, false)),
        (named(Named::ArrowUp, shift), Message::Move(Step::Up, true)),
        (named(Named::Home, none), Message::Move(Step::First, false)),
        (named(Named::End, none), Message::Move(Step::Last, false)),
        (named(Named::Enter, none), Message::OpenSelection),
        (named(Named::Enter, alt), Message::Properties),
        (named(Named::F2, none), Message::Rename),
        (named(Named::F5, none), Message::Reload),
        (named(Named::Delete, none), Message::Trash),
        (named(Named::Delete, shift), Message::Delete),
        (chord("r", ctrl), Message::Reload),
        (chord("h", ctrl), Message::ToggleHidden),
        (chord("l", ctrl), Message::EditPath),
        (chord("f", ctrl), Message::ToggleSearch),
        (chord("a", ctrl), Message::SelectAll),
        (chord("c", ctrl), Message::Copy),
        (chord("x", ctrl), Message::Cut),
        (chord("v", ctrl), Message::Paste),
        (chord("i", ctrl), Message::ToggleInspector),
        (chord("C", ctrl | shift), Message::CopyPath),
        (chord("b", ctrl), Message::BookmarkHere),
        (chord("I", ctrl | shift), Message::InvertSelection),
        (chord("s", ctrl), Message::SelectPattern),
        (chord("N", ctrl | shift), Message::NewFolder),
        (chord("1", ctrl), Message::SetView(ViewMode::Grid)),
        (chord("2", ctrl), Message::SetView(ViewMode::List)),
        (chord("w", ctrl), Message::CloseCurrent),
        (chord("q", ctrl), Message::Quit),
        (chord("t", ctrl), Message::NewTab(None)),
        (named(Named::Tab, ctrl), Message::NextTab(true)),
        (named(Named::Tab, ctrl | shift), Message::NextTab(false)),
        (named(Named::PageDown, ctrl), Message::NextTab(true)),
        (chord("3", alt), Message::SelectTab(2)),
    ];
    for (actual, expected) in cases {
        assert_eq!(actual, Some(expected.clone()), "{expected:?}");
    }
    assert_eq!(chord("n", ctrl), Some(Message::NewWindow(None)));
}

#[test]
fn shortcuts_follow_the_physical_key_on_cyrillic_layouts() {
    let typed = |c: &str, code: Code, modifiers: Modifiers| {
        handle_shortcut(Event::KeyPressed {
            key: IcedKey::Character(c.into()),
            modified_key: IcedKey::Character(c.into()),
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            repeat: false,
            text: Some(c.into()),
        })
    };
    assert_eq!(typed("с", Code::KeyC, Modifiers::COMMAND), Some(Message::Copy));
    assert_eq!(typed("м", Code::KeyV, Modifiers::COMMAND), Some(Message::Paste));
    assert_eq!(typed("Т", Code::KeyN, Modifiers::COMMAND | Modifiers::SHIFT), Some(Message::NewFolder));
    assert_eq!(typed("й", Code::KeyQ, Modifiers::COMMAND), Some(Message::Quit));
    assert_eq!(typed("ф", Code::KeyA, Modifiers::empty()), Some(Message::TypeToSearch(String::from("ф"))));
}

#[test]
fn the_menu_key_and_shift_f10_open_the_context_menu_and_shortcuts_close_it() {
    assert_eq!(named(Named::ContextMenu, Modifiers::empty()), Some(Message::KeyMenu));
    assert_eq!(named(Named::F10, Modifiers::SHIFT), Some(Message::KeyMenu));
    assert_eq!(named(Named::F10, Modifiers::empty()), None);
    for closing in [Message::Trash, Message::Copy, Message::Back, Message::TypeToSearch(String::from("a"))] {
        assert!(closing.dismisses_menu(), "{closing:?}");
    }
    for kept in [Message::Move(Step::Down, false), Message::OpenSelection, Message::Escape, Message::KeyMenu] {
        assert!(!kept.dismisses_menu(), "{kept:?}");
    }
}

#[test]
fn keyboard_highlight_walks_enabled_menu_rows_and_wraps() {
    use glide_files::app::{Menu, MenuKind};
    use menu::{Entry, next_highlight};
    let item = |enabled: bool| Entry::action("row", Message::SelectAll).enabled(enabled);
    let entries = [Entry::heading("h"), item(true), Entry::Separator, item(false), item(true)];
    assert_eq!(next_highlight(&entries, None, Step::Down), Some(1));
    assert_eq!(next_highlight(&entries, Some(1), Step::Down), Some(4), "skips separators and disabled rows");
    assert_eq!(next_highlight(&entries, Some(4), Step::Down), Some(1), "wraps");
    assert_eq!(next_highlight(&entries, None, Step::Up), Some(4));
    assert_eq!(next_highlight(&entries, Some(1), Step::Up), Some(4));
    assert_eq!(next_highlight(&entries, Some(4), Step::Left), Some(4));
    assert_eq!(next_highlight(&[Entry::Separator], None, Step::Down), None);
    let menu = Menu::new(MenuKind::Options, Point::ORIGIN);
    assert_eq!(menu.highlight, None);
    assert!(menu.sub().is_none());
}

fn path(index: usize) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/nowhere/{index}.txt"))
}

const INSIDE: (f64, f64) = (400.0, 300.0);

fn listed_app() -> glide_files::App {
    use glide_files::fs::{FileCategory, FileEntry};
    let (mut app, _) = glide_files::App::new();
    let empty = std::env::temp_dir().join("glide-files-tests");
    std::fs::create_dir_all(&empty).expect("scratch");
    app.current = empty;
    app.view = ViewMode::List;
    *app.entries = (0..6)
        .map(|index| FileEntry {
            name: format!("{index}.txt"),
            path: path(index),
            is_dir: false,
            is_symlink: false,
            size: 0,
            modified: None,
            mode: 0o644,
            category: FileCategory::Text,
            created: None,
            tags: Vec::new(),
        })
        .collect();
    app
}

#[test]
fn escape_unwinds_one_layer_at_a_time() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    assert!(app.menu.as_ref().is_some_and(|menu| menu.highlight.is_some()), "the keyboard menu starts highlighted");
    let _ = app.update(Message::Move(Step::Down, false));
    assert_eq!(app.selection.len(), 1, "arrows walk the menu, not the files");
    let _ = app.update(Message::Escape);
    assert!(app.menu.is_none());
    assert_eq!(app.selection.len(), 1, "the first Escape only closes the menu");
    let _ = app.update(Message::Escape);
    assert!(app.selection.is_empty());
}

#[test]
fn escape_closes_the_search_the_path_field_and_a_dialog_in_one_press() {
    let mut app = listed_app();
    let _ = app.update(Message::TypeToSearch(String::from("o")));
    assert!(app.search.is_some());
    let _ = app.update(Message::Escape);
    assert!(app.search.is_none(), "one Escape leaves the search");
    let _ = app.update(Message::EditPath);
    assert!(app.path_edit.is_some());
    let _ = app.update(Message::Escape);
    assert!(app.path_edit.is_none(), "one Escape leaves the path field");
    let _ = app.update(Message::NewFolder);
    assert!(app.modal.is_some());
    let _ = app.update(Message::Escape);
    assert!(app.modal.is_none(), "one Escape closes the dialog");
}

#[test]
fn stop_and_quit_waits_for_the_cancelled_job_then_exits() {
    use glide_files::app::{Dialog, JobEvent};
    use glide_files::fs::{ClipboardAction, FileClipboard};
    let mut app = listed_app();
    let scratch = std::env::temp_dir().join(format!("glide-quit-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("scratch");
    app.current = scratch.clone();
    app.clipboard = Some(FileClipboard { action: ClipboardAction::Copy, paths: vec![path(9)] });
    let _ = app.update(Message::Paste);
    assert_eq!(app.jobs.len(), 1);
    let _ = app.update(Message::Quit);
    assert!(matches!(app.modal.as_ref().map(|modal| &modal.dialog), Some(Dialog::Quit)), "quitting mid-job asks first");
    let _ = app.update(Message::ModalSubmit);
    assert!(app.is_quitting());
    assert_eq!(app.jobs.len(), 1, "the job is told to stop, not dropped");
    let _ = app.update(Message::Quit);
    assert!(app.modal.is_none(), "asking again while stopping is pointless");
    let _ = app.update(Message::Paste);
    assert_eq!(app.jobs.len(), 1, "no new work starts while quitting");
    let exit = app.update(Message::Job(1, JobEvent::Done(Box::default())));
    assert!(app.jobs.is_empty());
    assert_eq!(exit.units(), 1, "the last job to finish hands back the exit task");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn a_drop_from_another_app_copies_into_the_folder_unless_it_is_already_there() {
    use glide_files::dnd::Event as Dnd;
    let mut app = listed_app();
    let scratch = std::env::temp_dir().join(format!("glide-drop-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("scratch");
    app.current = scratch.clone();
    let _ = app.update(Message::Dnd(Dnd::Drop { paths: vec![scratch.join("here.txt")], at: INSIDE, moved: false }));
    assert!(app.jobs.is_empty(), "dropping a folder's own file back into it does nothing");
    let sidebar = (5.0, 300.0);
    let _ = app.update(Message::Dnd(Dnd::Drop { paths: vec![path(4)], at: sidebar, moved: true }));
    assert!(app.jobs.is_empty(), "a drop on the sidebar never lands in the open folder");
    let _ = app.update(Message::Dnd(Dnd::Drop { paths: vec![path(4)], at: INSIDE, moved: true }));
    assert_eq!(app.jobs.len(), 1, "a foreign file starts a transfer");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn web_content_dropped_from_another_app_becomes_a_file() {
    use glide_files::dnd::{Dropped, Event as Dnd};
    let scratch = std::env::temp_dir().join(format!("glide-drop-data-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch");
    let mut app = listed_app();
    app.current = scratch.clone();
    app.lang = Lang::En;
    let named = Dropped::Named {
        mime: String::from("application/octet-stream;name=\"logo.svg\""),
        name: Some(String::from("logo.svg")),
    };
    let text = Dropped::Data { mime: "text/plain", extension: "txt", image: false };
    let _ = app.update(Message::Dnd(Dnd::DroppedData { at: INSIDE, bytes: b"<svg/>".to_vec(), kind: named }));
    let _ =
        app.update(Message::Dnd(Dnd::DroppedData { at: INSIDE, bytes: b"https://example.com/".to_vec(), kind: text }));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (logo, note) = (scratch.join("logo.svg"), scratch.join("Dropped text.txt"));
    while !(logo.exists() && note.exists()) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(std::fs::read(&logo).expect("logo"), b"<svg/>", "the offered name is kept");
    assert_eq!(std::fs::read(&note).expect("text"), b"https://example.com/");

    app.current = app.trash.files();
    let image = Dropped::Data { mime: "image/png", extension: "png", image: true };
    let task = app.update(Message::Dnd(Dnd::DroppedData { at: INSIDE, bytes: vec![1, 2, 3], kind: image }));
    assert_eq!(task.units(), 0, "nothing is written into the Trash");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn grid_labels_are_shortened_to_two_wrapped_lines() {
    use glide_sdk::theme::TextStyle;
    use glide_sdk::widget::{elide_lines, measure_lines};
    let style = TextStyle::CAP;
    assert_eq!(measure_lines("notes.txt", style, 90.0), 1);
    for name in ["quarterly-summary-for-the-board-meeting.md", "a b c d e f g h i j k l m n o p q r s t.txt"] {
        let shown = elide_lines(name, 70.0, style, 2);
        assert!(measure_lines(&shown, style, 70.0) <= 2, "{shown:?} still needs more than two lines");
        let plain = shown.replace('\u{200B}', "");
        let kept = std::path::Path::new(&plain).extension() == std::path::Path::new(name).extension();
        assert!(kept, "{shown:?} kept its extension");
    }
    assert_eq!(elide_lines("wallpaper.png", 90.0, style, 2), "wallpaper\u{200B}.png", "a short name is left alone");
}

#[test]
fn grid_labels_prefer_to_break_before_the_extension() {
    use glide_sdk::widget::breakable;
    assert_eq!(breakable("wallpaper.png"), "wallpaper\u{200B}.png");
    assert_eq!(breakable("archive.tar.gz"), "archive.tar\u{200B}.gz");
    assert_eq!(breakable(".bashrc"), ".bashrc", "a leading dot is not an extension");
    assert_eq!(breakable("Makefile"), "Makefile");
    assert_eq!(breakable("Звіт за жовтень.pdf"), "Звіт за жовтень.pdf", "words wrap; the extension is not orphaned");
    assert_eq!(breakable("meeting-notes.md"), "meeting-notes.md");
}

#[test]
fn columns_that_do_not_fit_give_way_to_the_name() {
    use glide_files::config::ListColumn;
    use glide_files::widgets::content::{column_width, shown_columns};
    let mut app = listed_app();
    app.columns = ListColumn::ALL.to_vec();
    app.pane = Size::new(791.0, 560.0);
    let shown = shown_columns(&app);
    assert!(shown.len() < ListColumn::ALL.len(), "six columns cannot fit beside a name");
    assert_eq!(shown, ListColumn::ALL[..shown.len()], "they drop from the right, in the chosen order");
    let used: f32 = shown.iter().map(|&column| column_width(column, app.lang)).sum();
    assert!(app.pane.width - used >= 200.0, "the name keeps at least 200 px");
    app.pane = Size::new(1600.0, 560.0);
    assert_eq!(shown_columns(&app).len(), ListColumn::ALL.len(), "a wide window shows them all");
}

#[test]
fn list_columns_are_as_wide_as_their_longest_value_in_either_language() {
    use glide_files::config::ListColumn;
    use glide_files::fs::{widest_days, widest_sizes};
    use glide_files::widgets::content::column_width;
    use glide_sdk::theme::TextStyle;
    use glide_sdk::widget::measure;
    for lang in [Lang::En, Lang::Uk] {
        let modified = column_width(ListColumn::Modified, lang);
        for sample in widest_days(lang) {
            assert!(measure(&sample, TextStyle::NUM) + 24.0 <= modified, "{sample} fits");
        }
        assert!(modified < 168.0, "{lang:?}: a date column no longer reserves 168 px");
        let size = column_width(ListColumn::Size, lang);
        assert!(widest_sizes(lang).iter().all(|sample| measure(sample, TextStyle::NUM) + 24.0 <= size));
        assert!(size < 112.0 && column_width(ListColumn::Kind, lang) < 140.0, "{lang:?}");
    }
}

#[test]
fn a_collapsed_path_bar_keeps_a_way_to_the_hidden_folders() {
    use glide_files::icons::Icon;
    use glide_files::widgets::header::trail;
    let sized = |app: &mut glide_files::App, width: f32| {
        app.follow_window(glide_sdk::window::Window {
            size: Size::new(width, 600.0),
            ..glide_sdk::window::Window::default()
        });
    };
    let mut app = listed_app();
    app.current =
        std::path::PathBuf::from("/srv/projects/customer-archive/two-thousand-twenty-six/quarterly-reports/october");
    sized(&mut app, 2400.0);
    assert!(trail(&app).iter().all(|crumb| crumb.glyph != Some(Icon::More)), "a wide bar shows every folder");
    sized(&mut app, 1000.0);
    let crumbs = trail(&app);
    assert_eq!(
        crumbs[0].path,
        std::path::PathBuf::from("/"),
        "breadcrumb budget: {}",
        glide_files::widgets::header::crumb_room(&app)
    );
    assert_eq!(crumbs[1].glyph, Some(Icon::More), "hidden folders leave an ellipsis instead of vanishing");
    assert_eq!(crumbs.last().map(|crumb| &crumb.path), Some(&app.current));
    assert_eq!(Some(crumbs[1].path.as_path()), crumbs[2].path.parent(), "the ellipsis opens the deepest hidden folder");
    sized(&mut app, 720.0);
    let crumbs = trail(&app);
    assert_eq!(crumbs.len(), 1, "a minimum-size window keeps only the folder on screen");
    assert_eq!(crumbs[0].path, app.current);
    app.current = std::path::PathBuf::from("/srv/projects/october");
    sized(&mut app, 1280.0);
    assert!(
        trail(&app).iter().all(|crumb| crumb.glyph != Some(Icon::More)),
        "a path that fits beside the header controls is not collapsed"
    );
}

#[test]
fn the_information_panel_steps_aside_when_the_window_is_too_narrow_for_it() {
    let mut app = listed_app();
    app.inspector = true;
    let sized = |app: &mut glide_files::App, width: f32| {
        app.follow_window(glide_sdk::window::Window {
            size: Size::new(width, 600.0),
            ..glide_sdk::window::Window::default()
        });
    };
    sized(&mut app, 1280.0);
    assert!(app.inspector_shown());
    sized(&mut app, 720.0);
    assert!(!app.inspector_shown(), "a minimum-size window keeps its room for the files");
    assert!(app.inspector, "and the choice comes back when the window grows again");
}

#[test]
fn the_operations_panel_forgets_itself_once_the_cards_fit_in_the_sidebar() {
    let root = std::env::temp_dir().join(format!("glide-ops-panel-{}", std::process::id()));
    std::fs::create_dir_all(root.join("into")).expect("scratch");
    let mut app = listed_app();
    app.current = root.join("into");
    for index in 0..3 {
        let source = root.join(format!("{index}.bin"));
        std::fs::write(&source, b"x").expect("source");
        app.clipboard = Some(glide_files::fs::FileClipboard {
            action: glide_files::fs::ClipboardAction::Copy,
            paths: vec![source],
        });
        let _ = app.update(Message::Paste);
    }
    assert_eq!(app.jobs.len(), 3);
    assert_eq!(app.jobs.iter().filter(|job| job.launch.is_some()).count(), 1, "a third copy on one disk waits");
    let _ = app.update(Message::ToggleOperations);
    assert!(app.operations_shown());
    if glide_theme::motion::t2() > std::time::Duration::ZERO {
        let opened = std::time::Instant::now();
        let early = app.motion.operations.progress(opened);
        assert!(early < 0.5, "the panel rises in over time instead of popping: {early}");
        let later = app.motion.operations.progress(opened + std::time::Duration::from_secs(1));
        assert!((later - 1.0).abs() < f32::EPSILON, "and settles open");
    }
    let queued = app.jobs.iter().find(|job| job.launch.is_some()).map(|job| job.id).expect("queued");
    let _ = app.update(Message::JobCancel(queued));
    assert!(!app.operations, "two cards fit, so the panel is gone for good");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_zoom_stepper_in_more_answers_left_and_right() {
    let mut app = listed_app();
    app.view = ViewMode::Grid;
    app.grid_zoom = 1;
    let before = app.zoom_level().0;
    let _ = app.update(Message::ToggleOptions);
    let open = app.menu.clone().expect("options menu");
    let stepper = menu::entries(&app, &open)
        .iter()
        .position(|entry| matches!(entry, glide_sdk::menu::Item::Stepper { .. }))
        .expect("zoom row");
    let _ = app.update(Message::MenuHover(stepper, true));
    let _ = app.update(Message::Move(Step::Right, false));
    assert_eq!(app.zoom_level().0, before + 1, "Right steps the zoom up");
    assert!(app.menu.is_some(), "and the menu stays open for the next step");
    let _ = app.update(Message::Move(Step::Left, false));
    assert_eq!(app.zoom_level().0, before);
}

#[test]
fn a_mounted_volume_reports_how_full_it_is() {
    let mut app = listed_app();
    let mount = std::path::PathBuf::from("/run/media/f/KINGSTON");
    assert_eq!(app.usage_of(&mount), None, "nothing is drawn before the first survey");
    app.usage.insert(mount.clone(), (25, 100));
    assert!((app.usage_of(&mount).unwrap_or_default() - 0.75).abs() < f32::EPSILON);
    app.usage.insert(mount.clone(), (0, 0));
    assert_eq!(app.usage_of(&mount), None, "a volume reporting no size draws no bar");
}

#[test]
fn a_bookmark_shows_its_press_until_the_button_is_released() {
    let mut app = listed_app();
    let mark = std::path::PathBuf::from("/nowhere/mark");
    let _ = app.update(Message::BookmarkPressed(mark.clone()));
    assert!(app.is_bookmark_pressed(&mark), "a bookmark has no button press of its own, so the app keeps it");
    let _ = app.update(Message::Released);
    assert!(!app.is_bookmark_pressed(&mark));
}

#[test]
fn list_names_leave_room_for_their_tag_dots_and_link_mark() {
    use glide_files::widgets::content::marks_width;
    let mut entry = listed_app().entries.remove(0);
    assert!(marks_width(&entry).abs() < f32::EPSILON, "a plain file needs no room");
    entry.tags = vec![String::from("Red"), String::from("Blue"), String::from("project")];
    let dots = marks_width(&entry);
    assert!(dots > 2.0 * 8.0, "two colour dots and their gap are kept clear of the name");
    entry.is_symlink = true;
    assert!(marks_width(&entry) > dots, "so is the link arrow");
}

#[test]
fn the_pointer_and_the_keyboard_share_one_menu_highlight() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    let highlight = |app: &glide_files::App| app.menu.as_ref().and_then(|menu| menu.highlight);
    let first = highlight(&app).expect("first");
    let _ = app.update(Message::MenuHover(5, true));
    assert_eq!(highlight(&app), Some(5), "the row under the pointer takes the highlight");
    let _ = app.update(Message::Move(Step::Down, false));
    assert!(highlight(&app) > Some(5), "arrows carry on from where the pointer left it");
    let moved = highlight(&app);
    let _ = app.update(Message::MenuHover(5, false));
    assert_eq!(highlight(&app), moved, "leaving a row the keyboard already left changes nothing");
    let _ = app.update(Message::MenuHover(first, true));
    let _ = app.update(Message::MenuHover(first, false));
    assert_eq!(highlight(&app), None, "leaving the menu clears the highlight");
}

#[test]
fn the_sidebar_marks_the_current_place_until_a_search_takes_over() {
    let mut app = listed_app();
    let here = app.current.clone();
    assert_eq!(app.sidebar_active(), Some(here.as_path()));
    let _ = app.update(Message::TypeToSearch(String::from("o")));
    assert_eq!(app.sidebar_active(), None, "search results belong to no sidebar place");
}

#[test]
fn a_rubber_band_in_the_trash_selects_the_row_under_it() {
    use glide_files::widgets::content::LIST_HEADER;
    use glide_files::widgets::{HEADER_HEIGHT, SIDEBAR_WIDTH, TRASH_BANNER};
    let mut app = listed_app();
    app.current = app.trash.files();
    app.pane = Size::new(700.0, 400.0);
    let row = Metrics::default().row;
    let top = HEADER_HEIGHT + 1.0 + TRASH_BANNER + 1.0 + LIST_HEADER + 4.0;
    assert!((app.content_top() - (HEADER_HEIGHT + 1.0 + TRASH_BANNER + 1.0)).abs() < f32::EPSILON);
    let middle = top + 2.5 * row;
    let _ = app.update(Message::PressedBackground);
    let _ = app.update(Message::Cursor(Point::new(SIDEBAR_WIDTH + 60.0, middle - 2.0)));
    let _ = app.update(Message::Cursor(Point::new(SIDEBAR_WIDTH + 90.0, middle + 2.0)));
    assert_eq!(app.selection.len(), 1);
    assert!(app.selection.contains(&path(2)), "the banner above the list is not part of the rows");
}

#[test]
fn going_up_from_the_trash_does_not_open_its_internals() {
    let mut app = listed_app();
    assert!(app.update(Message::Up).units() > 0, "an ordinary folder lists its parent");
    app.current = app.trash.files();
    assert_eq!(app.update(Message::Up).units(), 0, "the Trash has no parent folder to show");
}

#[test]
fn a_toast_stays_while_the_pointer_rests_on_it() {
    use glide_files::app::{Hover, Notice, NoticeAction};
    let mut app = listed_app();
    app.notice = Some(Notice { id: 7, text: String::from("Moved"), action: Some(NoticeAction::Undo) });
    let _ = app.update(Message::Hover(Hover::Toast, true));
    let again = app.update(Message::NoticeExpired(7));
    assert!(app.notice.is_some(), "the Undo button does not vanish from under the pointer");
    assert_eq!(again.units(), 1, "the timeout starts over instead");
    let _ = app.update(Message::Hover(Hover::Toast, false));
    let _ = app.update(Message::NoticeExpired(7));
    assert!(app.notice.is_none(), "once the pointer leaves, the next timeout closes it");
    let _ = app.update(Message::Hover(Hover::Toast, true));
    app.notice = Some(Notice { id: 8, text: String::from("Copied"), action: None });
    let _ = app.update(Message::DismissNotice(8));
    let _ = app.update(Message::Tick);
    app.notice = Some(Notice { id: 9, text: String::from("Deleted"), action: None });
    let _ = app.update(Message::NoticeExpired(9));
    assert!(app.notice.is_none(), "a toast closed under the pointer does not hold the next one open");
}

#[test]
fn a_volume_trash_is_treated_as_the_trash() {
    use glide_files::icons::Icon;
    use glide_files::widgets::header::trail;
    let mut app = listed_app();
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let stick = std::env::temp_dir().join(format!("glide-stick-{}", std::process::id()));
    let files = stick.join(format!(".Trash-{uid}/files"));
    std::fs::create_dir_all(files.join("Archive")).expect("volume trash");
    app.current = files.join("Archive");
    assert!(app.in_trash(), "a folder inside a stick's trash is still the Trash");
    let _ = app.update(Message::NewFolder);
    assert!(app.modal.is_none(), "so nothing is created there");
    app.follow_window(glide_sdk::window::Window {
        size: Size::new(1280.0, 800.0),
        ..glide_sdk::window::Window::default()
    });
    let crumbs = trail(&app);
    assert_eq!(crumbs[0].glyph, Some(Icon::Trash));
    assert_eq!(crumbs[0].path, app.trash.files(), "the first crumb leads back to the whole Trash");
    assert_eq!(crumbs[1].path, files.join("Archive"));
    app.current = files.clone();
    assert_eq!(app.update(Message::Up).units(), 0, "its files folder has no parent to show either");
    assert_eq!(app.location_name(&files), Key::Trash.text(app.lang));
    let _ = std::fs::remove_dir_all(stick);
}

#[test]
fn a_special_file_that_cannot_be_copied_is_reported_in_the_interface_language() {
    let err = std::io::Error::new(std::io::ErrorKind::Unsupported, "special file");
    assert_eq!(i18n::io_error(&err, Lang::Uk), Key::ErrUnsupported.text(Lang::Uk));
    assert!(!i18n::io_error(&err, Lang::Uk).contains("special"), "no English leaks into the Ukrainian toast");
}

#[test]
fn a_rename_that_fails_keeps_its_field_instead_of_retrying_forever() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    assert!(app.renaming.is_some());
    let _ = app.update(Message::RenameInput(String::from("a/b")));
    let _ = app.update(Message::Pressed(path(2)));
    assert!(app.renaming.is_some(), "the field stays open so the name can be fixed");
    assert!(app.notice.is_some(), "and the reason is shown");
    assert!(!app.selection.contains(&path(2)), "the click that tried to leave is not carried out");
    let _ = app.update(Message::Escape);
    assert!(app.renaming.is_none(), "Escape still gives up on the rename");
}

#[test]
fn a_rename_whose_file_vanished_does_not_hold_the_window_hostage() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    let _ = app.update(Message::RenameInput(String::from("kept.txt")));
    app.entries.retain(|entry| entry.path != path(1));
    let _ = app.update(Message::Pressed(path(2)));
    assert!(app.renaming.is_none(), "an item that left the listing takes its hidden field with it");
    assert!(app.selection.contains(&path(2)), "so the click goes through");
}

#[test]
fn a_menu_highlight_does_not_stay_on_a_row_that_became_disabled() {
    use glide_files::widgets::menu::{Entry, entries};
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    let properties = Key::Properties.text(app.lang);
    let open = app.menu.clone().expect("menu");
    let index = entries(&app, &open)
        .iter()
        .position(|entry| matches!(entry, Entry::Action { label, .. } if label == properties))
        .expect("properties row");
    let _ = app.update(Message::MenuHover(index, true));
    assert_eq!(app.menu.as_ref().and_then(|menu| menu.highlight), Some(index));
    app.selection.insert(path(2));
    let _ = app.update(Message::Frame(std::time::Instant::now()));
    assert_eq!(app.menu.as_ref().and_then(|menu| menu.highlight), None, "Properties is disabled for two items");
}

#[test]
fn the_menu_key_ignores_a_selection_that_is_not_shown() {
    use glide_files::app::MenuKind;
    let mut app = listed_app();
    app.selection.insert(std::path::PathBuf::from("/nowhere/.hidden-folder"));
    let _ = app.update(Message::KeyMenu);
    assert_eq!(app.menu.as_ref().map(|menu| menu.kind.clone()), Some(MenuKind::Background));
}

#[test]
fn a_new_press_replaces_the_pending_click_on_a_selected_item() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Modifiers(iced::keyboard::Modifiers::CTRL));
    let _ = app.update(Message::Pressed(path(2)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Modifiers(iced::keyboard::Modifiers::empty()));
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Pressed(path(4)));
    let _ = app.update(Message::Released);
    assert!(app.selection.contains(&path(4)) && app.selection.len() == 1, "the last press decides the selection");
}

#[test]
fn a_late_result_does_not_select_items_in_a_folder_already_left() {
    use glide_files::app::Outcome;
    let mut app = listed_app();
    let elsewhere = std::path::PathBuf::from("/somewhere/else/link");
    let _ = app.update(Message::Done(Outcome { select: vec![elsewhere.clone()], ..Outcome::default() }));
    assert!(!app.selection.contains(&elsewhere), "the folder it was made in is no longer shown");
    let here = app.current.join("made-here.txt");
    let _ = app.update(Message::Done(Outcome { select: vec![here.clone()], ..Outcome::default() }));
    assert!(app.selection.contains(&here), "an item made in the shown folder is selected for the coming refresh");
}

#[test]
fn the_status_line_counts_only_selected_items_that_are_shown() {
    use glide_files::widgets::status::summary;
    let mut app = listed_app();
    app.selection.insert(std::path::PathBuf::from("/nowhere/.hidden-folder"));
    assert_eq!(summary(&app), i18n::items(6, app.lang), "a hidden item kept selected is not counted");
    app.selection.insert(path(2));
    assert!(summary(&app).starts_with(&i18n::selected(1, app.lang)));
}

#[test]
fn file_shortcuts_wait_while_a_name_or_path_is_being_typed() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(3)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    for shortcut in [Message::Duplicate, Message::Properties, Message::NewFolder, Message::Trash, Message::Delete] {
        let _ = app.update(shortcut);
        assert!(app.modal.is_none() && app.jobs.is_empty(), "Ctrl+D, Ctrl+I, Ctrl+Shift+N and Del stay in the field");
    }
    let _ = app.update(Message::Escape);
    let _ = app.update(Message::EditPath);
    let _ = app.update(Message::Secondary(path(3)));
    let _ = app.update(Message::ContextMenu(Point::new(400.0, 200.0)));
    let _ = app.update(Message::Menu(Box::new(Message::Delete)));
    assert!(app.path_edit.is_none(), "choosing from a menu leaves the path field");
    assert!(app.modal.is_some(), "and the chosen action still runs");
}

#[test]
fn the_toast_undo_button_works_while_a_name_is_being_typed() {
    use glide_files::app::{Notice, NoticeAction};
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(3)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    app.notice = Some(Notice { id: 4, text: String::from("Moved"), action: Some(NoticeAction::Undo) });
    let _ = app.update(Message::Undo);
    assert!(app.notice.is_some(), "Ctrl+Z typed into the field is not an undo");
    let _ = app.update(Message::NoticeChosen(NoticeAction::Undo));
    assert!(app.renaming.is_none(), "clicking the toast leaves the field like any click");
    assert!(app.notice.is_none(), "and the undo runs");
}

#[test]
fn pressing_f2_again_keeps_the_name_being_typed() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(3)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    let _ = app.update(Message::RenameInput(String::from("draft")));
    let _ = app.update(Message::Rename);
    assert_eq!(app.renaming.as_ref().map(|renaming| renaming.text.as_str()), Some("draft"));
}

#[test]
fn nothing_new_is_created_inside_the_trash() {
    let mut app = listed_app();
    app.current = app.trash.files();
    let _ = app.update(Message::NewFolder);
    let _ = app.update(Message::NewFile);
    assert!(app.modal.is_none(), "Ctrl+Shift+N in the Trash asks for nothing");
}

#[test]
fn a_search_result_offers_its_folder() {
    let labels = |app: &glide_files::App| -> Vec<String> {
        let menu = app.menu.as_ref().expect("menu");
        menu::entries(app, menu)
            .into_iter()
            .filter_map(|entry| match entry {
                menu::Entry::Action { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    };
    let show = Key::ShowInFolder.text(Lang::Uk);
    let mut app = listed_app();
    app.lang = Lang::Uk;
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    assert!(!labels(&app).iter().any(|label| label == show), "a plain folder view needs no detour");
    let _ = app.update(Message::Escape);
    let _ = app.update(Message::TypeToSearch(String::from("1")));
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    assert!(labels(&app).iter().any(|label| label == show));
}

#[test]
fn renaming_a_search_result_runs_the_search_again() {
    use glide_files::fs::FileEntry;
    let mut app = listed_app();
    let scratch = std::env::temp_dir().join(format!("glide-search-rename-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("scratch");
    std::fs::write(scratch.join("old.txt"), b"x").expect("file");
    app.current = scratch.clone();
    *app.entries = FileEntry::from_path(scratch.join("old.txt")).into_iter().collect();
    let _ = app.update(Message::TypeToSearch(String::from("o")));
    *app.entries = FileEntry::from_path(scratch.join("old.txt")).into_iter().collect();
    if let Some(search) = app.search.as_mut() {
        search.pending = false;
    }
    let _ = app.update(Message::Pressed(scratch.join("old.txt")));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    let _ = app.update(Message::RenameInput(String::from("new.txt")));
    let _ = app.update(Message::RenameSubmit);
    assert!(scratch.join("new.txt").exists());
    assert!(app.search.as_ref().is_some_and(|search| search.pending), "the results are fetched again");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn f2_keeps_the_path_editor_open_without_starting_a_rename() {
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::EditPath);
    let editing = app.path_edit.clone();
    assert!(editing.is_some());
    let _ = app.update(Message::Rename);
    assert!(app.renaming.is_none());
    assert_eq!(app.path_edit, editing);
}

#[test]
fn reload_and_directory_changes_restart_the_current_search() {
    use glide_files::app::Search;

    for message in [Message::Reload, Message::DirChanged] {
        let mut app = listed_app();
        app.search = Some(Search { query: String::from("needle"), pending: false });
        let _ = app.update(message);
        let search = app.search.as_ref().expect("search stays open");
        assert_eq!(search.query, "needle");
        assert!(search.pending, "the current query is searched again");
        let count = app.entries.len();
        let _ = app.update(Message::SearchResults(0, Vec::new()));
        assert_eq!(app.entries.len(), count, "results from before the reload are ignored");
    }
}

#[test]
fn an_empty_open_with_search_clears_selection_and_enter_keeps_the_dialog_open() {
    use glide_files::app::Dialog;

    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::OpenWithDialog);
    let _ = app.update(Message::PickApp(String::from("missing.desktop")));
    let _ = app.update(Message::ModalInput(String::from("no-such-application-893475")));
    let modal = app.modal.as_ref().expect("open with dialog");
    assert!(matches!(&modal.dialog, Dialog::OpenWith { chosen, .. } if chosen.is_empty()));
    let _ = app.update(Message::ModalSubmit);
    assert!(app.modal.is_some(), "Enter cannot submit an empty selection");
}

#[test]
fn finishing_a_move_only_clears_the_clipboard_that_started_it() {
    use glide_files::app::JobEvent;
    use glide_files::fs::jobs::Report;
    use glide_files::fs::{ClipboardAction, FileClipboard};

    for changed in [false, true] {
        let mut app = listed_app();
        app.clipboard = Some(FileClipboard { action: ClipboardAction::Cut, paths: vec![path(8)] });
        let _ = app.update(Message::Paste);
        let id = app.jobs.last().expect("move job").id;
        let newer = FileClipboard { action: ClipboardAction::Copy, paths: vec![path(9)] };
        if changed {
            app.clipboard = Some(newer.clone());
        }
        let report = Report { done: vec![(path(8), app.current.join("8.txt"))], ..Report::default() };
        let _ = app.update(Message::Job(id, JobEvent::Done(Box::new(report))));
        if changed {
            assert_eq!(app.clipboard, Some(newer), "a newer clipboard survives an older move");
        } else {
            assert!(app.clipboard.is_none(), "a completed cut consumes its own clipboard");
        }
    }
}

#[test]
fn association_reload_is_allowed_while_a_dialog_is_open() {
    assert!(Message::ReloadExtensions.passes_modal());
}

#[test]
fn view_and_sort_preferences_survive_restart_without_touching_user_state() {
    use glide_files::fs::SortBy;

    let child_state = std::env::var_os("GLIDE_FILES_PREFS_TEST_STATE");
    if child_state.is_none() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos();
        let state = std::env::temp_dir().join(format!("glide-files-prefs-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&state).expect("isolated state directory");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "view_and_sort_preferences_survive_restart_without_touching_user_state", "--nocapture"])
            .env("XDG_STATE_HOME", &state)
            .env("GLIDE_FILES_PREFS_TEST_STATE", &state)
            .output()
            .expect("isolated preferences test");
        std::fs::remove_dir_all(&state).expect("remove isolated state");
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    assert_eq!(std::env::var_os("XDG_STATE_HOME"), child_state);
    let mut app = listed_app();
    let ascending = app.sort.ascending;
    let _ = app.update(Message::SortKey(app.sort.by));
    assert_eq!(app.sort.ascending, ascending, "choosing the checked key again keeps the order");
    let _ = app.update(Message::SortKey(SortBy::Size));
    assert_eq!((app.sort.by, app.sort.ascending), (SortBy::Size, ascending));
    let _ = app.update(Message::SortBy(SortBy::Size));
    assert_eq!(app.sort.ascending, !ascending, "a second click on the header reverses");
    for view in [ViewMode::Grid, ViewMode::List, ViewMode::Grid, ViewMode::List] {
        let _ = app.update(Message::SetView(view));
        let (restored, _) = glide_files::App::new();
        assert_eq!(restored.view, view, "the last selected view survives restarting Files");
        assert_eq!(restored.sort, app.sort, "changing the view preserves sorting");
    }
}

#[test]
fn ctrl_z_inside_a_text_field_never_reverts_a_file_operation() {
    use glide_files::app::{Outcome, Undo};
    let mut app = listed_app();
    let done = Outcome {
        text: Some(String::from("moved")),
        select: Vec::new(),
        undo: Some(Undo::Restore(Vec::new())),
        clear_clipboard: false,
    };
    let _ = app.update(Message::Done(done));
    assert!(app.notice.is_some());
    let _ = app.update(Message::Pressed(path(2)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::Rename);
    let _ = app.update(Message::Undo);
    assert!(app.notice.is_some(), "Ctrl+Z while renaming leaves the undo alone");
    let _ = app.update(Message::Escape);
    let _ = app.update(Message::EditPath);
    let _ = app.update(Message::Undo);
    assert!(app.notice.is_some(), "and so does Ctrl+Z in the path field");
    let _ = app.update(Message::Escape);
    let _ = app.update(Message::Undo);
    assert!(app.notice.is_none(), "outside a field it undoes");
}

#[test]
fn undoing_a_move_recreates_the_folders_it_came_from() {
    use glide_files::app::{Outcome, Undo};
    let scratch = std::env::temp_dir().join(format!("glide-undo-merge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("dst/box")).expect("dst");
    std::fs::write(scratch.join("dst/box/one.txt"), "1").expect("moved file");
    let mut app = listed_app();
    let pair = (scratch.join("src/box/one.txt"), scratch.join("dst/box/one.txt"));
    let done = Outcome {
        text: Some(String::from("moved")),
        select: Vec::new(),
        undo: Some(Undo::MoveBack(vec![pair])),
        clear_clipboard: false,
    };
    let _ = app.update(Message::Done(done));
    let _ = app.update(Message::Undo);
    let back = scratch.join("src/box/one.txt");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !back.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(back.exists(), "the merged file went back although its folder had been removed");
    assert!(scratch.join("dst/box").is_dir(), "the folder it was merged into stays");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn leaving_the_folder_by_keyboard_ends_an_inline_rename() {
    for leave in [Message::GoHome, Message::KeyMenu] {
        let mut app = listed_app();
        let _ = app.update(Message::Pressed(path(3)));
        let _ = app.update(Message::Released);
        let _ = app.update(Message::Rename);
        assert!(app.renaming.is_some());
        let _ = app.update(leave.clone());
        assert!(app.renaming.is_none(), "{leave:?}");
    }
}

#[test]
fn shift_arrows_grow_and_shrink_the_range_from_where_it_started() {
    use std::path::PathBuf;
    let mut app = listed_app();
    let selected = |app: &glide_files::App| {
        let mut picked: Vec<PathBuf> = app.selection.iter().cloned().collect();
        picked.sort();
        picked
    };
    let _ = app.update(Message::Pressed(path(2)));
    let _ = app.update(Message::Released);
    for _ in 0..2 {
        let _ = app.update(Message::Move(Step::Down, true));
    }
    assert_eq!(selected(&app), [path(2), path(3), path(4)]);
    let _ = app.update(Message::Move(Step::Up, true));
    assert_eq!(selected(&app), [path(2), path(3)], "moving back shrinks the range");
    for _ in 0..3 {
        let _ = app.update(Message::Move(Step::Up, true));
    }
    assert_eq!(selected(&app), [path(0), path(1), path(2)], "and it crosses its starting point");
    let _ = app.update(Message::Move(Step::Down, false));
    assert_eq!(selected(&app), [path(1)], "a plain arrow moves from the cursor, not the anchor");
    let _ = app.update(Message::SelectAll);
    let _ = app.update(Message::Move(Step::Down, true));
    assert_eq!(selected(&app).len(), 6, "Shift+Down after Select All keeps everything");
    let _ = app.update(Message::Move(Step::Up, true));
    assert_eq!(selected(&app).len(), 5, "and Shift+Up gives back the last row");
}

#[test]
fn escape_reaches_the_app_even_when_a_text_field_captured_it() {
    assert_eq!(named(Named::Escape, Modifiers::empty()), None, "handled once, by key_message");
    let escape = Event::KeyPressed {
        key: IcedKey::Named(Named::Escape),
        modified_key: IcedKey::Named(Named::Escape),
        physical_key: Physical::Code(Code::Escape),
        location: Location::Standard,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    };
    for captured in [true, false] {
        assert_eq!(key_message(&escape, captured), Some(Message::Escape));
    }
    let ctrl_a = |captured| {
        key_message(
            &Event::KeyPressed {
                key: IcedKey::Character("a".into()),
                modified_key: IcedKey::Character("a".into()),
                physical_key: Physical::Code(Code::KeyA),
                location: Location::Standard,
                modifiers: Modifiers::CTRL,
                repeat: false,
                text: None,
            },
            captured,
        )
    };
    assert_eq!(ctrl_a(false), Some(Message::SelectAll));
    assert_eq!(ctrl_a(true), None, "a shortcut a focused field used stays with the field");
}

#[test]
fn the_mouse_side_buttons_walk_the_history() {
    use iced::event::Status;
    use iced::mouse::{Button, Event as Mouse};
    let window = iced::window::Id::unique();
    let pressed = |button| window_events(iced::Event::Mouse(Mouse::ButtonPressed(button)), Status::Ignored, window);
    assert_eq!(pressed(Button::Back), Some(Message::Back));
    assert_eq!(pressed(Button::Forward), Some(Message::Forward));
    assert_eq!(pressed(Button::Middle), None);
}

#[test]
fn printable_keys_start_type_ahead_search() {
    assert_eq!(chord("д", Modifiers::empty()), Some(Message::TypeToSearch(String::from("д"))));
    assert_eq!(press(IcedKey::Named(Named::Tab), Modifiers::empty(), Some("\t")), Some(Message::ModalFocus(true)));
    assert_eq!(press(IcedKey::Named(Named::Tab), Modifiers::SHIFT, Some("\t")), Some(Message::ModalFocus(false)));
    assert_eq!(chord("q", Modifiers::ALT), None);
}

#[test]
fn modal_dialogs_swallow_shortcut_actions() {
    for blocked in [
        Message::Trash,
        Message::Delete,
        Message::OpenSelection,
        Message::Paste,
        Message::Back,
        Message::TypeToSearch(String::from("a")),
    ] {
        assert!(!blocked.passes_modal(), "{blocked:?}");
    }
    for allowed in [Message::ModalSubmit, Message::ModalCancel, Message::Escape, Message::Tick] {
        assert!(allowed.passes_modal(), "{allowed:?}");
    }
}

#[test]
fn a_conflict_dialog_is_wide_enough_for_its_buttons_in_every_language() {
    use glide_files::app::Dialog;
    use glide_files::fs::jobs::Question;
    use glide_files::widgets::dialogs::card_width;
    use glide_sdk::theme::TextStyle;
    let button = TextStyle { weight: 600, ..TextStyle::MENU_ITEM };
    let side = 2.0 * glide_files::theme::SP5;
    for lang in [Lang::Uk, Lang::En] {
        for (folders, both, primary) in [(true, Key::KeepBothFolders, Key::Merge), (false, Key::KeepBoth, Key::Replace)]
        {
            let question = Question::new(&path(1), &path(2), folders);
            let width = card_width(&Dialog::Conflict { job: 1, question, for_all: false }, lang);
            let row: f32 = [Key::StopJob, Key::Skip, both, primary]
                .iter()
                .map(|key| {
                    glide_sdk::widget::measure(key.text(lang), button)
                        + 2.0 * glide_files::theme::SP4
                        + glide_files::theme::SP2
                })
                .sum();
            assert!(row <= width - side, "{lang:?} folders={folders}: {row} px of buttons in a {width} px card");
        }
    }
    assert_eq!(Key::KeepBothFolders.uk(), "Залишити обидві", "folders take the feminine form, like the hint");
}

#[test]
fn a_properties_card_stays_inside_a_small_window() {
    use glide_files::widgets::dialogs::shown_name;
    let huge = "quarterly-summary-for-the-board-meeting-with-appendices-".repeat(5) + ".md";
    let shown = shown_name(&huge);
    assert!(shown.chars().count() < huge.chars().count() / 2, "a 285-character name is shortened: {shown:?}");
    let extension = std::path::Path::new(&shown).extension().and_then(|ext| ext.to_str());
    assert!(extension == Some("md") && shown.contains('…'), "{shown:?}");
    assert_eq!(shown_name("notes.txt").replace('\u{200B}', ""), "notes.txt");

    let mut app = listed_app();
    app.follow_window(glide_sdk::window::Window { size: Size::new(720.0, 480.0), ..app.window() });
    assert_eq!(app.window_size(), Size::new(720.0, 480.0), "the card is capped to the window it opens in");
}

#[test]
fn the_trash_view_watches_the_trash_of_every_mounted_volume() {
    use glide_files::app::survey;
    let usb = std::env::temp_dir().join(format!("glide-watch-usb-{}", std::process::id()));
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let files = usb.join(format!(".Trash-{uid}/files"));
    std::fs::create_dir_all(&files).expect("volume trash");
    std::fs::write(files.join("photo.jpg"), "x").expect("trashed item");
    let mut app = listed_app();
    app.current = app.trash.files();
    std::fs::create_dir_all(&app.current).expect("the home trash exists, as it does once anything was trashed");
    let mounted = std::slice::from_ref(&usb);
    let found = survey(&app.trash, &app.trash.on_volumes(mounted), mounted, app.current.clone());
    assert_eq!((found.elsewhere.clone(), found.fallback.clone()), (vec![files.clone()], None));
    assert!(found.trash_count >= 1, "the item on the stick is counted");
    let _ = app.update(Message::Surveyed(Some(Box::new(found))));
    assert_eq!(app.watched(), vec![app.trash.files(), files], "the merged view refreshes for both");
    app.current = usb.clone();
    assert_eq!(app.watched(), vec![usb.clone()], "any other folder watches only itself");
    let _ = std::fs::remove_dir_all(usb);
}

#[test]
fn a_folder_removed_while_open_is_left_for_its_nearest_parent() {
    use glide_files::app::survey;
    let gone = std::env::temp_dir().join(format!("glide-gone-{}", std::process::id())).join("deep/er");
    let found = survey(&glide_files::fs::Trash::user(), &[], &[], gone.clone());
    assert_eq!(found.fallback, Some(std::env::temp_dir()), "the checks run off the UI thread and report back");
    assert_eq!(found.current, gone);
}

#[test]
fn a_bookmark_of_a_listed_device_is_not_shown_twice() {
    use glide_files::fs::Place;
    use glide_files::icons::Icon;
    use std::path::PathBuf;
    let mut app = listed_app();
    let mount = PathBuf::from("/run/media/user/KINGSTON");
    app.drives = vec![
        Place { name: String::from("File System"), path: PathBuf::from("/"), icon: Icon::Drive },
        Place { name: String::from("KINGSTON"), path: mount.clone(), icon: Icon::Drive },
    ];
    let music = path(1);
    app.bookmarks = [PathBuf::from("/"), mount.clone(), music.clone()]
        .into_iter()
        .map(|path| Place { name: String::from("mark"), path, icon: Icon::Folder })
        .collect();
    let shown: Vec<PathBuf> = app.shown_bookmarks().map(|mark| mark.path.clone()).collect();
    assert_eq!(shown, vec![music], "a device row and its bookmark would light up together");
    assert!(app.is_device(&mount) && !app.is_device(&path(2)));
}

#[test]
fn the_search_field_knows_when_it_has_the_keyboard() {
    let mut app = listed_app();
    assert!(!app.is_search_focused());
    let _ = app.update(Message::ToggleSearch);
    assert!(app.is_search_focused(), "Ctrl+F puts the caret in the field, so its lead glyph turns accent");
    let _ = app.update(Message::Escape);
    assert!(!app.is_search_focused());
    let _ = app.update(Message::TypeToSearch(String::from("n")));
    assert!(app.is_search_focused(), "typing to search does too");
    let _ = app.update(Message::EditPath);
    assert!(!app.is_search_focused(), "the path field takes the keyboard away");
    assert_eq!(app.focused_field(), Some(Field::Path), "and wears the focus ring");
    let _ = app.update(Message::FieldFocus(Field::Search, true));
    assert!(app.is_search_focused(), "a click is answered by asking each field itself");
    let _ = app.update(Message::FieldFocus(Field::Path, false));
    assert!(app.is_search_focused(), "a field that lost nothing keeps the ring where it is");
    let press = iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left));
    assert!(matches!(
        window_events(press, iced::event::Status::Ignored, iced::window::Id::unique()),
        Some(Message::FocusProbe)
    ));
    let _ = app.update(Message::Escape);
    let _ = app.update(Message::NewFolder);
    assert_eq!(app.focused_field(), Some(Field::Modal), "a dialog's name field starts focused");
    let _ = app.update(Message::ModalCancel);
    assert_eq!(app.focused_field(), None, "and its ring goes with the dialog");
}

#[test]
fn a_typed_path_is_read_from_the_folder_on_screen() {
    use glide_files::app::expand_path;
    use std::path::PathBuf;
    let here = PathBuf::from("/srv/media/Documents");
    assert_eq!(expand_path("Projects", &here), here.join("Projects"));
    assert_eq!(expand_path("../Music/./Live", &here), PathBuf::from("/srv/media/Music/Live"));
    assert_eq!(expand_path("/etc/../usr/", &here), PathBuf::from("/usr"));
    assert_eq!(expand_path("..", &PathBuf::from("/")), PathBuf::from("/"), "nothing above the root");
    assert_eq!(expand_path("file:///tmp/My%20Dir", &here), PathBuf::from("/tmp/My Dir"));
    let home = glide_files::fs::home_dir().expect("home");
    assert_eq!(expand_path("~/Downloads", &here), home.join("Downloads"));
}

#[test]
fn a_search_title_shortens_the_query_and_keeps_its_quotes() {
    use glide_files::widgets::header::search_title;
    assert_eq!(search_title("Search", "quarterly", 400.0), "Search «quarterly»");
    let full = glide_sdk::widget::measure("Search «quarterly»", glide_sdk::theme::TextStyle::WIN_TITLE);
    let narrow = search_title("Search", "quarterly", full - 20.0);
    assert!(narrow.starts_with("Search «q") && narrow.ends_with("…»"), "the query is cut at its end: {narrow:?}");
    assert_eq!(search_title("Пошук", "quarterly", 40.0), "Пошук", "with no room for the query only the label stays");
}

#[test]
fn every_catalogue_entry_is_translated() {
    for key in Key::ALL {
        assert!(!key.en().trim().is_empty(), "{key:?} lacks English");
        assert!(!key.uk().trim().is_empty(), "{key:?} lacks Ukrainian");
    }
}

#[test]
fn item_counts_use_ukrainian_plural_forms() {
    let uk = |n| i18n::items(n, Lang::Uk);
    assert_eq!(uk(1), "1 об’єкт");
    assert_eq!(uk(3), "3 об’єкти");
    assert_eq!(uk(5), "5 об’єктів");
    assert_eq!(uk(11), "11 об’єктів");
    assert_eq!(uk(12), "12 об’єктів");
    assert_eq!(uk(21), "21 об’єкт");
    assert_eq!(uk(104), "104 об’єкти");
    assert_eq!(i18n::items(1, Lang::En), "1 item");
    assert_eq!(i18n::items(0, Lang::En), "0 items");
}

#[test]
fn the_configured_language_wins_over_the_locale() {
    let english = Look::parse("[general]\nlanguage = \"en\"\n", false);
    assert_eq!(i18n::lang_of(&english), Lang::En);
    let ukrainian = Look::parse("[general]\nlanguage = \"uk\"\n", false);
    assert_eq!(i18n::lang_of(&ukrainian), Lang::Uk);
    assert_eq!(i18n::lang_of(&Look::parse("", false)), i18n::system_lang());
}

#[test]
fn a_new_look_from_the_host_rethemes_files_and_renames_its_places() {
    let (mut app, _) = glide_files::App::with_look(Look::parse("[general]\nlanguage = \"uk\"\n", false));
    let look =
        Look::parse("[general]\nlanguage = \"en\"\n\n[topbar]\nappearance = \"light\"\naccent = \"green\"\n", false);
    let _ = app.follow_look(&look, look.paint());
    assert_eq!(app.lang, Lang::En);
    assert_eq!(app.theme.tokens.appearance, Appearance::Light);
    assert_eq!(app.theme.tokens.accent, Accent::Green);
    assert!(app.places.iter().any(|place| place.name == "Home"), "{:?}", app.places);
}

#[test]
fn themes_contrast_and_hover_is_an_eight_percent_layer() {
    let dark = ThemeState::default();
    assert!(dark.fg_1().r > 0.8 && dark.view_bg().r < 0.2);
    let light = ThemeState::new(Appearance::Light, Accent::Blue);
    assert!(light.fg_1().r < 0.2 && light.view_bg().r > 0.8);

    let hovered = dark.layered(iced::Color::TRANSPARENT, iced::widget::button::Status::Hovered);
    assert!((hovered.a - glide_theme::motion::ST_HOVER).abs() < 1e-6);
    let pressed = dark.layered(iced::Color::TRANSPARENT, iced::widget::button::Status::Pressed);
    assert!((pressed.a - glide_theme::motion::ST_PRESS).abs() < 1e-6);

    let half = dark.hover(iced::Color::TRANSPARENT, 0.5);
    assert!((half.a - glide_theme::motion::ST_HOVER / 2.0).abs() < 1e-6);
    assert_eq!(dark.hover(dark.view_bg(), 0.0), dark.view_bg());
}

#[test]
fn fading_a_theme_scales_every_colour_alpha() {
    let theme = ThemeState::default();
    let faded = theme.faded(0.25);
    assert!((faded.fg_1().a - theme.fg_1().a * 0.25).abs() < 1e-6);
    assert!((faded.popover_bg().a - theme.popover_bg().a * 0.25).abs() < 1e-6);
    assert_eq!(faded.faded(0.0).acc_bg().a, 0.0);
    assert_eq!(theme.faded(4.0), theme);
}

#[test]
fn grid_geometry_matches_keyboard_navigation() {
    let m = Metrics::default();
    let fits = |columns: f32| 2.0 * GRID_PADDING + columns * m.tile_w + (columns - 1.0) * TILE_GAP;
    assert_eq!(m.columns(0.0), 1);
    assert_eq!(m.columns(fits(1.0)), 1);
    assert_eq!(m.columns(fits(4.0)), 4);
    assert_eq!(m.columns(fits(4.0) - 1.0), 3);

    let width = fits(4.0);
    let (first_top, _) = m.span(ViewMode::Grid, 0, width);
    let (same_row, _) = m.span(ViewMode::Grid, 3, width);
    let (next_row, _) = m.span(ViewMode::Grid, 4, width);
    assert_eq!(first_top, same_row);
    assert!(next_row > same_row);

    let (top, bottom) = m.span(ViewMode::List, 10, width);
    assert!(bottom > top);
    assert_eq!(m.span(ViewMode::List, 11, width).0 - top, bottom - top - 2.0 * LIST_PADDING);
}

#[test]
fn menus_flip_away_from_window_edges() {
    use glide_sdk::menu::place;
    let window = Size::new(1000.0, 600.0);
    assert_eq!(place(Point::new(100.0, 100.0), 200.0, menu::WIDTH, window, true).0, Point::new(100.0, 100.0));
    let (at, size) = place(Point::new(900.0, 500.0), 200.0, menu::WIDTH, window, true);
    assert_eq!(at, Point::new(900.0 - menu::WIDTH, 296.0), "left of the pointer and upwards from it");
    assert_eq!(size.height, 200.0);
    let (at, size) = place(Point::new(10.0, 10.0), 900.0, menu::WIDTH, window, true);
    assert_eq!(at, Point::new(10.0, 8.0));
    assert!(size.height < 600.0, "a menu taller than the window scrolls");
}

#[test]
fn long_names_keep_their_extension_when_shortened() {
    assert_eq!(ellipsize("short.txt", 28), "short.txt");
    let shortened = ellipsize("a-very-long-holiday-photo-from-the-beach.jpeg", 20);
    assert_eq!(shortened.chars().count(), 20);
    assert_eq!(shortened.chars().rev().take(5).collect::<String>(), "gepj.", "{shortened}");
    assert!(shortened.contains('…'));
    let call = glide_sdk::theme::TextStyle::CALL;
    let fitted = glide_sdk::widget::elide("a-very-long-holiday-photo-from-the-beach.jpeg", 120.0, call);
    assert!(glide_sdk::widget::measure(&fitted, call) <= 120.0, "{fitted}");
    assert!(fitted.rsplit('.').next() == Some("jpeg") && fitted.contains('…'), "{fitted}");
    assert_eq!(glide_sdk::widget::elide("Звіт.odt", 120.0, call), "Звіт.odt");
    for max in 0..6 {
        assert!(ellipsize("abcdef.txt", max).chars().count() <= max.max(1), "max {max}");
    }
    for width in [-80.0, 0.0, 1.0, 20.0] {
        let tight = glide_sdk::widget::elide("quarterly report.odt", width, call);
        assert!(tight.contains('…'), "{width}: {tight}");
    }
    let no_extension = ellipsize("LICENSE-APACHE-VERSION-TWO-POINT-ZERO", 12);
    assert_eq!(no_extension.chars().count(), 12);
}

#[test]
fn drops_refuse_self_parent_and_trash_loops() {
    use glide_files::app::droppable;
    use std::path::PathBuf;
    let trash = PathBuf::from("/home/u/.local/share/Trash/files");
    let docs = PathBuf::from("/home/u/Documents");
    let photo = PathBuf::from("/home/u/Pictures/a.png");
    assert!(droppable(std::slice::from_ref(&photo), &docs, &trash));
    assert!(!droppable(std::slice::from_ref(&docs), &docs, &trash), "a folder can't be dropped onto itself");
    assert!(!droppable(std::slice::from_ref(&docs), &docs.join("inner"), &trash), "nor into its own subfolder");
    assert!(!droppable(std::slice::from_ref(&photo), &PathBuf::from("/home/u/Pictures"), &trash), "same folder");
    assert!(droppable(std::slice::from_ref(&photo), &trash, &trash), "the Trash place accepts files");
    assert!(!droppable(&[trash.join("old.txt")], &trash, &trash));
    assert!(!droppable(std::slice::from_ref(&photo), &trash.join("sub"), &trash), "never into Trash internals");
}

#[test]
fn open_with_dialog_is_available_for_any_regular_file() {
    use glide_files::app::Dialog;
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    assert!(app.menu.as_ref().is_some_and(|menu| menu.open_with));
    let _ = app.update(Message::OpenWithDialog);
    assert!(matches!(app.modal.as_ref().map(|modal| &modal.dialog), Some(Dialog::OpenWith { .. })));
}

#[test]
fn saving_over_an_existing_file_asks_first() {
    let dir = std::env::temp_dir().join(format!("glide-files-chooser-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch");
    std::fs::write(dir.join("taken.txt"), "old").expect("file");
    let mut app = listed_app();
    app.current = dir.clone();
    app.chooser = Some(glide_files::chooser::State::new(glide_files::chooser::Request {
        mode: glide_files::chooser::Mode::Save,
        current_name: Some("taken.txt".into()),
        ..glide_files::chooser::Request::default()
    }));
    let _ = app.update(Message::ChooserAccept);
    let asked = app.modal.as_ref().map(|modal| modal.dialog.clone());
    assert_eq!(asked, Some(glide_files::app::Dialog::Replace(dir.join("taken.txt"))), "a modal asks, not a toast");
    assert!(!glide_files::chooser::accepted(), "nothing is returned before the replace is confirmed");
    let _ = app.update(Message::ModalCancel);
    assert!(app.modal.is_none());
    assert_eq!(app.chooser.as_ref().and_then(|chooser| chooser.confirm.clone()), None, "cancelling keeps the file");
    assert_eq!(std::fs::read_to_string(dir.join("taken.txt")).expect("kept"), "old");
    let _ = std::fs::remove_dir_all(dir);
}

fn chooser_app(mode: glide_files::chooser::Mode) -> glide_files::app::App {
    let mut app = listed_app();
    app.chooser = Some(glide_files::chooser::State::new(glide_files::chooser::Request {
        mode,
        filters: vec![
            glide_files::chooser::Filter {
                name: "All".into(),
                patterns: vec![glide_files::chooser::Pattern::Glob("*".into())],
            },
            glide_files::chooser::Filter {
                name: "Text".into(),
                patterns: vec![glide_files::chooser::Pattern::Glob("*.txt".into())],
            },
        ],
        ..glide_files::chooser::Request::default()
    }));
    app
}

#[test]
fn the_file_dialog_refuses_every_file_manager_action() {
    let mut app = chooser_app(glide_files::chooser::Mode::Open);
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let before = app.entries.to_vec();
    for message in [
        Message::Trash,
        Message::Delete,
        Message::Rename,
        Message::Duplicate,
        Message::Properties,
        Message::OpenWithDialog,
        Message::EditTags,
        Message::Undo,
        Message::Cut,
        Message::KeyMenu,
        Message::ToggleOptions,
    ] {
        let _ = app.update(message.clone());
        assert!(app.modal.is_none() && app.menu.is_none() && app.renaming.is_none(), "{message:?} went through");
        assert!(app.jobs.is_empty(), "{message:?} started a job");
    }
    assert_eq!(*app.entries, before);
    assert!(app.clipboard.is_none());
}

#[test]
fn the_file_dialog_picks_filters_from_a_list_and_makes_folders_when_saving() {
    let mut app = chooser_app(glide_files::chooser::Mode::Save);
    let _ = app.update(Message::ChooserFilter(1));
    assert_eq!(app.chooser.as_ref().and_then(|chooser| chooser.filter), Some(1));
    let _ = app.update(Message::NewFolder);
    let asked = app.modal.as_ref().map(|modal| modal.dialog.clone());
    assert_eq!(asked, Some(glide_files::app::Dialog::NewFolder));
}

#[test]
fn escape_in_the_file_dialog_closes_the_search_before_the_dialog() {
    let mut app = chooser_app(glide_files::chooser::Mode::Open);
    let _ = app.update(Message::SearchChanged(String::from("notes")));
    assert!(app.search.is_some());
    let _ = app.update(Message::Escape);
    assert!(app.search.is_none(), "the first Escape only leaves the search");
    assert!(app.chooser.is_some());
}

#[test]
fn open_with_is_offered_for_folders() {
    use glide_files::app::Dialog;
    use glide_files::fs::FileCategory;
    let mut app = listed_app();
    app.entries[1].is_dir = true;
    app.entries[1].category = FileCategory::Folder;
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::KeyMenu);
    assert!(app.menu.as_ref().is_some_and(|menu| menu.open_with));
    let _ = app.update(Message::OpenWithDialog);
    match app.modal.as_ref().map(|modal| &modal.dialog) {
        Some(Dialog::OpenWith { targets, mime, .. }) => {
            assert_eq!(targets.len(), 1);
            assert_eq!(mime.as_deref(), Some(glide_files::fs::mime::DIRECTORY));
        }
        _ => panic!("expected OpenWith dialog for a folder"),
    }
}

#[test]
fn open_with_dialog_allows_picking_app_and_toggling_always() {
    use glide_files::app::Dialog;
    let mut app = listed_app();
    let _ = app.update(Message::Pressed(path(1)));
    let _ = app.update(Message::Released);
    let _ = app.update(Message::OpenWithDialog);
    let _ = app.update(Message::PickApp(String::from("custom.desktop")));
    let _ = app.update(Message::ToggleAlwaysOpen);
    let modal = app.modal.as_ref().expect("open with dialog open");
    match &modal.dialog {
        Dialog::OpenWith { chosen, always, .. } => {
            assert_eq!(chosen, "custom.desktop");
            assert!(*always);
        }
        _ => panic!("expected OpenWith dialog"),
    }
}

#[test]
fn tabs_open_beside_the_current_one_remember_their_place_and_close_onto_a_neighbour() {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!("glide-files-tabs-{nanos}"));
    for dir in ["a", "b", "c"] {
        std::fs::create_dir_all(root.join(dir)).expect("dirs");
    }
    let mut app = listed_app();
    app.current = root.join("a");
    assert!(!app.tabs_shown(), "one tab needs no strip");
    let top = app.content_top();

    let _ = app.update(Message::NewTab(Some(root.join("b"))));
    assert_eq!((app.tabs.len(), app.active_tab), (2, 1));
    assert_eq!(app.current, root.join("b"));
    assert!(app.entries.is_empty(), "the other folder's items are not shown under the new tab");
    assert!(app.tabs_shown());
    assert!(app.content_top() > top, "the strip pushes the listing down, and hit testing with it");
    assert_eq!(app.tabs[0].path, root.join("a"), "the tab left behind keeps its folder");

    let _ = app.update(Message::NewTab(Some(root.join("c"))));
    assert_eq!(app.active_tab, 2);
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.current, root.join("a"));
    assert_eq!(app.tab_title(2), "c");
    let _ = app.update(Message::NextTab(false));
    assert_eq!(app.current, root.join("c"), "stepping back from the first tab wraps to the last");

    let _ = app.update(Message::MoveTab(2, 0));
    assert_eq!(app.active_tab, 0, "the active tab follows its own move");
    assert_eq!(app.current, root.join("c"));

    let _ = app.update(Message::CloseTab(2));
    assert_eq!((app.tabs.len(), app.active_tab), (2, 0));
    assert_eq!(app.current, root.join("c"), "closing another tab leaves this one alone");
    let _ = app.update(Message::CloseCurrent);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.current, root.join("a"));
    assert!(!app.tabs_shown());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_tab_keeps_its_own_history() {
    let mut app = listed_app();
    let first = app.current.clone();
    let _ = app.update(Message::NewTab(Some(std::path::PathBuf::from("/"))));
    assert!(named(Named::Backspace, Modifiers::empty()).is_some());
    let _ = app.update(Message::Back);
    assert_eq!(app.current, std::path::PathBuf::from("/"), "a fresh tab has nowhere to go back to");
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.current, first);
}

#[test]
fn a_program_offers_run_and_an_unmarked_one_asks_before_it_starts() {
    use glide_files::app::Dialog;
    use std::os::unix::fs::PermissionsExt;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!("glide-files-run-{nanos}"));
    std::fs::create_dir_all(&root).expect("scratch");
    let mut program = b"\x7fELF\x02\x01\x01".to_vec();
    program.resize(16, 0);
    program.extend([3, 0]);
    program.resize(64, 0);
    for (name, body) in [("Game.AppImage", &program[..]), ("job.sh", b"echo hi\n"), ("notes.txt", b"hi")] {
        std::fs::write(root.join(name), body).expect("file");
    }
    let mut app = listed_app();
    app.current.clone_from(&root);
    *app.entries = glide_files::fs::read_directory(&root, false, app.sort).expect("listing");
    let labels = |app: &glide_files::App| -> Vec<String> {
        let menu = app.menu.as_ref().expect("menu");
        menu::entries(app, menu)
            .iter()
            .filter_map(|entry| match entry {
                glide_sdk::menu::Item::Action { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect()
    };
    let (run, in_terminal) = (Key::Run.text(app.lang), Key::RunInTerminal.text(app.lang));

    *app.selection = [root.join("notes.txt")].into_iter().collect();
    let _ = app.update(Message::KeyMenu);
    assert!(!labels(&app).iter().any(|label| label == run), "a text file is not a program");

    *app.selection = [root.join("job.sh")].into_iter().collect();
    let _ = app.update(Message::KeyMenu);
    assert!(!labels(&app).iter().any(|label| label == run), "the file is probed off the UI thread");
    let probed = glide_files::fs::run::probe(&root.join("job.sh"));
    let _ = app.update(Message::MenuDetails(vec![root.join("job.sh")], Vec::new(), probed));
    let shown = labels(&app);
    assert!(shown.iter().any(|label| label == run) && shown.iter().any(|label| label == in_terminal));

    *app.selection = [root.join("Game.AppImage")].into_iter().collect();
    let _ = app.update(Message::Run(false));
    assert!(
        matches!(app.modal.as_ref().map(|modal| &modal.dialog), Some(Dialog::AllowRun { terminal: false, .. })),
        "a binary without the executable bit asks first"
    );
    let _ = app.update(Message::ModalCancel);
    let mode = std::fs::metadata(root.join("Game.AppImage")).expect("meta").permissions().mode();
    assert_eq!(mode & 0o111, 0, "cancelling changes nothing");

    let _ = app.update(Message::OpenSelection);
    assert!(app.modal.is_some(), "double-clicking it asks the same question");
    let _ = app.update(Message::ModalCancel);

    let apps = root.join("share/applications");
    std::fs::create_dir_all(&apps).expect("applications");
    let roots = glide_files::fs::actions::Roots { data: vec![root.join("share")], taps: Vec::new() };
    let found = glide_files::fs::actions::Extensions::load(&roots, app.lang);
    let mime = found.target(&root.join("Game.AppImage"), false).mime;
    let archiver = format!("[Desktop Entry]\nType=Application\nName=Archiver\nExec=true %f\nMimeType={mime};\n");
    std::fs::write(apps.join("archiver.desktop"), archiver).expect("entry");
    app.extensions = std::sync::Arc::new(glide_files::fs::actions::Extensions::load(&roots, app.lang));
    let target = app.extensions.target(&root.join("Game.AppImage"), false);
    assert!(!app.extensions.apps_for(std::slice::from_ref(&target)).is_empty(), "nothing claims {}", target.mime);
    let _ = app.update(Message::OpenSelection);
    assert!(
        matches!(app.modal.as_ref().map(|modal| &modal.dialog), Some(Dialog::AllowRun { .. })),
        "a program is run, never handed to the application that claims binary files"
    );
    let _ = app.update(Message::ModalCancel);

    let _ = app.update(Message::PropertiesOf(root.join("job.sh")));
    let _ = app.update(Message::Executable);
    let mode = std::fs::metadata(root.join("job.sh")).expect("meta").permissions().mode();
    assert_eq!(mode & 0o111, 0o111, "Properties can mark a file as a program");
    let _ = app.update(Message::Executable);
    let mode = std::fs::metadata(root.join("job.sh")).expect("meta").permissions().mode();
    assert_eq!(mode & 0o111, 0, "and take the mark back");
    let _ = std::fs::remove_dir_all(root);
}

fn select(app: &mut glide_files::App, picked: &[usize]) {
    *app.selection = picked.iter().map(|&index| path(index)).collect();
}

#[test]
fn f2_on_several_items_plans_a_batch_rename_and_refuses_what_cannot_work() {
    use glide_files::app::Dialog;
    let mut app = listed_app();
    select(&mut app, &[1, 2, 3]);
    let _ = app.update(Message::Rename);
    let modal = app.modal.clone().expect("batch rename dialog");
    assert!(matches!(&modal.dialog, Dialog::BatchRename { items, replace: false, .. } if items.len() == 3));
    assert!(app.renaming.is_none(), "no inline field for several items");

    let _ = app.update(Message::ModalInput(String::from("Звіт")));
    let _ = app.update(Message::ModalSubmit);
    assert!(app.modal.is_some(), "three items cannot share one name");

    let _ = app.update(Message::ModalInput(String::from("Звіт [01]")));
    let (plan, _) = app.modal.as_ref().and_then(glide_files::app::Modal::rename_plan).expect("plan");
    let names: Vec<_> =
        plan.iter().map(|(_, to)| to.file_name().expect("name").to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["Звіт 01.txt", "Звіт 02.txt", "Звіт 03.txt"]);

    let _ = app.update(Message::RenameMode(true));
    assert_eq!(app.modal.as_ref().map(|modal| modal.input.as_str()), Some(""), "the find field starts empty");
    let _ = app.update(Message::ModalInput(String::from(".txt")));
    let _ = app.update(Message::RenameWith(String::from(".md")));
    let (plan, _) = app.modal.as_ref().and_then(glide_files::app::Modal::rename_plan).expect("plan");
    assert_eq!(plan[0].1, std::path::PathBuf::from("/nowhere/1.md"));
}

#[test]
fn a_batch_rename_renames_on_disk_and_ctrl_z_puts_every_name_back() {
    use glide_files::app::Undo;
    use glide_files::fs::rename::{Rule, apply, plan};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!("glide-files-batch-{nanos}"));
    std::fs::create_dir_all(&root).expect("scratch");
    for name in ["a.txt", "b.txt"] {
        std::fs::write(root.join(name), name).expect("file");
    }
    let items = vec![(root.join("a.txt"), false), (root.join("b.txt"), false)];
    let (done, failure) = apply(&plan(&items, &Rule::Template(String::from("n[1]"))));
    assert!(failure.is_none());
    assert!(root.join("n1.txt").exists() && root.join("n2.txt").exists());
    let undo = Undo::RenameMany(done);
    assert!(matches!(&undo, Undo::RenameMany(pairs) if pairs.len() == 2));
    let Undo::RenameMany(pairs) = undo else { return };
    let back: Vec<_> = pairs.into_iter().map(|(original, now)| (now, original)).collect();
    let (_, failure) = apply(&back);
    assert!(failure.is_none());
    assert_eq!(std::fs::read_to_string(root.join("b.txt")).expect("restored"), "b.txt");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_selection_inverts_and_follows_a_pattern() {
    let mut app = listed_app();
    select(&mut app, &[0, 1]);
    let _ = app.update(Message::InvertSelection);
    assert_eq!(app.selected(), [path(2), path(3), path(4), path(5)]);
    assert_eq!(app.cursor(), Some(path(5).as_path()));

    let _ = app.update(Message::SelectPattern);
    let _ = app.update(Message::ModalInput(String::from("nothing-like-this")));
    let _ = app.update(Message::ModalSubmit);
    assert!(app.modal.as_ref().is_some_and(|modal| modal.error.is_some()), "a miss keeps the dialog and says so");
    assert_eq!(app.selected().len(), 4, "and keeps the selection");

    let _ = app.update(Message::ModalInput(String::from("[35].TXT")));
    let _ = app.update(Message::ModalSubmit);
    assert_eq!(app.selected(), [path(3), path(5)], "a bracket lists the characters that fit");
    let _ = app.update(Message::SelectPattern);
    let _ = app.update(Message::ModalInput(String::from("?.TXT")));
    let _ = app.update(Message::ModalSubmit);
    assert!(app.modal.is_none());
    assert_eq!(app.selected().len(), 6, "patterns ignore case");
    assert!(glide_files::app::matches_pattern("3", "13.txt") && !glide_files::app::matches_pattern("", "a"));
}

#[test]
fn archives_offer_extraction_and_anything_can_be_compressed() {
    use glide_files::app::Dialog;
    use glide_files::fs::archive::Format;
    if !glide_files::fs::archive::available() {
        return;
    }
    let mut app = listed_app();
    app.entries[2].name = String::from("Знімки.tar.gz");
    app.entries[2].path = std::path::PathBuf::from("/nowhere/Знімки.tar.gz");
    let labels = |app: &glide_files::App| -> Vec<String> {
        let menu = app.menu.as_ref().expect("menu");
        menu::entries(app, menu)
            .iter()
            .filter_map(|entry| match entry {
                glide_sdk::menu::Item::Action { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect()
    };
    *app.selection = [path(1)].into_iter().collect();
    let _ = app.update(Message::KeyMenu);
    let shown = labels(&app);
    assert!(shown.iter().any(|label| label == Key::Compress.text(app.lang)));
    assert!(!shown.iter().any(|label| label == Key::ExtractHere.text(app.lang)), "a text file is no archive");

    *app.selection = [app.entries[2].path.clone()].into_iter().collect();
    let _ = app.update(Message::KeyMenu);
    assert!(labels(&app).iter().any(|label| label == Key::ExtractHere.text(app.lang)));

    let _ = app.update(Message::Compress);
    let modal = app.modal.clone().expect("compress dialog");
    assert_eq!(modal.input, "Знімки", "the archive is named after the one item, without its extension");
    assert!(matches!(modal.dialog, Dialog::Compress { format: Format::Zip, .. }));
    let _ = app.update(Message::CompressFormat(Format::TarXz));
    assert!(matches!(app.modal.as_ref().map(|m| &m.dialog), Some(Dialog::Compress { format: Format::TarXz, .. })));
    let _ = app.update(Message::ModalInput(String::from("a/b")));
    let _ = app.update(Message::ModalSubmit);
    assert!(app.modal.as_ref().is_some_and(|modal| modal.error.is_some()), "a name with a slash is refused");
    assert!(app.jobs.is_empty());
}
