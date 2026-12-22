use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

use iced::Task;
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};

use super::{App, Dialog, JOB_CARDS, Message, Modal, Outcome, Undo, file_name, quit};
use crate::fs::jobs::{Answer, Choice, Meter, Op, Progress, Question, Report, Sink};
use crate::fs::{ClipboardAction, FileClipboard};
use crate::i18n::{self, Key, Lang};

#[derive(Debug, Clone, PartialEq)]
pub enum JobEvent {
    Progress(Progress),
    Ask(Question),
    Done(Box<Report>),
}

#[derive(Debug)]
pub struct Job {
    pub id: u64,
    pub op: Op,
    pub progress: Progress,
    target: PathBuf,
    clipboard: Option<FileClipboard>,
    cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub meter: Meter,
    pub launch: Option<Launch>,
    pub devices: Vec<u64>,
    pub sources: usize,
    pub label: String,
    pub(super) answers: mpsc::Sender<Answer>,
    pub(super) question: Option<Question>,
}

impl Job {
    #[must_use]
    pub const fn target(&self) -> &PathBuf {
        &self.target
    }

    fn set_paused(&mut self, paused: bool) {
        self.pause.store(paused, Ordering::Relaxed);
        self.meter.pause(paused);
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.question = None;
        let _ = self.answers.send(Answer { choice: Choice::Cancel, for_all: false });
    }
}

pub struct Launch(Box<dyn FnOnce() -> bool + Send>);

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Launch")
    }
}

struct ChannelSink {
    events: UnboundedSender<JobEvent>,
    answers: mpsc::Receiver<Answer>,
    pause: Arc<AtomicBool>,
}

impl Sink for ChannelSink {
    fn progress(&self, progress: Progress) {
        let _ = self.events.unbounded_send(JobEvent::Progress(progress));
    }

    fn paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    fn ask(&self, question: Question) -> Answer {
        let _ = self.events.unbounded_send(JobEvent::Ask(question));
        self.answers.recv().unwrap_or(Answer { choice: Choice::Cancel, for_all: false })
    }
}

impl App {
    pub(super) fn job_mut(&mut self, id: u64) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|job| job.id == id)
    }

    pub(super) fn stop_jobs(&mut self) {
        self.jobs.retain(|job| job.launch.is_none());
        self.jobs.iter_mut().for_each(Job::stop);
        self.sync_dock();
    }

    pub(super) fn duplicate(&mut self) -> Task<Message> {
        let groups = by_parent(self.selected(), &self.current);
        let jobs: Vec<Task<Message>> =
            groups.into_iter().map(|(dir, paths)| self.spawn_job(Op::Copy, paths, dir, false)).collect();
        Task::batch(jobs)
    }

    pub(super) fn toggle_queue(&mut self) {
        self.queue = !self.queue;
        self.save_prefs();
        self.start_queued();
    }

    pub(super) fn cancel_job(&mut self, id: u64) {
        if let Some(index) = self.jobs.iter().position(|job| job.id == id && job.launch.is_some()) {
            self.jobs.remove(index);
            self.sync_dock();
        } else if let Some(job) = self.job_mut(id) {
            job.stop();
        }
    }

    pub(super) fn toggle_pause(&mut self, id: u64) {
        if let Some(job) = self.job_mut(id) {
            let paused = !job.pause.load(Ordering::Relaxed);
            job.set_paused(paused);
        }
    }

    pub(super) fn toggle_pause_all(&mut self) {
        let paused = !self.all_paused();
        for job in self.jobs.iter_mut().filter(|job| job.launch.is_none()) {
            job.set_paused(paused);
        }
    }

    pub(super) fn start_now(&mut self, id: u64) {
        if let Some(index) = self.jobs.iter().position(|job| job.id == id && job.launch.is_some()) {
            self.launch_job(index);
        }
    }

    #[must_use]
    pub fn all_paused(&self) -> bool {
        let mut running = self.jobs.iter().filter(|job| job.launch.is_none()).peekable();
        running.peek().is_some() && running.all(|job| job.meter.is_paused())
    }

    #[must_use]
    pub fn operations_shown(&self) -> bool {
        self.operations && self.jobs.len() > JOB_CARDS
    }

    fn admitted(&self, wanted: &[u64]) -> bool {
        let running: Vec<&[u64]> =
            self.jobs.iter().filter(|job| job.launch.is_none()).map(|job| job.devices.as_slice()).collect();
        crate::fs::jobs::admits(&running, wanted, self.queue)
    }

    fn start_queued(&mut self) {
        let mut index = 0;
        while index < self.jobs.len() {
            let waiting = self.jobs[index].launch.is_some();
            if !waiting || !self.admitted(&self.jobs[index].devices) {
                index += 1;
                continue;
            }
            if !self.launch_job(index) {
                continue;
            }
            index += 1;
        }
    }

    fn launch_job(&mut self, index: usize) -> bool {
        let started = self.jobs[index].launch.take().is_some_and(|launch| (launch.0)());
        if !started {
            self.jobs.remove(index);
        }
        started
    }

    pub(super) fn spawn_job(
        &mut self, op: Op, sources: Vec<PathBuf>, target: PathBuf, from_clipboard: bool,
    ) -> Task<Message> {
        if self.quit_requested.is_some() {
            return Task::none();
        }
        self.next_job += 1;
        let id = self.next_job;
        let clipboard = self
            .clipboard
            .as_ref()
            .filter(|clipboard| {
                from_clipboard
                    && op == Op::Move
                    && clipboard.action == ClipboardAction::Cut
                    && clipboard.paths == sources
            })
            .cloned();
        let (cancel, pause) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (answers, inbox) = mpsc::channel();
        let (events, stream) = unbounded();
        let (flag, dir, trash) = (Arc::clone(&cancel), target.clone(), self.trash.clone());
        let held = Arc::clone(&pause);
        let label = job_label(op, &sources, self.lang);
        let count = sources.len();
        let devices = crate::fs::jobs::devices(&sources, op.places().then_some(target.as_path()));
        let start = move || {
            std::thread::Builder::new()
                .name(String::from("glide-files-job"))
                .spawn(move || {
                    let sink = ChannelSink { events: events.clone(), answers: inbox, pause: held };
                    let report = match op {
                        Op::Delete => crate::fs::jobs::delete(&sources, &sink, &flag),
                        Op::Trash => crate::fs::jobs::each(&sources, &sink, &flag, |path| trash.put(path)),
                        Op::Copy | Op::Move => crate::fs::jobs::transfer(op, &sources, &dir, &sink, &flag),
                        Op::Extract => crate::fs::archive::extract(&sources, &dir, &sink, &flag),
                        Op::Compress(format) => crate::fs::archive::compress(&sources, &dir, format, &sink, &flag),
                    };
                    let _ = events.unbounded_send(JobEvent::Done(Box::new(report)));
                })
                .is_ok()
        };
        let launch = if !self.admitted(&devices) {
            Some(Launch(Box::new(start)))
        } else if start() {
            None
        } else {
            return Task::none();
        };
        self.jobs.push(Job {
            launch,
            devices,
            sources: count,
            label,
            id,
            op,
            progress: Progress::default(),
            target,
            clipboard,
            cancel,
            pause,
            meter: Meter::default(),
            answers,
            question: None,
        });
        self.sync_dock();
        Task::run(stream, move |event| Message::Job(id, event))
    }

    pub(super) fn on_job(&mut self, id: u64, event: JobEvent) -> Task<Message> {
        match event {
            JobEvent::Progress(progress) => {
                if let Some(job) = self.job_mut(id) {
                    job.meter.sample(progress.bytes, Instant::now());
                    job.progress = progress;
                }
                self.sync_dock();
                Task::none()
            }
            JobEvent::Ask(question) => {
                if let Some(job) = self.job_mut(id) {
                    job.question = Some(question);
                }
                self.surface_question();
                Task::none()
            }
            JobEvent::Done(report) => {
                let Some(index) = self.jobs.iter().position(|job| job.id == id) else {
                    return Task::none();
                };
                let job = self.jobs.remove(index);
                if self.quit_requested.is_some() {
                    return if self.jobs.is_empty() { quit() } else { Task::none() };
                }
                self.start_queued();
                self.operations &= self.jobs.len() > JOB_CARDS;
                self.sync_dock();
                if matches!(&self.modal, Some(Modal { dialog: Dialog::Conflict { job, .. }, .. }) if *job == id) {
                    self.modal = None;
                    self.surface_question();
                }
                self.job_finished(&job, &report)
            }
        }
    }

    fn job_finished(&mut self, job: &Job, report: &Report) -> Task<Message> {
        let lang = self.lang;
        if job.op == Op::Delete {
            for (path, _) in &report.done {
                self.trash.forget(path);
            }
        }
        let count = report.done.len();
        let text = if let Some(first) = report.failures.first() {
            let name = file_name(&first.path);
            let more = report.failures.len() - 1;
            let text = format!("«{name}»: {}", i18n::io_error(&first.error(), lang));
            Some(if more > 0 { format!("{text} (+{more})") } else { text })
        } else if report.cancelled {
            Some(Key::OperationCancelled.text(lang).to_string())
        } else if count > 0 {
            let key = match job.op {
                Op::Copy => Key::Copied,
                Op::Move => Key::Moved,
                Op::Delete => Key::Deleted,
                Op::Trash => Key::MovedToTrash,
                Op::Extract => Key::Extracted,
                Op::Compress(_) => Key::Compressed,
            };
            Some(format!("{}: {}", key.text(lang), i18n::items(count, lang)))
        } else {
            None
        };
        let dests: Vec<PathBuf> = report.done.iter().map(|(_, dest)| dest.clone()).collect();
        let undo = match job.op {
            _ if report.done.is_empty() => None,
            Op::Copy | Op::Extract | Op::Compress(_) => Some(Undo::TrashCopies(dests.clone())),
            Op::Move => Some(Undo::MoveBack(report.done.clone())),
            Op::Trash => Some(Undo::Restore(dests.clone())),
            Op::Delete => None,
        };
        let select = if job.op.places() { dests } else { Vec::new() };
        self.finish(Outcome {
            text,
            select,
            undo,
            clear_clipboard: !report.cancelled
                && report.failures.is_empty()
                && job.clipboard.as_ref().is_some_and(|clipboard| self.clipboard.as_ref() == Some(clipboard)),
        })
    }

    pub(super) fn surface_question(&mut self) {
        if self.modal.is_some() {
            return;
        }
        let Some((job, question)) =
            self.jobs.iter().find_map(|job| job.question.clone().map(|question| (job.id, question)))
        else {
            return;
        };
        self.menu = None;
        self.modal = Some(Modal {
            dialog: Dialog::Conflict { job, question, for_all: false },
            input: String::new(),
            shown: false,
            error: None,
            focus: None,
        });
    }

    fn sync_dock(&self) {
        let (done, total) = self.jobs.iter().fold((0.0, 0.0), |(done, total), job| {
            let weight = job.progress.total_bytes.max(1) as f64;
            (done + f64::from(job.progress.fraction()) * weight, total + weight)
        });
        crate::launcher::report((!self.jobs.is_empty()).then(|| if total > 0.0 { done / total } else { 0.0 }));
    }
}

fn job_label(op: Op, sources: &[PathBuf], lang: Lang) -> String {
    let what = match sources {
        [one] => format!("«{}»", file_name(one)),
        many => i18n::items_of(many.len(), lang),
    };
    let verb = match op {
        Op::Copy => Key::Copying,
        Op::Move => Key::Moving,
        Op::Delete => Key::Deleting,
        Op::Trash => Key::TrashingWhat,
        Op::Extract => Key::Extracting,
        Op::Compress(_) => Key::Compressing,
    };
    format!("{} {what}", verb.text(lang))
}

pub(super) fn by_parent(paths: Vec<PathBuf>, fallback: &Path) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in paths {
        let parent = path.parent().map_or_else(|| fallback.to_path_buf(), Path::to_path_buf);
        match groups.iter_mut().find(|(dir, _)| *dir == parent) {
            Some((_, paths)) => paths.push(path),
            None => groups.push((parent, vec![path])),
        }
    }
    groups
}
