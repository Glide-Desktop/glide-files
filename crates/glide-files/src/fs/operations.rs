use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardAction {
    Copy,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileClipboard {
    pub action: ClipboardAction,
    pub paths: Vec<PathBuf>,
}

pub fn validate_name(name: &str) -> io::Result<&str> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(io::Error::new(ErrorKind::InvalidFilename, "invalid name"));
    }
    Ok(name)
}

#[must_use]
pub fn occupied(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |path: &Path| std::fs::symlink_metadata(path).map(|meta| (meta.dev(), meta.ino())).ok();
    id(a).is_some_and(|first| Some(first) == id(b))
}

pub fn create_directory(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let target = parent.join(validate_name(name)?);
    std::fs::create_dir(&target)?;
    Ok(target)
}

pub fn create_empty_file(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let target = parent.join(validate_name(name)?);
    std::fs::OpenOptions::new().write(true).create_new(true).open(&target)?;
    Ok(target)
}

pub fn rename_item(target: &Path, new_name: &str) -> io::Result<PathBuf> {
    let name = validate_name(new_name)?;
    let parent = target.parent().ok_or_else(|| io::Error::new(ErrorKind::InvalidFilename, "no parent directory"))?;
    let renamed = parent.join(name);
    if renamed == target {
        return Ok(renamed);
    }
    let recased = target.file_name().is_some_and(|old| old.to_string_lossy().to_lowercase() == name.to_lowercase());
    if recased && same_file(target, &renamed) {
        std::fs::rename(target, &renamed)?;
        return Ok(renamed);
    }
    rename_noreplace(target, &renamed)?;
    Ok(renamed)
}

pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(ErrorKind::InvalidFilename))
    };
    let (from_c, to_c) = (c(from)?, c(to)?);
    // SAFETY: both pointers come from live CStrings that outlive the call.
    let status = unsafe {
        libc::renameat2(libc::AT_FDCWD, from_c.as_ptr(), libc::AT_FDCWD, to_c.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if status == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EEXIST) => Err(io::Error::new(ErrorKind::AlreadyExists, "name taken")),
        Some(libc::EINVAL | libc::ENOSYS) => {
            if std::fs::symlink_metadata(from).is_ok_and(|meta| !meta.is_dir()) {
                match std::fs::hard_link(from, to) {
                    Ok(()) => return std::fs::remove_file(from),
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                        return Err(io::Error::new(ErrorKind::AlreadyExists, "name taken"));
                    }
                    Err(_) => {}
                }
            }
            if occupied(to) {
                return Err(io::Error::new(ErrorKind::AlreadyExists, "name taken"));
            }
            std::fs::rename(from, to)
        }
        _ => Err(err),
    }
}

pub fn create_link(target: &Path, dir: &Path, prefix: &str) -> io::Result<PathBuf> {
    let name = target.file_name().ok_or_else(|| io::Error::from(ErrorKind::InvalidFilename))?;
    let label = format!("{prefix} {}", name.to_string_lossy());
    let dest = unique_path(dir, OsStr::new(&label), !target.is_dir(), occupied);
    std::os::unix::fs::symlink(target, &dest)?;
    Ok(dest)
}

pub fn create_from_template(template: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let dest = dir.join(validate_name(name)?);
    if occupied(&dest) {
        return Err(io::Error::new(ErrorKind::AlreadyExists, "name taken"));
    }
    let source = std::fs::canonicalize(template)?;
    if source.is_dir() {
        super::jobs::copy_exact(&source, &dest)?;
        return Ok(dest);
    }
    let mut input = std::fs::File::open(&source)?;
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest)?;
    if let Err(err) = io::copy(&mut input, &mut output) {
        drop(output);
        let _ = std::fs::remove_file(&dest);
        return Err(err);
    }
    Ok(dest)
}

pub fn write_new_file(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write;
    let dest = unique_path(dir, OsStr::new(name), true, occupied);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest)?;
    file.write_all(bytes)?;
    Ok(dest)
}

pub(crate) fn move_path(source: &Path, dest: &Path) -> io::Result<()> {
    match rename_noreplace(source, dest) {
        Err(err) if err.kind() == ErrorKind::CrossesDevices => {
            super::jobs::copy_exact(source, dest)?;
            finish_move(source, dest)
        }
        result => result,
    }
}

fn finish_move(source: &Path, dest: &Path) -> io::Result<()> {
    if let Err(err) = sync_volume(dest) {
        let _ = remove_recursive(dest);
        return Err(err);
    }
    let folder = std::fs::symlink_metadata(source)?.is_dir();
    remove_recursive(source).inspect_err(|_| {
        // A folder may be half gone by now, and then the copy is the only complete one.
        if !folder && occupied(source) {
            let _ = remove_recursive(dest);
        }
    })
}

fn sync_volume(path: &Path) -> io::Result<()> {
    flush_volume(&std::fs::File::open(path.parent().unwrap_or(path))?)
}

pub(crate) fn flush_volume(volume: &std::fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor belongs to `volume`, which outlives the call.
    if unsafe { libc::syncfs(volume.as_raw_fd()) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

pub(crate) fn flushable_volume(path: &Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    const EXFAT: libc::c_long = 0x2011_BAB0;
    let volume = std::fs::File::open(path.parent()?).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the descriptor belongs to `volume` and `stat` is writable storage for one `statfs`.
    if unsafe { libc::fstatfs(volume.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `fstatfs` returned 0, so it initialised `stat`.
    let kind = unsafe { stat.assume_init() }.f_type;
    let flushed_whole = [
        libc::EXT4_SUPER_MAGIC,
        libc::BTRFS_SUPER_MAGIC,
        libc::XFS_SUPER_MAGIC,
        libc::F2FS_SUPER_MAGIC,
        libc::MSDOS_SUPER_MAGIC,
        libc::TMPFS_MAGIC,
        EXFAT,
    ];
    flushed_whole.contains(&kind).then_some(volume)
}

pub fn remove_recursive(path: &Path) -> io::Result<()> {
    remove_tree(path, &AtomicBool::new(false))
}

pub(crate) fn remove_tree(path: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return std::fs::remove_file(path);
    }
    let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mounts: Vec<PathBuf> =
        table.lines().filter_map(|line| line.split(' ').nth(1)).map(super::jobs::mount_point).collect();
    let root = std::fs::canonicalize(path)?;
    let parent = std::fs::symlink_metadata(root.parent().unwrap_or(&root))?;
    if crosses_mount(&root, &meta, &parent, &mounts) {
        return Err(io::Error::from_raw_os_error(libc::EBUSY));
    }
    clear_folder(&root, &meta, &mounts, cancel)?;
    std::fs::remove_dir(path)
}

fn crosses_mount(path: &Path, meta: &std::fs::Metadata, parent: &std::fs::Metadata, mounts: &[PathBuf]) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.dev() != parent.dev() || mounts.iter().any(|mount| mount == path)
}

fn clear_folder(dir: &Path, meta: &std::fs::Metadata, mounts: &[PathBuf], cancel: &AtomicBool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o700));
    }
    for child in std::fs::read_dir(dir)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(ErrorKind::Interrupted, "cancelled"));
        }
        let child = child?;
        let path = child.path();
        if !child.file_type()?.is_dir() {
            std::fs::remove_file(&path)?;
            continue;
        }
        let inner = std::fs::symlink_metadata(&path)?;
        if crosses_mount(&path, &inner, meta, mounts) {
            return Err(io::Error::from_raw_os_error(libc::EBUSY));
        }
        clear_folder(&path, &inner, mounts, cancel)?;
        std::fs::remove_dir(&path)?;
    }
    Ok(())
}

fn compound_extension(name: &OsStr) -> Option<(&OsStr, &OsStr)> {
    use std::os::unix::ffi::OsStrExt;
    const COMPOUND: [&[u8]; 8] =
        [b".tar.gz", b".tar.xz", b".tar.bz2", b".tar.zst", b".tar.lz", b".tar.lzma", b".tar.lz4", b".tar.Z"];
    let bytes = name.as_bytes();
    COMPOUND.iter().find(|ext| bytes.len() > ext.len() && bytes.ends_with(ext)).map(|ext| {
        let split = bytes.len() - ext.len();
        (OsStr::from_bytes(&bytes[..split]), OsStr::from_bytes(&bytes[split + 1..]))
    })
}

#[must_use]
pub fn unique_path(dir: &Path, name: &OsStr, keep_extension: bool, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let candidate = dir.join(name);
    if !taken(&candidate) {
        return candidate;
    }
    let original = Path::new(name);
    let compound = keep_extension.then(|| compound_extension(name)).flatten();
    let (stem, extension) = match (compound, original.file_stem(), original.extension()) {
        (Some((stem, ext)), ..) => (stem, Some(ext)),
        (None, Some(stem), Some(ext)) if keep_extension => (stem, Some(ext)),
        _ => (name, None),
    };
    let mut counter = 1_u32;
    loop {
        let mut file = OsString::from(stem);
        file.push(format!(" ({counter})"));
        if let Some(ext) = extension {
            file.push(".");
            file.push(ext);
        }
        let candidate = dir.join(file);
        if !taken(&candidate) {
            return candidate;
        }
        counter += 1;
    }
}

pub fn open_with_default(path: &Path) -> io::Result<()> {
    let status = Command::new("xdg-open")
        .arg(path)
        .envs(glide_sdk::system::launch_env())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("xdg-open exited with {status}"))) }
}

pub fn open_in_terminal(dir: &Path) -> io::Result<()> {
    let terminal = glide_config::terminal::current();
    if glide_app::integration::is_glide_terminal(&terminal)
        && let Some(token) = glide_sdk::system::launch_token()
        && glide_app::integration::open_terminal_tab(dir, &[], &token).is_ok()
    {
        return Ok(());
    }
    let mut words = terminal.split_whitespace();
    let program = words.next().ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no terminal emulator"))?;
    let mut child = Command::new(program)
        .args(words)
        .envs(glide_sdk::system::launch_env())
        .current_dir(dir)
        .stdin(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn open_window(target: &Path, token: Option<String>) -> io::Result<()> {
    let program =
        std::env::current_exe().ok().filter(|program| program.exists()).unwrap_or_else(|| PathBuf::from("glide-files"));
    let env = token.map_or_else(glide_sdk::system::launch_env, |token| {
        vec![("XDG_ACTIVATION_TOKEN", token.clone()), ("DESKTOP_STARTUP_ID", token)]
    });
    let mut child = Command::new(program)
        .arg(target)
        .env_remove(glide_app::chooser::REQUEST_ENV)
        .envs(env)
        .stdin(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[must_use]
pub fn query_disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `stat` is writable storage for one `statvfs`.
    if unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `statvfs` returned 0, so it initialised `stat`.
    let stat = unsafe { stat.assume_init() };
    Some((stat.f_bavail * stat.f_frsize, stat.f_blocks * stat.f_frsize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_local_volumes_are_flushed_as_a_whole() {
        assert!(flushable_volume(Path::new("/proc/file")).is_none(), "others keep the flush after every file");
        if let Some(volume) = flushable_volume(Path::new("/dev/shm/file")) {
            flush_volume(&volume).expect("flush");
        }
    }

    #[test]
    fn a_half_removed_folder_keeps_its_finished_copy() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: `geteuid` has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = std::env::temp_dir().join(format!("glide-half-move-{}", std::process::id()));
        let (parent, dest) = (root.join("locked"), root.join("copy"));
        let source = parent.join("album");
        std::fs::create_dir_all(&source).expect("source");
        std::fs::create_dir_all(&dest).expect("copy");
        std::fs::write(source.join("a"), b"1").expect("file");
        std::fs::write(dest.join("a"), b"1").expect("file");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).expect("lock");
        assert!(finish_move(&source, &dest).is_err(), "the folder itself cannot be removed");
        assert!(!source.join("a").exists() && dest.join("a").exists());

        let file = parent.join("note");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).expect("unlock");
        std::fs::write(&file, b"1").expect("file");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).expect("lock");
        let copy = root.join("note");
        std::fs::write(&copy, b"1").expect("file");
        assert!(finish_move(&file, &copy).is_err());
        assert!(file.exists() && !copy.exists(), "an untouched file leaves no second copy");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).expect("unlock");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mount_point_root_is_never_cleared() {
        let dir = std::env::temp_dir().join(format!("glide-mount-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let root = std::fs::canonicalize(&dir).expect("canonical");
        let meta = std::fs::symlink_metadata(&root).expect("meta");
        let parent = std::fs::symlink_metadata(root.parent().expect("parent")).expect("parent meta");
        assert!(!crosses_mount(&root, &meta, &parent, &[]));
        assert!(crosses_mount(&root, &meta, &parent, std::slice::from_ref(&root)), "a listed mount is refused");
        let proc = std::fs::symlink_metadata("/proc").expect("proc");
        let top = std::fs::symlink_metadata("/").expect("root");
        assert!(crosses_mount(Path::new("/proc"), &proc, &top, &[]), "another device is refused");
        let _ = std::fs::remove_dir(&dir);
    }
}
