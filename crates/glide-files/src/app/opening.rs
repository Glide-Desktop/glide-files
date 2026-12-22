use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;

use super::jobs::by_parent;
use super::{App, Dialog, Message, Modal, Outcome, blocking, file_name, run};
use crate::fs::archive;
use crate::fs::jobs::Op;
use crate::fs::run::{self, Runnable};
use crate::fs::{Extensions, Offer, Run, Target, open_in_terminal, open_with_default};
use crate::i18n::{self, Key, Lang};

const OPEN_LIMIT: usize = 20;
const OPEN_WITH_LIMIT: usize = 6;
pub(super) const SNIFF_LIMIT: usize = 16;

impl App {
    pub(super) fn keep_app_listed(&mut self, query: &str) {
        let Some(Modal { dialog: Dialog::OpenWith { targets, chosen, .. }, .. }) = &self.modal else {
            return;
        };
        let (matching, others) = self.open_with_apps(targets, query);
        if matching.iter().chain(&others).any(|app| &app.id == chosen) {
            return;
        }
        let first = matching.first().or_else(|| others.first()).map_or_else(String::new, |app| app.id.clone());
        if let Some(Modal { dialog: Dialog::OpenWith { chosen, .. }, .. }) = &mut self.modal {
            *chosen = first;
        }
    }

    pub(super) fn extensions_loaded(&mut self, extensions: Arc<Extensions>) -> Task<Message> {
        self.extensions = extensions;
        if self.chooser.as_ref().is_some_and(|chooser| chooser.active_filter().is_some()) {
            return Task::batch([self.reload(), self.request_thumbs()]);
        }
        self.request_thumbs()
    }

    pub(super) fn open_terminal_here(&self) -> Task<Message> {
        let dir = self
            .primary()
            .filter(|path| self.selection.len() == 1 && path.is_dir())
            .unwrap_or_else(|| self.current.clone());
        terminal(dir, self.lang)
    }

    pub(super) fn ask_open_with(&mut self) -> Task<Message> {
        self.menu = None;
        let targets = self.targets();
        if targets.is_empty() {
            return Task::none();
        }
        let mime = targets.first().map(|t| t.mime.clone()).filter(|m| targets.iter().all(|t| &t.mime == m));
        let (matching, others) = self.open_with_apps(&targets, "");
        let chosen = matching.first().or_else(|| others.first()).map_or_else(String::new, |app| app.id.clone());
        self.prompt(Dialog::OpenWith { targets, mime, chosen, always: false }, String::new(), None)
    }

    pub(super) fn open_selection(&mut self) -> Task<Message> {
        if self.chooser.is_some() {
            let selected = self.selected();
            if let [folder] = selected.as_slice()
                && folder.is_dir()
                && !self.chooser.as_ref().is_some_and(crate::chooser::State::picks_folders)
            {
                return self.navigate(folder.clone());
            }
            return self.chooser_accept();
        }
        let selected = self.selected();
        match selected.as_slice() {
            [] => Task::none(),
            [single] if single.is_dir() => self.navigate(single.clone()),
            _ => self.open_files(selected.into_iter().filter(|p| !p.is_dir()).collect()),
        }
    }

    pub(super) fn open_files(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let lang = self.lang;
        let mut groups: Vec<(Option<Run>, Vec<Target>)> = Vec::new();
        let mut unpacked: Vec<PathBuf> = Vec::new();
        let mut started: Vec<Task<Message>> = Vec::new();
        for path in paths.into_iter().take(OPEN_LIMIT) {
            let target = self.extensions.target(&path, false);
            let app = self.extensions.apps_for(std::slice::from_ref(&target)).first().map(|app| app.run());
            if app.is_none() && archive::available() && archive::is_archive(&path) && !self.in_trash() {
                unpacked.push(path);
                continue;
            }
            let program = run::probe(&path).filter(|found| match found.kind {
                run::Kind::Program => true,
                run::Kind::Launcher => found.allowed || app.is_none(),
                run::Kind::Script => false,
            });
            if let Some(runnable) = program.filter(|_| !self.in_trash()) {
                started.push(self.start_runnable(path, runnable, false));
                continue;
            }
            match groups.iter_mut().find(|(run, _)| run.is_some() && *run == app) {
                Some((_, targets)) => targets.push(target),
                None => groups.push((app, vec![target])),
            }
        }
        let cwd = self.current.clone();
        let mut tasks: Vec<Task<Message>> = by_parent(unpacked, &cwd)
            .into_iter()
            .map(|(dir, archives)| self.spawn_job(Op::Extract, archives, dir, false))
            .collect();
        tasks.extend(started);
        tasks.extend(groups.into_iter().map(|(app, targets)| {
            let cwd = cwd.clone();
            run(move || {
                let opened = match app {
                    Some(run) => run.launch(&targets, &cwd),
                    None => open_with_default(&targets[0].path),
                };
                Outcome {
                    text: opened
                        .err()
                        .map(|_| format!("{} «{}»", Key::CantOpen.text(lang), file_name(&targets[0].path))),
                    ..Outcome::default()
                }
            })
        }));
        Task::batch(tasks)
    }

    pub(super) fn targets(&self) -> Vec<Target> {
        let sniff = self.selection.len() <= SNIFF_LIMIT;
        self.selected_entries()
            .map(|entry| {
                if sniff {
                    self.extensions.target(&entry.path, entry.is_dir)
                } else {
                    self.extensions.target_named(&entry.path, entry.is_dir)
                }
            })
            .collect()
    }

    pub(super) fn open_with_offers(&self, targets: &[Target]) -> Vec<Offer> {
        let folders = targets.iter().any(|target| target.mime == crate::fs::mime::DIRECTORY);
        let mut apps = self.extensions.listed_apps_for(targets);
        if apps.is_empty() && !folders {
            let text_target = Target { path: PathBuf::new(), mime: String::from("text/plain") };
            apps = self.extensions.listed_apps_for(&[text_target]);
        }
        if apps.is_empty() {
            apps = self.extensions.all_listed_apps();
        }
        apps.iter()
            .take(OPEN_WITH_LIMIT)
            .map(|app| Offer { label: app.name.clone(), group: None, run: app.run() })
            .collect()
    }

    pub(super) fn run_action(&mut self, offer: Offer) -> Task<Message> {
        if let Run::SetDefault { mime, app } = &offer.run {
            let targets = self.targets();
            return self.apply_default_and_open(Some(mime.clone()), app, targets);
        }
        let targets = self.targets();
        let cwd = self.current.clone();
        let lang = self.lang;
        run(move || Outcome {
            text: offer
                .run
                .launch(&targets, &cwd)
                .err()
                .map(|_| format!("{} «{}»", Key::CantRun.text(lang), offer.label)),
            ..Outcome::default()
        })
    }

    pub(super) fn apply_default_and_open(
        &mut self, mime: Option<String>, app_id: &str, targets: Vec<Target>,
    ) -> Task<Message> {
        let app = self.extensions.apps.iter().find(|app| app.id == app_id).cloned();
        if let Some(mime) = &mime {
            Arc::make_mut(&mut self.extensions).set_default(mime, app_id);
        }
        let cwd = self.current.clone();
        let lang = self.lang;
        let app_id_owned = app_id.to_string();
        let is_default = mime.is_some();
        let task = run(move || {
            let mut text = None;
            if let Some(mime) = &mime
                && let Err(err) = crate::fs::actions::set_default_app(mime, &app_id_owned)
            {
                text = Some(i18n::io_error(&err, lang));
            }
            if let Some(app) = &app
                && !targets.is_empty()
                && let Err(_) = app.run().launch(&targets, &cwd)
            {
                text.get_or_insert_with(|| format!("{} «{}»", Key::CantRun.text(lang), app.name));
            }
            Outcome { text, ..Outcome::default() }
        });
        if is_default { task.chain(Task::done(Message::ReloadExtensions)) } else { task }
    }

    #[must_use]
    pub(crate) fn open_with_apps<'a>(
        &'a self, targets: &[Target], query: &str,
    ) -> (Vec<&'a crate::fs::DesktopApp>, Vec<&'a crate::fs::DesktopApp>) {
        let matching = self.extensions.listed_apps_for(targets);
        let mut seen = HashSet::new();
        for app in &matching {
            seen.insert(app.exec.as_str());
        }
        let all = self.extensions.all_listed_apps();
        let query = query.trim().to_lowercase();
        let filter = |app: &&crate::fs::DesktopApp| {
            if query.is_empty() {
                true
            } else {
                app.name.to_lowercase().contains(&query)
                    || app.id.to_lowercase().contains(&query)
                    || app.exec.to_lowercase().contains(&query)
            }
        };
        let matching_filtered: Vec<_> = matching.into_iter().filter(filter).collect();
        let other_filtered: Vec<_> =
            all.into_iter().filter(|app| !seen.contains(app.exec.as_str())).filter(filter).collect();
        (matching_filtered, other_filtered)
    }

    pub(super) fn load_extensions(&mut self) -> Task<Message> {
        self.extensions_stamp = self.roots.stamp();
        let roots = self.roots.clone();
        let lang = self.lang;
        Task::perform(blocking(move || Extensions::load(&roots, lang)), |loaded| {
            Message::ExtensionsLoaded(Arc::new(loaded.unwrap_or_default()))
        })
    }

    pub(super) fn run_selected(&mut self, terminal: bool) -> Task<Message> {
        let picked: Vec<PathBuf> =
            self.selected_entries().filter(|entry| !entry.is_dir).map(|entry| entry.path.clone()).take(2).collect();
        let Ok([path]) = <[PathBuf; 1]>::try_from(picked) else {
            return Task::none();
        };
        match run::probe(&path) {
            Some(runnable) => self.start_runnable(path, runnable, terminal),
            None => Task::none(),
        }
    }

    fn start_runnable(&mut self, path: PathBuf, runnable: Runnable, terminal: bool) -> Task<Message> {
        let terminal = terminal && runnable.runs_in_terminal();
        if runnable.needs_permission() {
            return self.prompt(Dialog::AllowRun { path, terminal }, String::new(), None);
        }
        self.launch_runnable(path, runnable, terminal)
    }

    pub(super) fn allow_and_run(&mut self, path: PathBuf, terminal: bool) -> Task<Message> {
        if let Err(err) = run::allow(&path) {
            return self.notify(i18n::io_error(&err, self.lang), None);
        }
        let refresh = self.refresh_listing();
        match run::probe(&path) {
            Some(runnable) => Task::batch([refresh, self.launch_runnable(path, runnable, terminal)]),
            None => refresh,
        }
    }

    fn launch_runnable(&self, path: PathBuf, runnable: Runnable, terminal: bool) -> Task<Message> {
        let lang = self.lang;
        run(move || Outcome {
            text: run::run(&path, &runnable, terminal, Key::RunEnded.text(lang))
                .err()
                .map(|_| format!("{} «{}»", Key::CantRun.text(lang), file_name(&path))),
            ..Outcome::default()
        })
    }
}

pub(super) fn new_window(target: PathBuf, token: Option<String>, lang: Lang) -> Task<Message> {
    run(move || Outcome {
        text: crate::fs::open_window(&target, token).err().map(|_| Key::NoNewWindow.text(lang).to_string()),
        ..Outcome::default()
    })
}

pub(super) fn terminal(dir: PathBuf, lang: Lang) -> Task<Message> {
    run(move || Outcome {
        text: open_in_terminal(&dir).err().map(|_| Key::NoTerminal.text(lang).to_string()),
        ..Outcome::default()
    })
}
