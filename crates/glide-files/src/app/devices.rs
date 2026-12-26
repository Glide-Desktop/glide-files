use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use iced::Task;

use super::{App, Dialog, Message, NoticeAction, blocking};
use crate::fs::{
    DiskError, Disks, MountMode, Mounted, Place, Trash, Volume, home_dir, mounted_drives, query_disk_space,
};
use crate::i18n::{self, Key};
use crate::icons::Icon;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Device<'a> {
    Place(&'a Place),
    Volume(&'a Volume),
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

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DiskWatch {
    scan: Scan,
    pub(super) live: bool,
    pub(super) phones: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Scan {
    #[default]
    Idle,
    Running,
    Stale,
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

impl App {
    pub(super) fn volumes_changed(&mut self) -> Task<Message> {
        self.disk_watch.live = true;
        self.drives = mounted_drives(self.lang);
        self.scan()
    }

    pub(super) fn volumes_found(&mut self, volumes: Vec<Volume>) -> Task<Message> {
        let stale = std::mem::take(&mut self.disk_watch.scan) == Scan::Stale;
        if volumes != self.volumes {
            self.volumes = volumes;
            self.drives = mounted_drives(self.lang);
        }
        if stale {
            return self.scan();
        }
        Task::none()
    }

    pub(super) fn ask_repair(&mut self, object: String) -> Task<Message> {
        self.notice = None;
        if self.volume(&object).is_some() {
            return self.prompt(Dialog::Repair(object), String::new(), None);
        }
        Task::none()
    }

    pub(super) fn volume_at(&self, path: &Path) -> Option<&Volume> {
        self.volumes.iter().find(|volume| volume.mount.as_deref() == Some(path))
    }

    #[must_use]
    pub fn volume(&self, object: &str) -> Option<&Volume> {
        self.volumes.iter().find(|volume| volume.object == object)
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
    pub fn usage_of(&self, mount: &Path) -> Option<f32> {
        let &(free, total) = self.usage.get(mount)?;
        (total > 0).then(|| 1.0 - free as f32 / total as f32)
    }

    pub(super) fn mounts(&self) -> Vec<PathBuf> {
        self.drives
            .iter()
            .map(|place| place.path.clone())
            .chain(self.volumes.iter().filter_map(|volume| volume.mount.clone()))
            .collect()
    }

    pub(super) fn start_survey(&self) -> Task<Message> {
        if self.surveying.swap(true, Ordering::AcqRel) {
            return Task::none();
        }
        let (trash, mounts, current) = (self.trash.clone(), self.mounts(), self.current.clone());
        let marks: Vec<PathBuf> = self.bookmarks.iter().map(|mark| mark.path.clone()).collect();
        let done = Arc::clone(&self.surveying);
        let look = move || {
            let mut found = survey(&trash, &trash.elsewhere(&mounts), &mounts, current);
            found.gone = marks.into_iter().filter(|mark| !mark.is_dir()).collect();
            found
        };
        Task::perform(blocking(look), move |found| {
            done.store(false, Ordering::Release);
            Message::Surveyed(found.map(Box::new))
        })
    }

    pub(super) fn surveyed(&mut self, survey: Survey) -> Task<Message> {
        self.trash_count = survey.trash_count;
        self.trash_elsewhere = survey.elsewhere;
        self.usage = survey.usage.into_iter().collect();
        self.bookmarks_gone = survey.gone.into_iter().collect();
        match survey.fallback {
            Some(fallback) if survey.current == self.current => self.navigate(fallback),
            _ => Task::none(),
        }
    }

    pub(super) fn scan(&mut self) -> Task<Message> {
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

    pub(super) fn mount(&mut self, object: &str, read_only: bool) -> Task<Message> {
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

    pub(super) fn disk_job(&mut self, object: &str, action: DiskAction) -> Task<Message> {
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

    pub(super) fn spawn_disk(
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

    pub(super) fn disk_done(&mut self, outcome: DiskOutcome) -> Task<Message> {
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
}

#[must_use]
pub fn survey(trash: &Trash, elsewhere: &[Trash], mounts: &[PathBuf], current: PathBuf) -> Survey {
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

#[must_use]
pub(crate) fn volume_icon(volume: &Volume) -> Icon {
    if volume.removable { Icon::Usb } else { Icon::Drive }
}
