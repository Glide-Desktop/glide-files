mod offer;
mod payload;
mod wayland;

use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

pub use glide_sdk::window::Handles;
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};

pub use payload::{
    Dropped, GNOME_FILES, URI_LIST, dropped, gnome_files, named_payload, parse_gnome_files, parse_uri_list, uri_list,
};
use wayland::run;
pub use wayland::serve;

#[derive(Debug)]
pub enum Command {
    StartDrag { paths: Vec<PathBuf>, art: Option<PathBuf> },
    SetSelection { paths: Vec<PathBuf>, cut: bool },
    ClearSelection,
    Paste(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Link {
    commands: Arc<Mutex<mpsc::Sender<Command>>>,
    accepting: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
}

impl Link {
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        let (commands, _) = mpsc::channel();
        Self {
            commands: Arc::new(Mutex::new(commands)),
            accepting: Arc::new(AtomicBool::new(true)),
            wake: Arc::new(wake_fd().expect("eventfd")),
        }
    }

    pub fn send(&self, command: Command) -> bool {
        let sent = self.commands.lock().unwrap_or_else(PoisonError::into_inner).send(command).is_ok();
        self.wake();
        sent
    }

    pub fn set_accepting(&self, accepting: bool) {
        if self.accepting.swap(accepting, Ordering::Relaxed) != accepting {
            self.wake();
        }
    }

    fn wake(&self) {
        let one = 1_u64.to_ne_bytes();
        // SAFETY: `wake` is a live eventfd and `one` is readable for the eight bytes an eventfd takes.
        unsafe {
            libc::write(std::os::fd::AsRawFd::as_raw_fd(&*self.wake), one.as_ptr().cast(), one.len());
        }
    }
}

fn wake_fd() -> Option<OwnedFd> {
    // SAFETY: `eventfd` takes no pointers; a negative return is checked below.
    let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    // SAFETY: a non-negative return is a fresh descriptor nobody else owns.
    (raw >= 0).then(|| unsafe { OwnedFd::from_raw_fd(raw) })
}

impl PartialEq for Link {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.commands, &other.commands)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Ready(Link),
    Hover(Option<(f64, f64)>),
    Drop { paths: Vec<PathBuf>, at: (f64, f64), moved: bool },
    Pasted { paths: Vec<PathBuf>, target: PathBuf, cut: bool },
    PastedData { target: PathBuf, bytes: Vec<u8>, extension: &'static str, image: bool },
    DroppedData { at: (f64, f64), bytes: Vec<u8>, kind: Dropped },
    DragEnded,
    SelectionLost,
}

#[must_use]
pub fn events(handles: &Handles) -> UnboundedReceiver<Event> {
    let (sender, receiver) = unbounded();
    let handles = *handles;
    let spawned = std::thread::Builder::new().name(String::from("glide-files-dnd")).spawn(move || {
        if let Err(err) = run(handles, sender) {
            eprintln!("glide-files: drag and drop unavailable: {err}");
        }
    });
    if let Err(err) = spawned {
        eprintln!("glide-files: cannot start the drag and drop thread: {err}");
    }
    receiver
}
