use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::{Mutex, PoisonError};

use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_offer::WlDataOffer;
use wayland_client::{Connection, Proxy};

use super::{Dropped, dropped};

const OFFER_LIMIT: usize = 256 * 1024 * 1024;
const OFFER_WAIT_MS: i32 = 10_000;

#[derive(Debug, Default)]
pub(super) struct OfferInfo {
    pub(super) mimes: Vec<String>,
    pub(super) moved: bool,
}

pub(super) type OfferData = Mutex<OfferInfo>;

pub(super) fn read_offer(offer: &WlDataOffer, mime: &str, connection: &Connection) -> Option<Vec<u8>> {
    let (reader, writer) = pipe()?;
    offer.receive(mime.to_string(), std::os::fd::AsFd::as_fd(&writer));
    drop(writer);
    connection.flush().ok()?;
    read_bounded(reader)
}

pub(super) fn read_bounded(reader: OwnedFd) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let mut file = std::fs::File::from(reader);
    let mut bytes = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        let mut poll = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd for a descriptor this function owns, for the length given.
        let ready = unsafe { libc::poll(&raw mut poll, 1, OFFER_WAIT_MS) };
        if ready < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if ready <= 0 {
            return None;
        }
        match file.read(&mut chunk) {
            Ok(0) => return Some(bytes),
            Ok(read) => {
                bytes.extend_from_slice(&chunk[..read]);
                if bytes.len() > OFFER_LIMIT {
                    return None;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

pub(super) fn answer(offer: &WlDataOffer, serial: u32, accepting: bool) {
    let choice = dropped(&offer_info(offer).mimes).into_iter().next().filter(|_| accepting);
    offer.accept(serial, choice.as_ref().map(|choice| choice.mime().to_string()));
    if offer.version() >= 3 {
        let actions = match choice {
            Some(Dropped::Files) => DndAction::Copy | DndAction::Move,
            Some(_) => DndAction::Copy,
            None => DndAction::empty(),
        };
        offer.set_actions(actions, DndAction::Copy);
    }
}

pub(super) fn offer_info(offer: &WlDataOffer) -> OfferInfo {
    offer
        .data::<OfferData>()
        .map(|data| {
            let info = data.lock().unwrap_or_else(PoisonError::into_inner);
            OfferInfo { mimes: info.mimes.clone(), moved: info.moved }
        })
        .unwrap_or_default()
}

pub(super) fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe2` writes on success.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: `pipe2` succeeded, so both descriptors are open and owned by nobody else.
    Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

pub(super) fn write_payload(fd: OwnedFd, text: &str) {
    let mut file = std::fs::File::from(fd);
    let _ = file.write_all(text.as_bytes());
}

pub(super) fn shared_memory(bytes: &[u8]) -> Option<OwnedFd> {
    // SAFETY: the name is a NUL-terminated literal and the flags are valid for `memfd_create`.
    let raw = unsafe { libc::memfd_create(c"glide-files-drag".as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return None;
    }
    // SAFETY: `memfd_create` succeeded, so `raw` is an open descriptor owned by nobody else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes).ok()?;
    Some(OwnedFd::from(file))
}
