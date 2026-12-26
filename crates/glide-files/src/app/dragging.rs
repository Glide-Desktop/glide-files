use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use iced::widget::{Id, operation};
use iced::{Point, Task};

use super::events::probe_focus;
use super::{App, FILES_ID, Hover, Message, ViewMode};
use crate::dnd;
use crate::fs::{ClipboardAction, FileClipboard, file_uri};
use crate::i18n::Key;
use crate::widgets::{self, content};

pub(super) const DRAG_THRESHOLD: f32 = 6.0;
const SPRING_DELAY: Duration = Duration::from_millis(900);
const EDGE_SCROLL: f32 = 36.0;
const SCROLL_STEP: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum DragArm {
    Pressed,
    At(Point),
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
    pub(super) folders: bool,
    dwell: Option<(PathBuf, Instant)>,
    elsewhere: Option<(PathBuf, bool)>,
}

impl App {
    pub(super) fn released(&mut self) -> Task<Message> {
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
        Task::batch([released, probe_focus()])
    }

    #[must_use]
    pub fn drop_target(&self) -> Option<&Path> {
        self.drop_target.as_deref()
    }

    #[must_use]
    pub(crate) fn is_drop_target(&self, path: &Path) -> bool {
        self.drop_target.as_deref() == Some(path)
    }

    pub(super) fn content_point(&self, x: f32, y: f32) -> (f32, f32) {
        let mut top = self.content_top();
        if self.view == ViewMode::List {
            top += content::LIST_HEADER;
        }
        let left = widgets::SIDEBAR_WIDTH + 1.0;
        (x - left, y - top + self.scroll_y)
    }

    fn folder_at(&self, x: f64, y: f64) -> Option<PathBuf> {
        let (x, y) = self.content_point(x as f32, y as f32);
        if x < 0.0 || y < self.scroll_y || self.in_trash() {
            return None;
        }
        let index = self.metrics().entry_at(self.view, self.pane.width, self.entries.len(), x, y)?;
        self.entries.get(index).filter(|entry| entry.is_dir).map(|entry| entry.path.clone())
    }

    fn drop_folder(&self, at: (f64, f64)) -> Option<PathBuf> {
        let inside = self.in_content(Point::new(at.0 as f32, at.1 as f32));
        inside.then(|| self.folder_at(at.0, at.1).unwrap_or_else(|| self.current.clone()))
    }

    pub(super) fn drag_motion(&mut self, at: Point) {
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

    pub(super) fn drag_tick(&mut self) -> Task<Message> {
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

    pub(super) fn on_dnd(&mut self, event: dnd::Event) -> Task<Message> {
        match event {
            dnd::Event::Ready(link) => self.dnd = Some(link),
            dnd::Event::Hover(at) => {
                self.drop_target = at.and_then(|(x, y)| self.folder_at(x, y));
                self.drop_refused = at.is_some_and(|at| self.drop_folder(at).is_none());
            }
            dnd::Event::Drop { paths, at, moved } => {
                self.drop_target = None;
                let Some(target) = self.drop_folder(at) else {
                    return Task::none();
                };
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
                let Some(target) = self.drop_folder(at) else {
                    return Task::none();
                };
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
