use std::path::{Path, PathBuf};

pub const PER_DEVICE: usize = 2;

#[must_use]
pub fn admits(running: &[&[u64]], wanted: &[u64], one_at_a_time: bool) -> bool {
    if one_at_a_time {
        return running.is_empty();
    }
    wanted.iter().all(|device| running.iter().filter(|devices| devices.contains(device)).count() < PER_DEVICE)
}

#[must_use]
pub fn devices(paths: &[PathBuf], target: Option<&Path>) -> Vec<u64> {
    let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let points: Vec<PathBuf> =
        table.lines().filter_map(|line| line.split_whitespace().nth(1)).map(mount_point).collect();
    on_disks(&points, paths, target)
}

#[must_use]
pub fn on_disks(points: &[PathBuf], paths: &[PathBuf], target: Option<&Path>) -> Vec<u64> {
    let mut found: Vec<u64> = paths
        .iter()
        .map(|path| path.parent().unwrap_or(path))
        .chain(target)
        .map(|path| {
            use std::hash::{Hash, Hasher};
            let point = points
                .iter()
                .filter(|point| path.starts_with(point))
                .max_by_key(|point| point.as_os_str().len())
                .map_or(Path::new(""), PathBuf::as_path);
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            point.hash(&mut hasher);
            hasher.finish()
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

pub(crate) fn mount_point(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let octal = bytes.get(index + 1..index + 4).and_then(|digits| {
            let text = std::str::from_utf8(digits).ok()?;
            u8::from_str_radix(text, 8).ok()
        });
        match (bytes[index], octal) {
            (b'\\', Some(byte)) => {
                out.push(byte);
                index += 4;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(out))
}
