use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use glide_files::fs::jobs::{Answer, Choice, Op, Progress, Question, Sink, copy_exact, delete, transfer};

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("glide-jobs-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(path, text).expect("write");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[derive(Default)]
struct Script {
    answers: RefCell<Vec<Answer>>,
    asked: RefCell<Vec<Question>>,
    last: RefCell<Progress>,
    cancel_on_progress: Option<&'static AtomicBool>,
    watch_mode: Option<PathBuf>,
    observed_modes: RefCell<Vec<u32>>,
}

impl Script {
    fn answering(answers: &[(Choice, bool)]) -> Self {
        Self {
            answers: RefCell::new(answers.iter().rev().map(|&(choice, for_all)| Answer { choice, for_all }).collect()),
            ..Self::default()
        }
    }
}

impl Sink for Script {
    fn progress(&self, progress: Progress) {
        if let Some(path) = &self.watch_mode
            && let Ok(meta) = std::fs::metadata(path)
        {
            self.observed_modes.borrow_mut().push(meta.permissions().mode() & 0o777);
        }
        let bytes = progress.bytes;
        *self.last.borrow_mut() = progress;
        if let Some(flag) = self.cancel_on_progress
            && bytes > 0
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn ask(&self, question: Question) -> Answer {
        self.asked.borrow_mut().push(question);
        self.answers.borrow_mut().pop().unwrap_or(Answer { choice: Choice::Cancel, for_all: false })
    }
}

fn run(op: Op, sources: &[PathBuf], target: &Path, sink: &Script) -> glide_files::fs::jobs::Report {
    transfer(op, sources, target, sink, &AtomicBool::new(false))
}

#[test]
fn copies_start_private_and_restore_the_source_permissions() {
    let root = scratch("private-output");
    write(&root.join("source.txt"), "content");
    write(&root.join("source-dir/child.txt"), "child");
    std::fs::set_permissions(root.join("source.txt"), std::fs::Permissions::from_mode(0o644)).expect("file mode");
    std::fs::set_permissions(root.join("source-dir"), std::fs::Permissions::from_mode(0o755)).expect("directory mode");
    std::fs::create_dir(root.join("dst")).expect("destination");
    for (name, final_mode) in [("source.txt", 0o644), ("source-dir", 0o755)] {
        let dest = root.join("dst").join(name);
        let sink = Script { watch_mode: Some(dest.clone()), ..Script::default() };
        let report = run(Op::Copy, &[root.join(name)], &root.join("dst"), &sink);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        let initial = sink.observed_modes.borrow().first().copied().expect("mode observed during copy");
        assert_eq!(initial & 0o077, 0, "unfinished copies are inaccessible to group and other users");
        let actual = std::fs::metadata(&dest).expect("copied item").permissions().mode() & 0o777;
        assert_eq!(actual, final_mode, "completed copies restore the source mode");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copy_exact_never_removes_a_destination_it_did_not_create() {
    let root = scratch("copy-exact-existing");
    write(&root.join("source.txt"), "source");
    write(&root.join("existing.txt"), "keep file");
    write(&root.join("source-dir/child.txt"), "source child");
    write(&root.join("existing-dir/keep.txt"), "keep child");
    for (source, dest) in [("source.txt", "existing.txt"), ("source-dir", "existing-dir")] {
        let err = copy_exact(&root.join(source), &root.join(dest)).expect_err("destination already exists");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }
    let err = copy_exact(&root.join("missing"), &root.join("existing.txt")).expect_err("source missing");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(read(&root.join("existing.txt")), "keep file");
    assert_eq!(read(&root.join("existing-dir/keep.txt")), "keep child");
    assert_eq!(read(&root.join("source.txt")), "source");
    assert_eq!(read(&root.join("source-dir/child.txt")), "source child");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copy_exact_removes_its_own_partial_tree_on_failure() {
    let root = scratch("copy-exact-partial");
    write(&root.join("source/child.txt"), "source child");
    let socket = std::os::unix::net::UnixListener::bind(root.join("source/socket")).expect("socket");
    let err = copy_exact(&root.join("source"), &root.join("partial")).expect_err("socket cannot be copied");
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert!(!root.join("partial").exists(), "only this operation's partial tree is removed");
    assert_eq!(read(&root.join("source/child.txt")), "source child");
    drop(socket);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copying_a_tree_keeps_contents_and_modification_times() {
    let root = scratch("tree");
    write(&root.join("src/a.txt"), "alpha");
    write(&root.join("src/deep/b.txt"), "beta");
    std::os::unix::fs::symlink("a.txt", root.join("src/link")).expect("symlink");
    std::fs::create_dir(root.join("dst")).expect("dst");
    let sink = Script::default();
    let report = run(Op::Copy, &[root.join("src")], &root.join("dst"), &sink);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(read(&root.join("dst/src/deep/b.txt")), "beta");
    assert_eq!(std::fs::read_link(root.join("dst/src/link")).expect("link"), PathBuf::from("a.txt"));
    let before = std::fs::metadata(root.join("src/a.txt")).and_then(|m| m.modified()).ok();
    let after = std::fs::metadata(root.join("dst/src/a.txt")).and_then(|m| m.modified()).ok();
    assert_eq!(before, after);
    let last = sink.last.borrow().clone();
    assert_eq!(last.bytes, 9);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_fifo_is_reported_instead_of_blocking_the_copy() {
    let root = scratch("fifo");
    write(&root.join("src/plain.txt"), "ok");
    let fifo = std::ffi::CString::new(root.join("src/pipe").to_string_lossy().as_bytes()).expect("path");
    // SAFETY: `fifo` is a NUL-terminated path string.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::fs::create_dir(root.join("dst")).expect("dst");
    let report = run(Op::Copy, &[root.join("src")], &root.join("dst"), &Script::default());
    assert_eq!(read(&root.join("dst/src/plain.txt")), "ok");
    assert_eq!(report.failures.len(), 1);
    assert!(report.failures[0].path.ends_with("pipe"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copying_a_folder_into_itself_through_a_symlink_is_refused() {
    let root = scratch("loop");
    write(&root.join("src/a.txt"), "a");
    std::os::unix::fs::symlink(root.join("src"), root.join("alias")).expect("symlink");
    let report = run(Op::Copy, &[root.join("src")], &root.join("alias"), &Script::default());
    assert_eq!(report.failures.len(), 1);
    assert!(report.done.is_empty());
    assert!(!root.join("src/src").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_link_to_a_folder_can_be_copied_into_that_folder() {
    let root = scratch("link-in");
    write(&root.join("real/a.txt"), "a");
    std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("symlink");
    let report = run(Op::Copy, &[root.join("link")], &root.join("real"), &Script::default());
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(std::fs::read_link(root.join("real/link")).expect("copied link"), root.join("real"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copying_into_the_same_folder_duplicates_without_asking() {
    let root = scratch("dup");
    write(&root.join("note.txt"), "n");
    let sink = Script::default();
    let report = run(Op::Copy, &[root.join("note.txt")], &root, &sink);
    assert!(sink.asked.borrow().is_empty());
    assert_eq!(report.done[0].1, root.join("note (1).txt"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn conflicts_follow_the_answer_and_for_all_is_remembered() {
    let root = scratch("conflict");
    for name in ["a", "b", "c"] {
        write(&root.join(format!("src/{name}.txt")), "new");
        write(&root.join(format!("dst/{name}.txt")), "old");
    }
    let sources: Vec<PathBuf> = ["a", "b", "c"].iter().map(|name| root.join(format!("src/{name}.txt"))).collect();
    let sink = Script::answering(&[(Choice::Skip, false), (Choice::Replace, true)]);
    let report = run(Op::Copy, &sources, &root.join("dst"), &sink);
    assert_eq!(sink.asked.borrow().len(), 2, "the third conflict reuses the remembered answer");
    assert_eq!(read(&root.join("dst/a.txt")), "old");
    assert_eq!(read(&root.join("dst/b.txt")), "new");
    assert_eq!(read(&root.join("dst/c.txt")), "new");
    assert_eq!(report.done.len(), 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_replace_that_cannot_copy_keeps_the_file_it_would_have_replaced() {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = scratch("replace");
    write(&root.join("src/a.txt"), "new");
    write(&root.join("dst/a.txt"), "old");
    write(&root.join("src/b.txt"), "fresh");
    write(&root.join("dst/b.txt"), "stale");
    std::fs::set_permissions(root.join("src/a.txt"), std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let sources = [root.join("src/a.txt"), root.join("src/b.txt")];
    let sink = Script::answering(&[(Choice::Replace, true)]);
    let report = run(Op::Copy, &sources, &root.join("dst"), &sink);
    assert_eq!(report.failures.len(), 1, "the unreadable source is reported");
    assert_eq!(read(&root.join("dst/a.txt")), "old", "and the file it would have replaced is still there");
    assert_eq!(read(&root.join("dst/b.txt")), "fresh", "a readable one replaces as before");
    let names: Vec<String> = std::fs::read_dir(root.join("dst"))
        .expect("dst")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "no staging file is left behind: {names:?}");
    let _ = std::fs::set_permissions(root.join("src/a.txt"), std::fs::Permissions::from_mode(0o600));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn replacing_an_item_with_itself_or_its_own_folder_is_refused() {
    let root = scratch("self-replace");
    write(&root.join("box/box/inner.txt"), "keep");
    write(&root.join("box/other.txt"), "other");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Copy, &[root.join("box/box")], &root, &sink);
    assert_eq!(report.failures.len(), 1, "a folder can't replace the folder that holds it");
    assert_eq!(read(&root.join("box/box/inner.txt")), "keep");
    assert_eq!(read(&root.join("box/other.txt")), "other");

    write(&root.join("shelf/shelf"), "file");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Move, &[root.join("shelf/shelf")], &root, &sink);
    assert_eq!(report.failures.len(), 1, "nor can a file");
    assert_eq!(read(&root.join("shelf/shelf")), "file");

    write(&root.join("real/doc.txt"), "content");
    std::fs::create_dir(root.join("links")).expect("links");
    std::os::unix::fs::symlink(root.join("real/doc.txt"), root.join("links/doc.txt")).expect("symlink");
    for op in [Op::Copy, Op::Move] {
        let sink = Script::answering(&[(Choice::Replace, false)]);
        let report = run(op, &[root.join("links/doc.txt")], &root.join("real"), &sink);
        assert_eq!(report.failures.len(), 1, "{op:?}: a link can't replace the file it points to");
        assert_eq!(read(&root.join("real/doc.txt")), "content", "{op:?}");
    }

    std::os::unix::fs::symlink(root.join("real"), root.join("alias")).expect("alias");
    write(&root.join("real/sub/deep.txt"), "deep");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Copy, &[root.join("alias/sub")], &root.join("real"), &sink);
    assert_eq!(report.failures.len(), 1, "nor a folder reached through another path");
    assert_eq!(read(&root.join("real/sub/deep.txt")), "deep");

    std::fs::create_dir(root.join("real/empty")).expect("empty");
    let sink = Script::answering(&[(Choice::Merge, false)]);
    let report = run(Op::Move, &[root.join("alias/empty")], &root.join("real"), &sink);
    assert_eq!(report.failures.len(), 1, "an empty folder merged into itself is refused");
    assert!(root.join("real/empty").is_dir(), "and never removed");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_link_in_the_way_is_replaced_even_when_it_points_at_the_source() {
    let root = scratch("replace-link");
    write(&root.join("a/x/link"), "data");
    std::fs::create_dir(root.join("b")).expect("b");
    std::os::unix::fs::symlink(root.join("a/x"), root.join("b/link")).expect("symlink");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Copy, &[root.join("a/x/link")], &root.join("b"), &sink);
    assert!(report.failures.is_empty(), "only the link is removed, never what it points to: {:?}", report.failures);
    assert_eq!(read(&root.join("b/link")), "data");
    assert!(!std::fs::symlink_metadata(root.join("b/link")).expect("b/link").file_type().is_symlink());
    assert_eq!(read(&root.join("a/x/link")), "data");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn keep_both_renames_and_merge_combines_folders() {
    let root = scratch("merge");
    write(&root.join("src/box/one.txt"), "1");
    write(&root.join("src/box/same.txt"), "new");
    write(&root.join("dst/box/two.txt"), "2");
    write(&root.join("dst/box/same.txt"), "old");
    let sink = Script::answering(&[(Choice::Merge, false), (Choice::KeepBoth, false)]);
    let report = run(Op::Copy, &[root.join("src/box")], &root.join("dst"), &sink);
    assert!(sink.asked.borrow()[0].folders);
    assert_eq!(read(&root.join("dst/box/one.txt")), "1");
    assert_eq!(read(&root.join("dst/box/two.txt")), "2");
    assert_eq!(read(&root.join("dst/box/same.txt")), "old");
    assert_eq!(read(&root.join("dst/box/same (1).txt")), "new");
    let mut done = report.done;
    done.sort();
    assert_eq!(
        done,
        vec![
            (root.join("src/box/one.txt"), root.join("dst/box/one.txt")),
            (root.join("src/box/same.txt"), root.join("dst/box/same (1).txt")),
        ],
        "a merge reports what it placed, never the folder that was already there"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cancelling_removes_the_partial_copy_and_moving_removes_the_source() {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    let root = scratch("cancel");
    std::fs::create_dir_all(root.join("dst")).expect("dst");
    std::fs::write(root.join("big.bin"), vec![7_u8; 3 << 20]).expect("big");
    let sink = Script { cancel_on_progress: Some(&CANCEL), ..Script::default() };
    let report = transfer(Op::Copy, &[root.join("big.bin")], &root.join("dst"), &sink, &CANCEL);
    assert!(report.cancelled);
    assert!(!root.join("dst/big.bin").exists(), "no half-written file is left behind");

    write(&root.join("move/me.txt"), "m");
    let sink = Script::default();
    let report = run(Op::Move, &[root.join("move")], &root.join("dst"), &sink);
    assert_eq!(report.done.len(), 1);
    assert!(!root.join("move").exists());
    assert_eq!(read(&root.join("dst/move/me.txt")), "m");
    let last = sink.last.borrow().clone();
    assert_eq!((last.bytes, last.items), (last.total_bytes, last.total_items), "a renamed folder counts in full");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_reports_each_item() {
    let root = scratch("delete");
    write(&root.join("a/x.txt"), "x");
    write(&root.join("b.txt"), "b");
    let sink = Script::default();
    let report = delete(&[root.join("a"), root.join("b.txt"), root.join("missing")], &sink, &AtomicBool::new(false));
    assert_eq!(report.done.len(), 2);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(sink.last.borrow().items, 3);
    let _ = std::fs::remove_dir_all(root);
}

struct Paused {
    until: std::time::Instant,
}

impl Sink for Paused {
    fn progress(&self, _: Progress) {}

    fn ask(&self, _: Question) -> Answer {
        Answer { choice: Choice::Cancel, for_all: false }
    }

    fn paused(&self) -> bool {
        std::time::Instant::now() < self.until
    }
}

#[test]
fn a_paused_job_waits_and_then_finishes() {
    let root = scratch("pause");
    write(&root.join("a.txt"), "a");
    std::fs::create_dir(root.join("dst")).expect("dst");
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let sink = Paused { until: started + std::time::Duration::from_millis(150) };
    let report = transfer(Op::Copy, &[root.join("a.txt")], &root.join("dst"), &sink, &cancel);
    assert!(started.elapsed() >= std::time::Duration::from_millis(150), "the copy held while paused");
    assert_eq!(report.done.len(), 1);
    assert_eq!(read(&root.join("dst/a.txt")), "a");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn progress_names_the_file_being_copied() {
    let root = scratch("current");
    write(&root.join("report.pdf"), "pdf");
    std::fs::create_dir(root.join("dst")).expect("dst");
    let sink = Script::default();
    run(Op::Copy, &[root.join("report.pdf")], &root.join("dst"), &sink);
    assert_eq!(sink.last.borrow().current.as_deref(), Some("report.pdf"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn each_applies_the_step_and_reports_destinations() {
    let root = scratch("each");
    write(&root.join("a.txt"), "a");
    let sink = Script::default();
    let paths = [root.join("a.txt"), root.join("missing")];
    let report = glide_files::fs::jobs::each(&paths, &sink, &AtomicBool::new(false), |path| {
        let dest = path.with_extension("moved");
        std::fs::rename(path, &dest).map(|()| dest)
    });
    assert_eq!(report.done, vec![(root.join("a.txt"), root.join("a.moved"))]);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(sink.last.borrow().items, 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_meter_reports_speed_and_time_left_only_while_running() {
    use glide_files::fs::jobs::Meter;
    let start = std::time::Instant::now();
    let mut meter = Meter::default();
    assert_eq!(meter.rate(), None);
    meter.sample(0, start);
    meter.sample(10_000_000, start + std::time::Duration::from_secs(1));
    let rate = meter.rate().expect("a rate after one window");
    assert!((rate - 10_000_000.0).abs() < 1.0);
    assert_eq!(meter.eta(20_000_000), Some(std::time::Duration::from_secs(2)));
    meter.pause(true);
    assert!(meter.is_paused());
    assert_eq!(meter.rate(), None, "a paused job shows no speed");
}

#[test]
fn a_failed_folder_replace_keeps_the_folder_it_would_have_replaced() {
    let root = scratch("replace-failed");
    write(&root.join("src/box/fine.txt"), "new");
    write(&root.join("src/box/locked.txt"), "secret");
    std::fs::set_permissions(root.join("src/box/locked.txt"), std::fs::Permissions::from_mode(0o000)).expect("lock");
    if std::fs::read(root.join("src/box/locked.txt")).is_ok() {
        let _ = std::fs::remove_dir_all(root);
        return;
    }
    write(&root.join("dst/box/keep.txt"), "old");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Copy, &[root.join("src/box")], &root.join("dst"), &sink);
    assert_eq!(report.failures.len(), 1);
    assert!(report.done.is_empty());
    assert_eq!(read(&root.join("dst/box/keep.txt")), "old", "the original folder survives a failed replace");
    let leftovers: Vec<_> =
        std::fs::read_dir(root.join("dst")).expect("dst").flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers, vec![std::ffi::OsString::from("box")], "no staging folder is left behind");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_folder_replace_swaps_in_the_new_contents() {
    let root = scratch("replace-folder");
    write(&root.join("src/box/new.txt"), "new");
    write(&root.join("dst/box/old.txt"), "old");
    let sink = Script::answering(&[(Choice::Replace, false)]);
    let report = run(Op::Move, &[root.join("src/box")], &root.join("dst"), &sink);
    assert_eq!(report.done.len(), 1);
    assert_eq!(read(&root.join("dst/box/new.txt")), "new");
    assert!(!root.join("dst/box/old.txt").exists());
    assert!(!root.join("src/box").exists());
    let leftovers = std::fs::read_dir(root.join("dst")).expect("dst").count();
    assert_eq!(leftovers, 1, "the replaced folder is gone, not parked beside the new one");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_queue_never_runs_more_than_two_operations_on_one_disk() {
    use glide_files::fs::jobs::admits;
    let (home, stick, nas) = (1, 2, 3);
    assert!(admits(&[], &[home, stick], false));
    assert!(admits(&[&[home, stick]], &[home, stick], false), "a second copy to the same stick starts");
    assert!(!admits(&[&[home, stick], &[home, stick]], &[stick], false), "a third one waits for the stick");
    assert!(admits(&[&[home, stick], &[stick]], &[nas], false), "another disk is free");
    assert!(!admits(&[&[home, stick], &[home]], &[home, nas], false), "every disk it touches must have room");
    assert!(!admits(&[&[nas]], &[home], true), "one at a time waits for anything running");
    assert!(admits(&[], &[home], true));
}

#[test]
fn a_job_is_placed_on_the_disks_of_its_folders() {
    use glide_files::fs::jobs::on_disks;
    let points = [PathBuf::from("/"), PathBuf::from("/home"), PathBuf::from("/run/media/f/KINGSTON")];
    let disk = |path: &str| on_disks(&points, &[], Some(Path::new(path)))[0];
    let (root, home_disk, stick_disk) = (disk("/"), disk("/home"), disk("/run/media/f/KINGSTON"));
    let home = PathBuf::from("/home/f/Документи");
    let found = on_disks(&points, &[home.join("a.txt"), home.join("b.txt")], Some(&home));
    assert_eq!(found, [home_disk], "files beside each other and their target share one disk");
    let stick = PathBuf::from("/run/media/f/KINGSTON/Фото");
    let mut both = vec![home_disk, stick_disk];
    both.sort_unstable();
    assert_eq!(on_disks(&points, &[home.join("a.txt")], Some(&stick)), both, "a copy to the stick uses both");
    assert_eq!(on_disks(&points, &[PathBuf::from("/srv/x")], None), [root], "the deepest mount point wins");
    assert_eq!(on_disks(&points, &[PathBuf::from("/home2/x")], None), [root], "a name prefix is not a mount");
    let unplugged = [PathBuf::from("/"), PathBuf::from("/home"), PathBuf::from("/run/media/f/KINGSTON")]
        .into_iter()
        .filter(|point| point != Path::new("/home"))
        .collect::<Vec<_>>();
    assert_eq!(
        on_disks(&unplugged, &[], Some(&stick)),
        [stick_disk],
        "a disk keeps its key when another one is unmounted"
    );
}

#[test]
fn a_move_on_one_disk_counts_items_without_walking_them() {
    let root = scratch("same-disk");
    for index in 0..20 {
        write(&root.join(format!("album/{index}.txt")), "content");
    }
    std::fs::create_dir(root.join("dst")).expect("dst");
    let sink = Script::default();
    let report = run(Op::Move, &[root.join("album")], &root.join("dst"), &sink);
    assert_eq!(report.done.len(), 1);
    let last = sink.last.borrow().clone();
    assert_eq!((last.items, last.total_items, last.total_bytes), (1, 1, 0));

    write(&root.join("album/new.txt"), "new");
    write(&root.join("album/0.txt"), "other");
    let sink = Script::answering(&[(Choice::Merge, false), (Choice::Skip, false)]);
    let report = run(Op::Move, &[root.join("album")], &root.join("dst"), &sink);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(read(&root.join("dst/album/new.txt")), "new");
    assert_eq!(
        (read(&root.join("dst/album/0.txt")).as_str(), read(&root.join("album/0.txt")).as_str()),
        ("content", "other")
    );
    let last = sink.last.borrow().clone();
    assert_eq!((last.items, last.total_items), (3, 3), "a merged folder and both files in it");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_folder_moved_to_another_disk_arrives_whole_before_the_original_goes() {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &str| std::fs::metadata(path).map(|meta| meta.dev()).ok();
    if device("/dev/shm").is_none() || device("/dev/shm") == device("/var/tmp") {
        return;
    }
    let name = format!("glide-cross-{}", std::process::id());
    let (from, to) = (Path::new("/dev/shm").join(&name), Path::new("/var/tmp").join(&name));
    let _ = (std::fs::remove_dir_all(&from), std::fs::remove_dir_all(&to));
    write(&from.join("album/deep/a.txt"), "alpha");
    std::fs::write(from.join("album/big.bin"), vec![7_u8; 5 << 20]).expect("big");
    write(&from.join("note.txt"), "note");
    std::fs::create_dir_all(&to).expect("target");
    let sink = Script::default();
    let report = run(Op::Move, &[from.join("album"), from.join("note.txt")], &to, &sink);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.done.len(), 2);
    assert_eq!(read(&to.join("album/deep/a.txt")), "alpha");
    assert_eq!(std::fs::metadata(to.join("album/big.bin")).expect("big").len(), 5 << 20);
    assert_eq!(read(&to.join("note.txt")), "note");
    assert!(!from.join("album").exists() && !from.join("note.txt").exists());
    let last = sink.last.borrow().clone();
    assert_eq!((last.bytes, last.items), (last.total_bytes, last.total_items));

    write(&from.join("broken/a.txt"), "keep me");
    let socket = std::os::unix::net::UnixListener::bind(from.join("broken/socket")).expect("socket");
    let report = run(Op::Move, &[from.join("broken")], &to, &Script::default());
    assert_eq!(report.failures.len(), 1);
    assert_eq!(read(&from.join("broken/a.txt")), "keep me", "a folder that cannot be copied whole stays");
    assert!(!to.join("broken").exists(), "and leaves no half copy");
    drop(socket);
    let _ = (std::fs::remove_dir_all(from), std::fs::remove_dir_all(to));
}

#[derive(Default)]
struct Counted(RefCell<Vec<Progress>>);

impl Sink for Counted {
    fn progress(&self, progress: Progress) {
        self.0.borrow_mut().push(progress);
    }

    fn ask(&self, _: Question) -> Answer {
        Answer { choice: Choice::Cancel, for_all: false }
    }
}

#[test]
fn a_large_selection_is_not_reported_file_by_file() {
    let paths: Vec<PathBuf> = (0..5000).map(|index| PathBuf::from(format!("/nowhere/{index}"))).collect();
    let started = std::time::Instant::now();
    let sink = Counted::default();
    glide_files::fs::jobs::each(&paths, &sink, &AtomicBool::new(false), |path| Ok(path.to_path_buf()));
    let reports = sink.0.into_inner();
    assert!(reports.len() <= 3 + started.elapsed().as_millis() as usize / 200, "{} reports", reports.len());
    assert_eq!(reports.first().map(|first| (first.items, first.total_items)), Some((0, 5000)));
    assert_eq!(reports.last().map(|last| last.items), Some(5000));

    let sink = Counted::default();
    glide_files::fs::jobs::each(&paths[..3], &sink, &AtomicBool::new(false), |path| Ok(path.to_path_buf()));
    let names: Vec<_> = sink.0.into_inner().into_iter().filter_map(|report| report.current).collect();
    assert!(["0", "1", "2"].iter().all(|name| names.iter().any(|told| told == name)), "a few items are all named");
}
