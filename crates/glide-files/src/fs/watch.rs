use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

const SETTLE: Duration = Duration::from_millis(120);
const BURST: Duration = Duration::from_millis(500);
const POLL_MS: i32 = 500;
const FALLBACK: Duration = Duration::from_secs(1);
const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF;
const GONE: u32 = libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED | libc::IN_UNMOUNT;
const EVENT_HEADER: usize = 16;

struct Watch {
    fd: OwnedFd,
    unwatched: Vec<PathBuf>,
}

fn inotify(dirs: &[PathBuf]) -> Option<Watch> {
    // SAFETY: `inotify_init1` takes no pointers; a negative return is checked below.
    let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if raw < 0 {
        return None;
    }
    // SAFETY: `raw` is a freshly created descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut unwatched = Vec::new();
    for dir in dirs {
        let added = CString::new(dir.as_os_str().as_bytes()).is_ok_and(|path| {
            // SAFETY: `fd` is a live inotify descriptor and `path` is NUL-terminated.
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), MASK) >= 0 }
        });
        if !added {
            unwatched.push(dir.clone());
        }
    }
    (unwatched.len() < dirs.len()).then_some(Watch { fd, unwatched })
}

fn wait_readable(fd: &OwnedFd, timeout_ms: i32) -> bool {
    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: `poll` points to one valid `pollfd` for the duration of the call.
    unsafe { libc::poll(&raw mut poll, 1, timeout_ms) > 0 }
}

fn records(events: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let header = events.get(at..at + EVENT_HEADER)?;
        let field =
            |from: usize| u32::from_ne_bytes([header[from], header[from + 1], header[from + 2], header[from + 3]]);
        let name = at + EVENT_HEADER;
        at = name + field(12) as usize;
        Some((field(4), events.get(name..at).unwrap_or_default()))
    })
}

#[must_use]
pub fn lost_a_folder(events: &[u8]) -> bool {
    records(events).any(|(mask, _)| mask & GONE != 0)
}

#[must_use]
pub fn touches_shown(events: &[u8]) -> bool {
    records(events).any(|(_, name)| !name.starts_with(b"."))
}

fn drain(fd: &OwnedFd, hidden: bool) -> (bool, bool) {
    let mut buffer = [0_u8; 4096];
    let (mut gone, mut told) = (false, hidden);
    loop {
        // SAFETY: `buffer` is writable for its full length and `fd` is non-blocking.
        let read = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        let Ok(read) = usize::try_from(read) else {
            return (gone, told);
        };
        if read == 0 {
            return (gone, told);
        }
        gone |= lost_a_folder(&buffer[..read]);
        told = told || touches_shown(&buffer[..read]);
    }
}

fn watch(watch: &Watch, hidden: bool, sender: &UnboundedSender<()>) -> bool {
    let seen = stamps(&watch.unwatched);
    let mut last: Option<Instant> = None;
    while !sender.is_closed() {
        if !wait_readable(&watch.fd, POLL_MS) {
            if !watch.unwatched.is_empty() && stamps(&watch.unwatched) != seen {
                return sender.unbounded_send(()).is_ok();
            }
            continue;
        }
        std::thread::sleep(if last.is_some_and(|at| at.elapsed() < BURST) { BURST } else { SETTLE });
        let (gone, told) = drain(&watch.fd, hidden);
        last = Some(Instant::now());
        if told && sender.unbounded_send(()).is_err() {
            return false;
        }
        if gone {
            return true;
        }
    }
    false
}

fn stamps(dirs: &[PathBuf]) -> Vec<Option<(SystemTime, u64)>> {
    dirs.iter()
        .map(|dir| std::fs::metadata(dir).ok().and_then(|meta| meta.modified().ok().map(|time| (time, meta.len()))))
        .collect()
}

fn follow(dirs: &[PathBuf], hidden: bool, sender: &UnboundedSender<()>) {
    let mut seen = stamps(dirs);
    while !sender.is_closed() {
        if let Some(found) = inotify(dirs) {
            let missed = stamps(dirs) != seen;
            if missed && sender.unbounded_send(()).is_err() {
                return;
            }
            if !watch(&found, hidden, sender) {
                return;
            }
            seen = stamps(dirs);
            continue;
        }
        std::thread::sleep(FALLBACK);
        let now = stamps(dirs);
        if now != seen {
            seen = now;
            if sender.unbounded_send(()).is_err() {
                return;
            }
        }
    }
}

#[must_use]
#[allow(clippy::ptr_arg)] // Subscription::run_with hands the keyed data back as `&Vec<PathBuf>`
pub fn changes(dirs: &Vec<PathBuf>) -> UnboundedReceiver<()> {
    listen(dirs, true)
}

#[must_use]
#[allow(clippy::ptr_arg)] // Subscription::run_with hands the keyed data back as `&Vec<PathBuf>`
pub fn shown_changes(dirs: &Vec<PathBuf>) -> UnboundedReceiver<()> {
    listen(dirs, false)
}

fn listen(dirs: &[PathBuf], hidden: bool) -> UnboundedReceiver<()> {
    let (sender, receiver) = unbounded();
    let dirs = dirs.to_vec();
    let _ = std::thread::Builder::new()
        .name(String::from("glide-files-watch"))
        .spawn(move || follow(&dirs, hidden, &sender));
    receiver
}
