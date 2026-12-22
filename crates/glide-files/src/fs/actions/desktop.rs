use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::ini::{Group, flag, list, localized, parse_ini};
use super::{Codes, Roots, Run};
use crate::i18n::Lang;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub exec: String,
    pub desktop: PathBuf,
    pub listed: bool,
    pub(super) mimes: Vec<String>,
}

impl DesktopApp {
    #[must_use]
    pub fn run(&self) -> Run {
        Run::Exec {
            line: self.exec.clone(),
            desktop: self.desktop.clone(),
            codes: Codes::Entry { name: self.name.clone(), icon: self.icon.clone() },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Associations {
    pub(super) defaults: HashMap<String, Vec<String>>,
    pub(super) added: HashMap<String, Vec<String>>,
    pub(super) removed: HashMap<String, Vec<String>>,
}

impl Associations {
    pub(super) fn merge_file(&mut self, text: &str) {
        let groups = parse_ini(text);
        for (section, map) in [
            ("Default Applications", &mut self.defaults),
            ("Added Associations", &mut self.added),
            ("Removed Associations", &mut self.removed),
        ] {
            let Some(group) = groups.get(section) else {
                continue;
            };
            for mime in group.keys() {
                map.entry(mime.clone()).or_default().extend(list(group, mime));
            }
        }
    }
}

pub(super) fn mimeapps_files(roots: &Roots) -> Vec<PathBuf> {
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(|desktop| format!("{}-mimeapps.list", desktop.to_lowercase()))
        .collect();
    let named = |dir: PathBuf| -> Vec<PathBuf> {
        desktops.iter().map(|name| dir.join(name)).chain([dir.join("mimeapps.list")]).collect()
    };
    glide_config::config_dirs()
        .into_iter()
        .flat_map(named)
        .chain(roots.data.iter().flat_map(|dir| named(dir.join("applications"))))
        .collect()
}

#[must_use]
pub fn exec_line(exec: &str, in_terminal: bool, terminal: &dyn Fn() -> String) -> String {
    if in_terminal { glide_config::terminal::wrap(&terminal(), exec) } else { exec.to_string() }
}

pub(super) fn desktop_apps(roots: &Roots, lang: Lang) -> Vec<DesktopApp> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for base in roots.data.iter().map(|dir| dir.join("applications")) {
        for file in desktop_files(&base, "desktop", 4) {
            let Some(id) = file.strip_prefix(&base).ok().map(|relative| relative.to_string_lossy().replace('/', "-"))
            else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let groups = parse_ini(&text);
            let Some(entry) = groups.get("Desktop Entry") else {
                continue;
            };
            let application = entry.get("Type").is_none_or(|kind| kind == "Application");
            let mimes = list(entry, "MimeType");
            let (Some(exec), Some(name)) = (entry.get("Exec"), localized(entry, "Name", lang)) else {
                continue;
            };
            if application && usable(entry) {
                let exec = exec_line(exec, entry.get("Terminal").is_some_and(|value| value == "true"), &|| {
                    glide_config::terminal::current()
                });
                let listed = flag(entry, "NoDisplay") != Some(true);
                let icon = entry.get("Icon").filter(|icon| !icon.trim().is_empty()).cloned();
                apps.push(DesktopApp { id, name, icon, exec, desktop: file, listed, mimes });
            }
        }
    }
    apps
}

pub(crate) fn launch_desktop_file(file: &Path, cwd: &Path) -> io::Result<()> {
    let groups = parse_ini(&std::fs::read_to_string(file)?);
    let entry = groups.get("Desktop Entry").ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "no entry"))?;
    let exec = entry.get("Exec").ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "no Exec"))?;
    let line = exec_line(exec, flag(entry, "Terminal") == Some(true), &glide_config::terminal::current);
    let name = entry.get("Name").cloned().unwrap_or_default();
    let icon = entry.get("Icon").filter(|icon| !icon.trim().is_empty()).cloned();
    Run::Exec { line, desktop: file.to_path_buf(), codes: Codes::Entry { name, icon } }.launch(&[], cwd)
}

pub(crate) fn set_default_app(mime: &str, app: &str) -> io::Result<()> {
    let file = glide_config::config_home()
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no config directory"))?
        .join("mimeapps.list");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let updated = with_default(&text, mime, app);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    glide_config::write_atomic(&file, updated.as_bytes(), 0o644)
}

#[must_use]
pub fn with_default(text: &str, mime: &str, app: &str) -> String {
    const SECTION: &str = "[Default Applications]";
    let line = format!("{mime}={app};");
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    let mut removals = false;
    let mut written = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') {
            if inside && !written {
                out.push(line.clone());
                written = true;
            }
            inside = trimmed == SECTION;
            removals = trimmed == "[Removed Associations]";
        } else if removals && let Some((key, value)) = trimmed.split_once('=').filter(|(key, _)| key.trim() == mime) {
            let kept: Vec<&str> = value.split(';').map(str::trim).filter(|id| !id.is_empty() && *id != app).collect();
            if !kept.is_empty() {
                out.push(format!("{}={};", key.trim(), kept.join(";")));
            }
            continue;
        } else if inside && trimmed.split_once('=').is_some_and(|(key, _)| key.trim() == mime) {
            if !written {
                out.push(line.clone());
                written = true;
            }
            continue;
        }
        out.push(raw.to_string());
    }
    if !written {
        if !inside {
            out.push(SECTION.to_string());
        }
        out.push(line);
    }
    out.join("\n") + "\n"
}

pub(super) fn desktop_files(dir: &Path, extension: &str, depth: u32) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for path in read.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            if depth > 1 {
                files.extend(desktop_files(&path, extension, depth - 1));
            }
        } else if path.extension().is_some_and(|ext| ext == extension) {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn installed(group: &Group) -> bool {
    group.get("TryExec").is_none_or(|program| glide_config::on_path(program.trim()))
}

pub(super) fn usable(group: &Group) -> bool {
    flag(group, "Hidden") != Some(true) && installed(group)
}
