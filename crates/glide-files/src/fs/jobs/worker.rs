use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::tree::{Inside, Size, inside, is_special, measure, removing_takes};
use super::{Answer, Choice, Failure, Op, Progress, Question, Report, Sink};
use crate::fs::operations::{
    flush_volume, flushable_volume, occupied, remove_recursive, remove_tree, rename_noreplace, unique_path,
};

const CHUNK: u64 = 4 << 20;
const FEW: usize = 64;
const ONE: Size = Size { bytes: 0, items: 1 };
pub(in crate::fs) const REPORT_EVERY: Duration = Duration::from_millis(250);

struct Worker<'a> {
    op: Op,
    sink: &'a dyn Sink,
    cancel: &'a AtomicBool,
    progress: Progress,
    reported: Instant,
    remember_files: Option<Choice>,
    remember_folders: Option<Choice>,
    failures: Vec<Failure>,
    known: HashMap<PathBuf, Size>,
    measured: bool,
    flushed_whole: bool,
    placed: Vec<(PathBuf, PathBuf)>,
    halted: bool,
}

impl Worker<'_> {
    fn cancelled(&self) -> bool {
        hold(self.sink, self.cancel);
        self.halted || self.cancel.load(Ordering::Relaxed)
    }

    fn advance(&mut self, bytes: u64, items: usize) {
        self.progress.bytes += bytes;
        self.progress.items += items;
        if self.reported.elapsed() >= REPORT_EVERY {
            self.reported = Instant::now();
            self.sink.progress(self.progress.clone());
        }
    }

    fn fail(&mut self, path: &Path, err: &io::Error) {
        self.failures.push(Failure::new(path, err));
    }

    fn resolve(&mut self, source: &Path, dest: &Path, folders: bool, mixed: bool) -> Choice {
        let remembered = if folders { self.remember_folders } else { self.remember_files };
        if let Some(choice) = remembered.filter(|_| !mixed) {
            return choice;
        }
        let answer = self.sink.ask(Question::new(source, dest, folders));
        if answer.for_all && !mixed {
            if folders {
                self.remember_folders = Some(answer.choice);
            } else {
                self.remember_files = Some(answer.choice);
            }
        }
        if answer.choice == Choice::Cancel {
            self.cancel.store(true, Ordering::Relaxed);
        }
        answer.choice
    }

    fn transfer(&mut self, source: &Path, dest: PathBuf) -> Option<PathBuf> {
        if self.cancelled() {
            return None;
        }
        let meta = match std::fs::symlink_metadata(source) {
            Ok(meta) => meta,
            Err(err) => {
                self.fail(source, &err);
                return None;
            }
        };
        let mut dest = dest;
        let mut swap = false;
        let mut aside = None;
        if let Ok(existing) = std::fs::symlink_metadata(&dest) {
            let folders = meta.is_dir() && existing.is_dir();
            match self.resolve(source, &dest, folders, meta.is_dir() != existing.is_dir()) {
                Choice::Cancel => return None,
                Choice::Skip => {
                    let size = if self.measured { measure(source, self.cancel) } else { ONE };
                    self.advance(size.bytes, size.items);
                    return None;
                }
                Choice::KeepBoth => dest = unique_beside(&dest, meta.is_dir()),
                Choice::Replace | Choice::Merge if removing_takes(&dest, source) => {
                    self.fail(source, &io::Error::new(ErrorKind::InvalidInput, "item over itself"));
                    return None;
                }
                Choice::Merge if folders => return self.merge(source, &dest),
                Choice::Replace | Choice::Merge if !meta.is_dir() && !existing.is_dir() => swap = true,
                Choice::Replace | Choice::Merge => {
                    let backup = staging_for(&dest);
                    if let Err(err) = std::fs::rename(&dest, &backup) {
                        self.fail(&dest, &err);
                        return None;
                    }
                    aside = Some(backup);
                }
            }
        }
        let strict = swap || aside.is_some() || self.op == Op::Move;
        let placed = self.place(source, dest.clone(), &meta, swap, strict);
        if let Some(backup) = aside {
            if placed.is_some() {
                if let Err(err) = remove_recursive(&backup) {
                    self.fail(&backup, &err);
                }
            } else if !occupied(&dest)
                && let Err(err) = std::fs::rename(&backup, &dest)
            {
                self.fail(&dest, &err);
            }
        }
        placed
    }

    fn place(
        &mut self, source: &Path, dest: PathBuf, meta: &std::fs::Metadata, swap: bool, strict: bool,
    ) -> Option<PathBuf> {
        if self.op == Op::Move {
            let renamed = if swap { std::fs::rename(source, &dest) } else { rename_noreplace(source, &dest) };
            match renamed {
                Ok(()) => {
                    let size = match self.known.remove(source) {
                        Some(size) => size,
                        None if !self.measured => ONE,
                        None if meta.is_dir() => measure(&dest, self.cancel),
                        None => Size { bytes: meta.len(), items: 1 },
                    };
                    self.advance(size.bytes, size.items);
                    return Some(dest);
                }
                Err(err) if err.kind() == ErrorKind::CrossesDevices => {
                    if !self.measured {
                        let size = measure(source, self.cancel);
                        self.progress.total_bytes += size.bytes;
                        self.progress.total_items += size.items.saturating_sub(1);
                    }
                }
                Err(err) => {
                    self.fail(source, &err);
                    return None;
                }
            }
        }
        let staging = if swap { staging_for(&dest) } else { dest.clone() };
        let failures = self.failures.len();
        let mut created = false;
        let volume = if self.op == Op::Move && meta.is_dir() { flushable_volume(&staging) } else { None };
        self.flushed_whole = volume.is_some();
        let copied = self.copy_tree(source, &staging, &mut created);
        if copied
            && self.failures.len() == failures
            && let Some(Err(err)) = volume.as_ref().map(flush_volume)
        {
            self.fail(&dest, &err);
        }
        let clean = copied && self.failures.len() == failures;
        if !copied || self.cancelled() || (strict && !clean) {
            if created {
                let _ = remove_recursive(&staging);
            }
            return None;
        }
        if !created {
            return None;
        }
        if swap && let Err(err) = std::fs::rename(&staging, &dest) {
            let _ = remove_recursive(&staging);
            self.fail(&dest, &err);
            return None;
        }
        if self.op == Op::Move
            && clean
            && let Err(err) = remove_recursive(source)
        {
            self.fail(source, &err);
        }
        Some(dest)
    }

    fn merge(&mut self, source: &Path, dest: &Path) -> Option<PathBuf> {
        let children = match std::fs::read_dir(source) {
            Ok(children) => children,
            Err(err) => {
                self.fail(source, &err);
                return None;
            }
        };
        self.advance(0, 1);
        for child in children {
            let child = match child {
                Ok(child) => child,
                Err(err) => {
                    self.fail(source, &err);
                    break;
                }
            };
            let path = child.path();
            if !self.measured {
                self.progress.total_items += 1;
            }
            if let Some(placed) = self.transfer(&path, dest.join(child.file_name())) {
                self.placed.push((path, placed));
            }
            if self.cancelled() {
                break;
            }
        }
        if self.op == Op::Move && !self.cancelled() {
            let _ = std::fs::remove_dir(source);
        }
        None
    }

    fn copy_tree(&mut self, source: &Path, dest: &Path, created: &mut bool) -> bool {
        *created = false;
        if self.cancelled() {
            return false;
        }
        let meta = match std::fs::symlink_metadata(source) {
            Ok(meta) => meta,
            Err(err) => {
                self.fail(source, &err);
                return true;
            }
        };
        if meta.file_type().is_symlink() {
            let linked = std::fs::read_link(source).and_then(|target| std::os::unix::fs::symlink(target, dest));
            *created = linked.is_ok();
            if let Err(err) = linked {
                self.fail(source, &err);
            }
            self.advance(0, 1);
            return true;
        }
        if is_special(&meta) {
            let err = io::Error::new(ErrorKind::Unsupported, "special file");
            self.fail(source, &err);
            self.advance(0, 1);
            return true;
        }
        if meta.is_dir() {
            return self.copy_dir(source, dest, &meta, created);
        }
        match self.copy_file(source, dest, &meta, created) {
            Ok(()) => true,
            Err(err) => {
                if *created {
                    let _ = std::fs::remove_file(dest);
                    *created = false;
                }
                if self.cancelled() {
                    return false;
                }
                self.fail(source, &err);
                self.halted = matches!(err.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded);
                !self.halted
            }
        }
    }

    fn copy_dir(&mut self, source: &Path, dest: &Path, meta: &std::fs::Metadata, created: &mut bool) -> bool {
        let Some(_inside) = Inside::enter(meta) else {
            self.fail(source, &io::Error::new(ErrorKind::InvalidInput, "the folder contains itself"));
            return true;
        };
        if let Err(err) = std::fs::DirBuilder::new().mode(0o700).create(dest) {
            self.fail(dest, &err);
            return true;
        }
        *created = true;
        self.advance(0, 1);
        match std::fs::read_dir(source) {
            Ok(children) => {
                for child in children {
                    let child = match child {
                        Ok(child) => child,
                        Err(err) => {
                            self.fail(source, &err);
                            break;
                        }
                    };
                    let mut child_created = false;
                    if !self.copy_tree(&child.path(), &dest.join(child.file_name()), &mut child_created) {
                        return false;
                    }
                }
            }
            Err(err) => self.fail(source, &err),
        }
        crate::fs::xattr::copy(source, dest);
        let _ = std::fs::set_permissions(dest, meta.permissions());
        if let (Ok(modified), Ok(file)) = (meta.modified(), File::open(dest)) {
            let _ = file.set_modified(modified);
        }
        true
    }

    fn copy_file(
        &mut self, source: &Path, dest: &Path, meta: &std::fs::Metadata, created: &mut bool,
    ) -> io::Result<()> {
        self.progress.current = name_of(source);
        let input = File::open(source)?;
        let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(dest)?;
        *created = true;
        loop {
            if self.cancelled() {
                return Err(io::Error::new(ErrorKind::Interrupted, "cancelled"));
            }
            let copied = io::copy(&mut (&input).take(CHUNK), &mut output)?;
            if copied == 0 {
                break;
            }
            self.advance(copied, 0);
        }
        if self.op == Op::Move && (!self.flushed_whole || meta.len() >= CHUNK) {
            output.sync_all()?;
        }
        crate::fs::xattr::copy(source, dest);
        let _ = output.set_permissions(std::fs::Permissions::from_mode(meta.permissions().mode() & 0o777));
        if let Ok(modified) = meta.modified() {
            let _ = output.set_modified(modified);
        }
        self.advance(0, 1);
        Ok(())
    }
}

fn hold(sink: &dyn Sink, cancel: &AtomicBool) {
    while sink.paused() && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn name_of(path: &Path) -> Option<String> {
    path.file_name().map(|name| name.to_string_lossy().into_owned())
}

fn staging_for(dest: &Path) -> PathBuf {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name()) else {
        return dest.to_path_buf();
    };
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(".part");
    unique_path(dir, &hidden, false, occupied)
}

fn unique_beside(dest: &Path, is_dir: bool) -> PathBuf {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name()) else {
        return dest.to_path_buf();
    };
    unique_path(dir, name, !is_dir, occupied)
}

pub fn transfer(op: Op, sources: &[PathBuf], target: &Path, sink: &dyn Sink, cancel: &AtomicBool) -> Report {
    let device = |meta: io::Result<std::fs::Metadata>| meta.map(|meta| meta.dev()).ok();
    let here = device(std::fs::metadata(target)).filter(|_| op == Op::Move);
    let known: HashMap<PathBuf, Size> = sources
        .iter()
        .filter(|source| here.is_none() || device(std::fs::symlink_metadata(source)) != here)
        .map(|source| (source.clone(), measure(source, cancel)))
        .collect();
    let mut worker = Worker {
        op,
        sink,
        cancel,
        progress: Progress {
            total_bytes: known.values().map(|size| size.bytes).sum(),
            total_items: known.values().map(|size| size.items).sum::<usize>() + sources.len() - known.len(),
            ..Progress::default()
        },
        reported: Instant::now().checked_sub(REPORT_EVERY).unwrap_or_else(Instant::now),
        remember_files: None,
        remember_folders: None,
        failures: Vec::new(),
        known,
        measured: true,
        flushed_whole: false,
        placed: Vec::new(),
        halted: false,
    };
    sink.progress(worker.progress.clone());
    for source in sources {
        if worker.cancelled() {
            break;
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        let is_dir = std::fs::symlink_metadata(source).is_ok_and(|meta| meta.is_dir());
        if is_dir && inside(target, source) {
            let err = io::Error::new(ErrorKind::InvalidInput, "folder into itself");
            worker.fail(source, &err);
            continue;
        }
        let dest = target.join(name);
        if op == Op::Move && source.parent() == Some(target) {
            continue;
        }
        let dest = if dest == *source { unique_beside(&dest, is_dir) } else { dest };
        worker.measured = worker.known.contains_key(source);
        if let Some(final_dest) = worker.transfer(source, dest) {
            worker.placed.push((source.clone(), final_dest));
        }
    }
    sink.progress(worker.progress.clone());
    let cancelled = cancel.load(Ordering::Relaxed);
    Report { done: worker.placed, failures: worker.failures, cancelled }
}

struct Silent;

impl Sink for Silent {
    fn progress(&self, _: Progress) {}

    fn ask(&self, _: Question) -> Answer {
        Answer { choice: Choice::Cancel, for_all: false }
    }
}

pub fn copy_exact(source: &Path, dest: &Path) -> io::Result<()> {
    let cancel = AtomicBool::new(false);
    let mut worker = Worker {
        op: Op::Copy,
        sink: &Silent,
        cancel: &cancel,
        progress: Progress::default(),
        reported: Instant::now(),
        remember_files: None,
        remember_folders: None,
        failures: Vec::new(),
        known: HashMap::new(),
        measured: true,
        flushed_whole: false,
        placed: Vec::new(),
        halted: false,
    };
    let mut created = false;
    worker.copy_tree(source, dest, &mut created);
    match worker.failures.first() {
        None => Ok(()),
        Some(failure) => {
            if created {
                let _ = remove_recursive(dest);
            }
            Err(failure.error())
        }
    }
}

pub fn delete(paths: &[PathBuf], sink: &dyn Sink, cancel: &AtomicBool) -> Report {
    each(paths, sink, cancel, |path| remove_tree(path, cancel).map(|()| path.to_path_buf()))
}

pub fn each(
    paths: &[PathBuf], sink: &dyn Sink, cancel: &AtomicBool, mut apply: impl FnMut(&Path) -> io::Result<PathBuf>,
) -> Report {
    let mut progress = Progress {
        total_items: paths.len(),
        current: paths.first().and_then(|path| name_of(path)),
        ..Progress::default()
    };
    let mut report = Report::default();
    let mut reported = Instant::now();
    sink.progress(progress.clone());
    for path in paths {
        hold(sink, cancel);
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        progress.current = name_of(path);
        if paths.len() <= FEW || reported.elapsed() >= REPORT_EVERY {
            reported = Instant::now();
            sink.progress(progress.clone());
        }
        match apply(path) {
            Ok(dest) => report.done.push((path.clone(), dest)),
            Err(err) if err.kind() == ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) => {
                report.cancelled = true;
                break;
            }
            Err(err) => report.failures.push(Failure::new(path, &err)),
        }
        progress.items += 1;
    }
    sink.progress(progress);
    report
}
