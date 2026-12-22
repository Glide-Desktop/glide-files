use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Size {
    pub(super) bytes: u64,
    pub(super) items: usize,
}

pub(super) fn measure(path: &Path, cancel: &AtomicBool) -> Size {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Size::default();
    };
    let mut size = Size { bytes: if meta.is_file() { meta.len() } else { 0 }, items: 1 };
    if meta.is_dir()
        && let Some(_inside) = Inside::enter(&meta)
        && let Ok(children) = std::fs::read_dir(path)
    {
        for child in children.flatten() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let inner = measure(&child.path(), cancel);
            size.bytes += inner.bytes;
            size.items += inner.items;
        }
    }
    size
}

thread_local! {
    static ANCESTORS: std::cell::RefCell<Vec<(u64, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) struct Inside;

impl Inside {
    pub(super) fn enter(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let key = (meta.dev(), meta.ino());
        ANCESTORS.with_borrow_mut(|ancestors| {
            if ancestors.contains(&key) {
                return None;
            }
            ancestors.push(key);
            Some(Self)
        })
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        ANCESTORS.with_borrow_mut(|ancestors| {
            ancestors.pop();
        });
    }
}

#[must_use]
pub(crate) fn tree_size_until(path: &Path, cancel: &AtomicBool) -> (u64, usize) {
    let size = measure(path, cancel);
    (size.bytes, size.items.saturating_sub(1))
}

pub(super) fn is_special(meta: &std::fs::Metadata) -> bool {
    let kind = meta.file_type();
    !(kind.is_file() || kind.is_dir() || kind.is_symlink())
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn inside(target: &Path, source: &Path) -> bool {
    canonical(target).starts_with(canonical(source))
}

pub(super) fn removing_takes(dest: &Path, source: &Path) -> bool {
    let dest = match (dest.parent(), dest.file_name()) {
        (Some(parent), Some(name)) => canonical(parent).join(name),
        _ => dest.to_path_buf(),
    };
    canonical(source).starts_with(dest)
}
