use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;

use glide_sdk::anim::{Fade, Speed};

use super::{App, Dialog, JOB_CARDS, Menu, Modal, Notice};
use crate::config::ListColumn;
use crate::widgets;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Hover {
    Entry(PathBuf),
    Place(PathBuf),
    Crumb(PathBuf),
    Column(ListColumn),
    Bookmarks,
    Toast,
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
    pub(super) fn new() -> Self {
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

    pub(super) fn clear_hover(&mut self, now: Instant) {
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

impl App {
    pub(super) fn hovered(&mut self, key: Hover, on: bool) {
        if on {
            self.hover_target = Some(key.clone());
        } else if self.hover_target.as_ref() == Some(&key) {
            self.hover_target = None;
        }
        self.motion.set_hover(key, on, Instant::now());
    }

    pub(super) fn sync_motion(&mut self, now: Instant) {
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
    pub fn lift(&self, key: &Hover) -> f32 {
        self.motion.lift(key, Instant::now())
    }
}
