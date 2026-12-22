mod archivers;
mod desktop;
mod ini;
mod launch;
mod service_menus;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::mime::{MimeDb, OCTET_STREAM};
use crate::i18n::Lang;

use archivers::archivers;
pub use desktop::{Associations, DesktopApp, exec_line, with_default};
use desktop::{desktop_apps, desktop_files, mimeapps_files};
pub(crate) use desktop::{launch_desktop_file, set_default_app};
pub use launch::{Codes, Run};
pub use service_menus::Action;
use service_menus::{file_manager_action, service_menu};

const SERVICE_MENU_DIRS: [&str; 3] = ["kio/servicemenus", "kservices5/ServiceMenus", "kservices6/ServiceMenus"];
const FILE_MANAGER_ACTIONS: &str = "file-manager/actions";
const TAP_DIRS: [&str; 4] = [
    "/usr/lib/xfce4/thunar-archive-plugin",
    "/usr/libexec/thunar-archive-plugin",
    "/usr/lib64/xfce4/thunar-archive-plugin",
    "/usr/lib/x86_64-linux-gnu/xfce4/thunar-archive-plugin",
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Roots {
    pub data: Vec<PathBuf>,
    pub taps: Vec<PathBuf>,
}

impl Roots {
    #[must_use]
    pub fn system() -> Self {
        Self { data: glide_config::data_dirs(), taps: TAP_DIRS.iter().map(PathBuf::from).collect() }
    }

    #[must_use]
    pub fn stamp(&self) -> Vec<Option<SystemTime>> {
        let watched = SERVICE_MENU_DIRS.into_iter().chain([FILE_MANAGER_ACTIONS, "applications", "mime"]);
        self.data
            .iter()
            .flat_map(|dir| watched.clone().map(move |sub| dir.join(sub)))
            .chain(self.taps.iter().cloned())
            .chain(mimeapps_files(self))
            .map(|dir| std::fs::metadata(dir).and_then(|meta| meta.modified()).ok())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub label: String,
    pub group: Option<String>,
    pub run: Run,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub mime: String,
}

impl Target {
    fn name(&self) -> String {
        self.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extensions {
    pub mime: MimeDb,
    pub actions: Vec<Action>,
    pub apps: Vec<DesktopApp>,
    pub associations: Associations,
    pub thumbnailers: std::sync::Arc<Vec<super::thumbs::Thumbnailer>>,
}

impl Extensions {
    #[must_use]
    pub fn load(roots: &Roots, lang: Lang) -> Self {
        let mut actions = archivers(roots, lang);
        let mut seen = HashSet::new();
        for dir in &roots.data {
            for sub in SERVICE_MENU_DIRS {
                for file in desktop_files(&dir.join(sub), "desktop", 3) {
                    if seen.insert(file.file_name().map(ToOwned::to_owned)) {
                        actions.extend(service_menu(&file, lang));
                    }
                }
            }
            for file in desktop_files(&dir.join(FILE_MANAGER_ACTIONS), "desktop", 1) {
                if seen.insert(file.file_name().map(ToOwned::to_owned)) {
                    actions.extend(file_manager_action(&file, lang));
                }
            }
        }
        let mut associations = Associations::default();
        for file in mimeapps_files(roots) {
            if let Ok(text) = std::fs::read_to_string(file) {
                associations.merge_file(&text);
            }
        }
        Self {
            mime: MimeDb::load(&roots.data),
            actions,
            apps: desktop_apps(roots, lang),
            thumbnailers: std::sync::Arc::new(super::thumbs::load_thumbnailers(&roots.data)),
            associations,
        }
    }

    fn association_lineage(&self, mime: &str) -> Vec<String> {
        let canonical = self.mime.canonical(mime);
        self.mime
            .lineage(canonical)
            .into_iter()
            .filter(|ancestor| canonical == OCTET_STREAM || ancestor != OCTET_STREAM)
            .collect()
    }

    fn app_handles(&self, app: &DesktopApp, mime: &str) -> bool {
        let lineage = self.association_lineage(mime);
        if self.removes(mime, &app.id) {
            return false;
        }
        let in_associations = lineage.iter().any(|m| {
            self.associations.defaults.get(m).is_some_and(|list| list.contains(&app.id))
                || self.associations.added.get(m).is_some_and(|list| list.contains(&app.id))
        });
        if in_associations {
            return true;
        }
        let canonical = self.mime.canonical(mime);
        app.mimes.iter().any(|declared| {
            let declared_canonical = self.mime.canonical(declared);
            if declared_canonical == OCTET_STREAM && canonical != OCTET_STREAM {
                return false;
            }
            self.mime.is_a(mime, declared)
        })
    }

    #[must_use]
    pub fn apps_for(&self, targets: &[Target]) -> Vec<&DesktopApp> {
        let Some(first) = targets.first() else {
            return Vec::new();
        };
        let lineage = self.association_lineage(&first.mime);
        let by_id = |id: &String| self.apps.iter().find(|app| &app.id == id);
        let mut ranked: Vec<&DesktopApp> = Vec::new();
        for mime in &lineage {
            let listed = [&self.associations.defaults, &self.associations.added]
                .into_iter()
                .filter_map(|map| map.get(mime))
                .flatten()
                .filter_map(by_id);
            let declared =
                self.apps.iter().filter(|app| app.mimes.iter().any(|declared| self.mime.canonical(declared) == mime));
            for app in listed.chain(declared) {
                if !ranked.iter().any(|known| known.id == app.id) {
                    ranked.push(app);
                }
            }
        }
        ranked.retain(|app| targets.iter().all(|target| self.app_handles(app, &target.mime)));
        ranked
    }

    #[must_use]
    pub fn listed_apps_for(&self, targets: &[Target]) -> Vec<&DesktopApp> {
        let mut seen = HashSet::new();
        self.apps_for(targets).into_iter().filter(|app| app.listed && seen.insert(app.exec.as_str())).collect()
    }

    #[must_use]
    pub fn all_listed_apps(&self) -> Vec<&DesktopApp> {
        let mut seen = HashSet::new();
        let mut apps: Vec<&DesktopApp> =
            self.apps.iter().filter(|app| app.listed && seen.insert(app.exec.as_str())).collect();
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        apps
    }

    #[must_use]
    pub fn default_app(&self, mime: &str) -> Option<&str> {
        let lineage = self.association_lineage(mime);
        lineage.iter().find_map(|ancestor| {
            self.associations
                .defaults
                .get(ancestor)
                .and_then(|ids| {
                    ids.iter().find(|id| !self.removes(mime, id) && self.apps.iter().any(|app| &app.id == *id))
                })
                .map(String::as_str)
        })
    }

    fn removes(&self, mime: &str, app: &str) -> bool {
        self.associations.removed.get(self.mime.canonical(mime)).is_some_and(|ids| ids.iter().any(|id| id == app))
    }

    pub fn set_default(&mut self, mime: &str, app: &str) {
        let list = self.associations.defaults.entry(mime.to_string()).or_default();
        list.retain(|existing| existing != app);
        list.insert(0, app.to_string());
        if let Some(removed) = self.associations.removed.get_mut(mime) {
            removed.retain(|existing| existing != app);
        }
    }

    #[must_use]
    pub fn target(&self, path: &Path, is_dir: bool) -> Target {
        Target { path: path.to_path_buf(), mime: self.mime.of(path, is_dir) }
    }

    #[must_use]
    pub(crate) fn target_named(&self, path: &Path, is_dir: bool) -> Target {
        Target { path: path.to_path_buf(), mime: self.mime.of_name(path, is_dir) }
    }

    #[must_use]
    pub fn offers(&self, targets: &[Target]) -> Vec<Offer> {
        if targets.is_empty() {
            return Vec::new();
        }
        let mut offers: Vec<Offer> = self
            .actions
            .iter()
            .filter_map(|action| {
                let profile = action.profiles.iter().find(|profile| profile.filter.accepts(&self.mime, targets))?;
                Some(Offer { label: action.label.clone(), group: action.group.clone(), run: profile.run.clone() })
            })
            .collect();
        let mut groups: Vec<Option<String>> = Vec::new();
        for offer in &offers {
            if !groups.contains(&offer.group) {
                groups.push(offer.group.clone());
            }
        }
        offers.sort_by_key(|offer| groups.iter().position(|group| *group == offer.group));
        offers
    }
}
