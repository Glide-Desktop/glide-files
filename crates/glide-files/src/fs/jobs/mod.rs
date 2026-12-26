mod devices;
mod progress;
mod tree;
mod worker;

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(crate) use devices::mount_point;
pub use devices::{PER_DEVICE, admits, devices, on_disks};
pub use progress::{Meter, Progress};
pub(crate) use tree::tree_size_until;
pub(super) use worker::REPORT_EVERY;
pub use worker::{copy_exact, delete, each, transfer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Copy,
    Move,
    Delete,
    Trash,
    Extract,
    Compress(super::archive::Format),
}

impl Op {
    #[must_use]
    pub const fn places(self) -> bool {
        matches!(self, Self::Copy | Self::Move | Self::Extract | Self::Compress(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Replace,
    Merge,
    Skip,
    KeepBoth,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub choice: Choice,
    pub for_all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub source: PathBuf,
    pub dest: PathBuf,
    pub folders: bool,
    pub incoming: Option<Stamp>,
    pub existing: Option<Stamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

impl Stamp {
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        Some(Self { size: meta.len(), modified: meta.modified().ok() })
    }
}

impl Question {
    #[must_use]
    pub fn new(source: &Path, dest: &Path, folders: bool) -> Self {
        Self {
            source: source.to_path_buf(),
            dest: dest.to_path_buf(),
            folders,
            incoming: Stamp::of(source),
            existing: Stamp::of(dest),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub kind: ErrorKind,
    pub message: String,
}

impl Failure {
    pub(crate) fn new(path: &Path, err: &io::Error) -> Self {
        Self { path: path.to_path_buf(), kind: err.kind(), message: err.to_string() }
    }

    #[must_use]
    pub fn error(&self) -> io::Error {
        io::Error::new(self.kind, self.message.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub done: Vec<(PathBuf, PathBuf)>,
    pub failures: Vec<Failure>,
    pub cancelled: bool,
}

pub trait Sink {
    fn progress(&self, progress: Progress);
    fn ask(&self, question: Question) -> Answer;
    fn paused(&self) -> bool {
        false
    }
}
