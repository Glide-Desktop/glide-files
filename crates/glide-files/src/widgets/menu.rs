use std::path::Path;

use glide_sdk::menu::{self as sdk, Event, Walk};
use iced::widget::responsive;
use iced::{Element, Point, Size};

use super::header::{GAP, WINDOW_CONTROL};
use super::{CONTROL, HEADER_HEIGHT};
use crate::app::{App, Menu, MenuKind, Message, Step, ViewMode};
use crate::fs::{FileEntry, Offer, SortBy, Volume};
use crate::i18n::{Key, Lang};
use crate::icons::Icon;
use crate::theme::SP2;

pub type Entry = sdk::Item<Message>;

pub const WIDTH: f32 = 248.0;
const SUB_WIDTH: f32 = 236.0;
const OPTIONS_RIGHT_INSET: f32 = 2.0 * SP2 + WINDOW_CONTROL + 2.0 + GAP;
const OPTIONS_TOP: f32 = HEADER_HEIGHT.midpoint(CONTROL) + SP2;

#[must_use]
pub fn next_highlight(entries: &[Entry], current: Option<usize>, step: Step) -> Option<usize> {
    let walk = match step {
        Step::First => Walk::First,
        Step::Last => Walk::Last,
        Step::Down => Walk::Next,
        Step::Up => Walk::Previous,
        Step::Left | Step::Right => {
            return current.filter(|at| entries.get(*at).is_some_and(|e| e.message().is_some()));
        }
    };
    sdk::walk(entries, current, walk)
}

#[must_use]
pub fn span(entries: &[Entry], index: usize) -> (f32, f32) {
    sdk::span(entries, index)
}

#[must_use]
pub(crate) fn options_at(window: Size) -> Point {
    options_for(window, WIDTH)
}

fn options_for(window: Size, width: f32) -> Point {
    Point::new((window.width - OPTIONS_RIGHT_INSET - width).max(SP2), OPTIONS_TOP)
}

pub(crate) fn bookmarkable(app: &App, path: &Path) -> bool {
    !app.is_bookmarked(path)
        && !app.places.iter().any(|place| place.path == path)
        && !app.is_device(path)
        && !app.trash.contains(path)
}

fn offered(offers: &[Offer]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut group = None;
    for (index, offer) in offers.iter().enumerate() {
        if index == 0 || offer.group != group {
            entries.push(Entry::Separator);
            entries.extend(offer.group.clone().map(Entry::heading));
            group.clone_from(&offer.group);
        }
        let glyph = match offer.run {
            crate::fs::Run::Exec { codes: crate::fs::Codes::Action, .. } | crate::fs::Run::Tap { .. } => Icon::Play,
            _ => Icon::Apps,
        };
        entries.push(
            Entry::action(offer.label.clone(), Message::RunAction(Box::new(offer.clone()))).glyph(glyph.handle()),
        );
    }
    entries
}

fn labelled(lang: Lang) -> impl Fn(Key, Message, Icon) -> Entry {
    move |key, message, icon| Entry::action(key.text(lang), message).glyph(icon.handle())
}

fn properties(app: &App) -> Entry {
    labelled(app.lang)(Key::Properties, Message::Properties, Icon::Info).shortcut("Alt+Enter")
}

fn only_folder(app: &App) -> Option<&FileEntry> {
    let mut selected = app.selected_entries();
    selected.next().filter(|entry| entry.is_dir && selected.next().is_none())
}

#[must_use]
pub fn entries(app: &App, menu: &Menu) -> Vec<Entry> {
    match &menu.kind {
        MenuKind::Selection if app.in_trash() => trashed_entries(app),
        MenuKind::Selection => selection_entries(app, menu),
        MenuKind::More => more_entries(app, menu),
        MenuKind::Background if app.in_trash() => trash_background_entries(app),
        MenuKind::Background => background_entries(app),
        MenuKind::Location(path) => location_entries(app, path),
        MenuKind::Volume(object) => app.volume(object).map(|volume| volume_entries(app, volume)).unwrap_or_default(),
        MenuKind::Options => options_entries(app),
        MenuKind::Templates => template_entries(app),
        MenuKind::Tags => tag_entries(app),
        MenuKind::OpenWith => open_with_entries(app, menu),
        MenuKind::Columns => column_entries(app),
    }
}

fn trashed_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    vec![
        item(Key::Restore, Message::Restore, Icon::Restore)
            .enabled(app.selected_entries().any(|entry| app.trash.is_top_level(&entry.path))),
        item(Key::DeletePermanently, Message::Delete, Icon::Trash).shortcut("Shift+Delete").danger(),
        Entry::Separator,
        properties(app).enabled(app.selected_entries().count() == 1),
    ]
}

fn selection_entries(app: &App, menu: &Menu) -> Vec<Entry> {
    let item = labelled(app.lang);
    let selected: Vec<&FileEntry> = app.selected_entries().collect();
    let folder = only_folder(app);
    let mut entries = vec![item(Key::Open, Message::OpenSelection, Icon::Open).shortcut("Enter")];
    if let Some(runnable) = &menu.runnable {
        entries.push(item(Key::Run, Message::Run(false), Icon::Play));
        if runnable.runs_in_terminal() {
            entries.push(item(Key::RunInTerminal, Message::Run(true), Icon::Terminal));
        }
    }
    if menu.open_with {
        entries.push(item(Key::OpenWith, Message::SubMenu(MenuKind::OpenWith), Icon::Apps).cascades());
    }
    if let Some(folder) = folder {
        entries.push(item(Key::OpenInNewTab, Message::NewTab(Some(folder.path.clone())), Icon::Tab));
        entries.push(item(Key::OpenInNewWindow, Message::NewWindow(Some(folder.path.clone())), Icon::Window));
    }
    if let (true, [found]) = (app.is_searching(), selected.as_slice()) {
        entries.push(item(Key::ShowInFolder, Message::Reveal(found.path.clone()), Icon::Folder));
    }
    entries.extend([
        Entry::Separator,
        item(Key::Cut, Message::Cut, Icon::Cut).shortcut("Ctrl+X"),
        item(Key::Copy, Message::Copy, Icon::Copy).shortcut("Ctrl+C"),
        item(Key::Duplicate, Message::Duplicate, Icon::Duplicate).shortcut("Ctrl+D"),
        item(Key::Rename, Message::Rename, Icon::Pencil).shortcut("F2"),
        Entry::Separator,
    ]);
    if crate::fs::archive::available() {
        let archives = selected.iter().all(|entry| !entry.is_dir && crate::fs::archive::is_archive(&entry.path));
        if archives {
            entries.push(item(Key::ExtractHere, Message::Extract, Icon::Extract));
        }
        entries.push(item(Key::Compress, Message::Compress, Icon::Compress));
    }
    entries.extend([
        item(Key::MoreActions, Message::SubMenu(MenuKind::More), Icon::More).cascades(),
        Entry::Separator,
        tag_swatches(app),
        Entry::Separator,
        item(Key::MoveToTrash, Message::Trash, Icon::Trash).shortcut("Delete").danger(),
    ]);
    if selected.len() == 1 {
        entries.push(properties(app));
    }
    entries
}

fn more_entries(app: &App, menu: &Menu) -> Vec<Entry> {
    let item = labelled(app.lang);
    let mut entries = vec![
        item(Key::CreateLink, Message::CreateLink, Icon::Link),
        item(Key::CopyPath, Message::CopyPath, Icon::Path).shortcut("Ctrl+Shift+C"),
        item(Key::EditTags, Message::EditTags, Icon::Tag),
    ];
    if let Some(folder) = only_folder(app) {
        entries.push(item(Key::OpenInTerminal, Message::Terminal, Icon::Terminal));
        if bookmarkable(app, &folder.path) {
            entries.push(item(Key::AddBookmark, Message::AddBookmark(folder.path.clone()), Icon::Star));
        }
    }
    entries.extend(offered(&menu.offers));
    entries
}

fn trash_background_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    vec![
        item(Key::EmptyTrash, Message::EmptyTrash, Icon::Trash).danger().enabled(app.trash_count > 0),
        Entry::Separator,
        item(Key::SelectAll, Message::SelectAll, Icon::SelectAll).shortcut("Ctrl+A"),
        item(Key::InvertSelection, Message::InvertSelection, Icon::Invert).shortcut("Ctrl+Shift+I"),
    ]
}

fn background_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    vec![
        item(Key::NewFolder, Message::NewFolder, Icon::FolderPlus).shortcut("Ctrl+Shift+N"),
        item(Key::NewDocument, Message::SubMenu(MenuKind::Templates), Icon::FilePlus).cascades(),
        Entry::Separator,
        item(Key::Paste, Message::Paste, Icon::Paste).shortcut("Ctrl+V"),
        item(Key::SelectAll, Message::SelectAll, Icon::SelectAll).shortcut("Ctrl+A"),
        item(Key::InvertSelection, Message::InvertSelection, Icon::Invert).shortcut("Ctrl+Shift+I"),
        item(Key::SelectMatching, Message::SelectPattern, Icon::Filter)
            .shortcut("Ctrl+S")
            .enabled(!app.entries.is_empty()),
        Entry::Separator,
        item(Key::OpenInTerminal, Message::Terminal, Icon::Terminal),
        item(Key::AddBookmark, Message::BookmarkHere, Icon::Star)
            .shortcut("Ctrl+B")
            .enabled(bookmarkable(app, &app.current)),
        Entry::Separator,
        item(Key::FolderProperties, Message::Properties, Icon::Info),
    ]
}

fn location_entries(app: &App, path: &Path) -> Vec<Entry> {
    let item = labelled(app.lang);
    let mut entries = vec![
        item(Key::Open, Message::Navigate(path.to_path_buf()), Icon::Open),
        item(Key::OpenInNewTab, Message::NewTab(Some(path.to_path_buf())), Icon::Tab),
        item(Key::OpenInNewWindow, Message::NewWindow(Some(path.to_path_buf())), Icon::Window),
        item(Key::OpenInTerminal, Message::TerminalAt(path.to_path_buf()), Icon::Terminal)
            .enabled(!app.trash.contains(path)),
        item(Key::CopyPath, Message::CopyText(path.display().to_string()), Icon::Path),
        Entry::Separator,
    ];
    if app.is_bookmarked(path) {
        entries.push(item(Key::RemoveBookmark, Message::RemoveBookmark(path.to_path_buf()), Icon::Star));
        entries.push(Entry::Separator);
    } else if bookmarkable(app, path) {
        entries.push(item(Key::AddBookmark, Message::AddBookmark(path.to_path_buf()), Icon::Star));
        entries.push(Entry::Separator);
    }
    if path == app.trash.files() {
        entries.push(item(Key::EmptyTrash, Message::EmptyTrash, Icon::Trash).danger().enabled(app.trash_count > 0));
        entries.push(Entry::Separator);
    }
    entries.push(item(Key::Properties, Message::PropertiesOf(path.to_path_buf()), Icon::Info));
    entries
}

fn options_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    let (level, levels) = app.zoom_level();
    let zoom = Entry::stepper(
        Key::Zoom.text(app.lang),
        format!("{} %", app.metrics().percent(app.view)),
        (level > 0).then_some(Message::Zoom(-1)),
        (level + 1 < levels).then_some(Message::Zoom(1)),
    )
    .glyph(Icon::Zoom.handle());
    let mut entries = vec![
        item(Key::NewTab, Message::NewTab(None), Icon::Tab).shortcut("Ctrl+T"),
        item(Key::NewWindow, Message::NewWindow(None), Icon::Window).shortcut("Ctrl+N"),
        Entry::Separator,
        Entry::heading(Key::ViewAs.text(app.lang)),
        zoom,
        item(Key::ShowHidden, Message::ToggleHidden, Icon::Eye).shortcut("Ctrl+H").checked(app.show_hidden),
        item(Key::InspectorPanel, Message::ToggleInspector, Icon::Panel)
            .shortcut("Ctrl+I")
            .checked(app.inspector_shown())
            .enabled(app.inspector_fits()),
        item(Key::Columns, Message::SubMenu(MenuKind::Columns), Icon::Columns)
            .cascades()
            .enabled(app.view == ViewMode::List),
        Entry::Separator,
        Entry::heading(Key::SortBy.text(app.lang)),
    ];
    entries.extend(
        SortBy::ALL
            .into_iter()
            .map(|by| item(sort_key(by), Message::SortKey(by), sort_icon(by)).checked(app.sort.by == by)),
    );
    entries.extend([
        item(Key::Reversed, Message::ToggleReverse, Icon::Sort).checked(!app.sort.ascending),
        Entry::Separator,
        item(Key::QueueOperations, Message::ToggleQueue, Icon::Queue).checked(app.queue),
        item(Key::EnterPath, Message::EditPath, Icon::Path).shortcut("Ctrl+L"),
        Entry::Separator,
        item(Key::Shortcuts, Message::ShowShortcuts, Icon::Keyboard).shortcut("F1"),
    ]);
    entries
}

fn template_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    let mut entries = vec![item(Key::NewFile, Message::NewFile, Icon::FilePlus)];
    let root = crate::fs::templates_dir().unwrap_or_default();
    entries.extend(app.templates.iter().map(|template| {
        let shown = template.strip_prefix(&root).unwrap_or(template);
        let glyph = crate::fs::FileCategory::classify(template, false, 0).icon();
        Entry::action(shown.display().to_string(), Message::NewFromTemplate(template.clone())).glyph(glyph.handle())
    }));
    entries.extend([Entry::Separator, item(Key::OpenTemplates, Message::OpenTemplates, Icon::Folder)]);
    entries
}

fn tag_entries(app: &App) -> Vec<Entry> {
    let item = labelled(app.lang);
    let picked: Vec<_> = app.selected_entries().collect();
    let mut entries: Vec<Entry> = crate::fs::tags::Color::ALL
        .into_iter()
        .map(|color| {
            Entry::action(color_key(color).text(app.lang), Message::ToggleTag(color))
                .swatch(super::content::tag_color(color))
                .checked(all_tagged(&picked, color))
        })
        .collect();
    entries.extend([Entry::Separator, item(Key::EditTags, Message::EditTags, Icon::Tag)]);
    entries
}

fn open_with_entries(app: &App, menu: &Menu) -> Vec<Entry> {
    let item = labelled(app.lang);
    let mut entries: Vec<Entry> = offered(&menu.offers).into_iter().skip(1).collect();
    if !entries.is_empty() {
        entries.push(Entry::Separator);
    }
    entries.push(item(Key::OtherApp, Message::OpenWithDialog, Icon::Search));
    entries
}

fn column_entries(app: &App) -> Vec<Entry> {
    crate::config::ListColumn::ALL
        .into_iter()
        .map(|column| {
            Entry::action(super::content::column_label(column, app.lang), Message::ToggleColumn(column))
                .glyph(Icon::Columns.handle())
                .checked(app.columns.contains(&column))
        })
        .collect()
}

const fn sort_icon(by: SortBy) -> Icon {
    match by {
        SortBy::Name => Icon::FileText,
        SortBy::Size => Icon::Drive,
        SortBy::Modified => Icon::Clock,
        SortBy::Type => Icon::Tag,
    }
}

fn all_tagged(picked: &[&FileEntry], color: crate::fs::tags::Color) -> bool {
    !picked.is_empty() && picked.iter().all(|entry| crate::fs::tags::colors(&entry.tags).contains(&color))
}

fn tag_swatches(app: &App) -> Entry {
    let picked: Vec<_> = app.selected_entries().collect();
    Entry::swatches(
        crate::fs::tags::Color::ALL
            .into_iter()
            .map(|color| sdk::Swatch {
                label: color_key(color).text(app.lang).to_string(),
                color: super::content::tag_color(color),
                on: all_tagged(&picked, color),
                message: Message::ToggleTag(color),
            })
            .collect(),
    )
}

const fn sort_key(by: SortBy) -> Key {
    match by {
        SortBy::Name => Key::SortByName,
        SortBy::Size => Key::SortBySize,
        SortBy::Modified => Key::SortByModified,
        SortBy::Type => Key::SortByType,
    }
}

const fn color_key(color: crate::fs::tags::Color) -> Key {
    use crate::fs::tags::Color;
    match color {
        Color::Red => Key::TagRed,
        Color::Orange => Key::TagOrange,
        Color::Yellow => Key::TagYellow,
        Color::Green => Key::TagGreen,
        Color::Blue => Key::TagBlue,
        Color::Purple => Key::TagPurple,
        Color::Gray => Key::TagGray,
    }
}

fn volume_entries(app: &App, volume: &Volume) -> Vec<Entry> {
    let item = |key: Key, message: Message, icon: Icon| Entry::action(key.text(app.lang), message).glyph(icon.handle());
    let idle = !app.busy.contains(&volume.object);
    let object = volume.object.clone();
    let lang = app.lang;
    let usage = volume.mount.as_ref().and_then(|path| app.usage.get(path));
    let heading = match usage {
        Some(&(free, total)) => format!(
            "{} · {}",
            volume.name(lang),
            crate::i18n::free_of(&crate::fs::format_bytes(free, lang), &crate::fs::format_bytes(total, lang), lang)
        ),
        None => volume.name(lang),
    };
    let mut entries = vec![Entry::heading(heading)];
    match &volume.mount {
        Some(path) => entries.extend([
            item(Key::Open, Message::Navigate(path.clone()), Icon::Open),
            item(Key::OpenInNewTab, Message::NewTab(Some(path.clone())), Icon::Tab),
            item(Key::OpenInNewWindow, Message::NewWindow(Some(path.clone())), Icon::Window),
        ]),
        None => entries.extend([
            item(Key::Open, Message::Mount(object.clone(), false), Icon::Open).enabled(idle),
            item(Key::MountReadOnly, Message::Mount(object.clone(), true), Icon::Lock).enabled(idle),
        ]),
    }
    entries.push(Entry::Separator);
    if volume.can_remove() {
        entries.push(item(Key::Eject, Message::Eject(object.clone()), Icon::Eject).enabled(idle));
    }
    if volume.mount.is_some() {
        entries.push(item(Key::Unmount, Message::Unmount(object.clone()), Icon::ArrowDown).enabled(idle));
    }
    entries.push(Entry::Separator);
    entries.push(item(Key::Repair, Message::Repair(object), Icon::Wrench).enabled(idle));
    if let Some(path) = &volume.mount {
        entries.push(Entry::Separator);
        entries.push(item(Key::Properties, Message::PropertiesOf(path.clone()), Icon::Info));
    }
    entries
}

#[must_use]
pub fn overlay<'a>(app: &'a App, menu: &'a Menu, progress: f32, live: bool) -> Element<'a, Message> {
    responsive(move |window| {
        let entries = entries(app, menu);
        let width = sdk::width(&entries, WIDTH);
        let height = sdk::height(&entries);
        let (at, size) = match menu.kind {
            MenuKind::Options => sdk::place(options_for(window, width), height, width, window, false),
            _ => sdk::place(menu.at, height, width, window, true),
        };
        let paint = super::paint(&app.theme.faded(progress));
        let root_rows = rows(&paint, &entries, menu.highlight, live, Message::MenuHover);
        let root = sdk::layer(&paint, root_rows, at, size, progress, live.then_some(Message::CloseMenu));
        let Some((row, child)) = &menu.child else {
            return root;
        };
        let items = self::entries(app, child);
        let row_top = sdk::span(&entries, *row).0;
        let (sub_at, sub_size) =
            sdk::cascade((at, size), row_top, sdk::height(&items), sdk::width(&items, SUB_WIDTH), window);
        let sub_rows = rows(&paint, &items, child.highlight, live, Message::SubMenuHover);
        iced::widget::stack![root, sdk::sublayer(&paint, sub_rows, sub_at, sub_size, progress)].into()
    })
    .into()
}

fn rows<'a>(
    paint: &glide_sdk::Paint, entries: &[Entry], highlight: Option<usize>, live: bool,
    hover: fn(usize, bool) -> Message,
) -> Vec<Element<'a, Message>> {
    sdk::rows(paint, entries, highlight)
        .into_iter()
        .zip(entries)
        .enumerate()
        .map(|(index, (row, entry))| {
            let message = entry.message().cloned().filter(|_| live);
            let walkable = live && entry.actionable();
            let steps = match entry {
                sdk::Item::Stepper { less, more, .. } => [less.clone(), more.clone()],
                _ => [None, None],
            };
            let swatches: Vec<Message> = match entry {
                sdk::Item::Swatches(swatches) => swatches.iter().map(|swatch| swatch.message.clone()).collect(),
                _ => Vec::new(),
            };
            let stay = move |picked: Option<Message>| {
                picked.filter(|_| live).map_or(hover(index, false), |picked| Message::MenuStay(Box::new(picked)))
            };
            row.map(move |event| match (event, &message) {
                (Event::Picked(_), Some(message)) => Message::Menu(Box::new(message.clone())),
                (Event::Stepped(_, more), _) => stay(steps[usize::from(more)].clone()),
                (Event::Swatched(_, at), _) => stay(swatches.get(at).cloned()),
                (Event::Dismiss, _) => Message::CloseMenu,
                _ => hover(index, walkable),
            })
        })
        .collect()
}
