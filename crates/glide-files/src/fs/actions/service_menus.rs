use std::path::Path;

use super::desktop::usable;
use super::ini::{Group, flag, list, localized, number, parse_ini};
use super::{Codes, Run, Target};
use crate::fs::mime::{MimeDb, glob_match};
use crate::i18n::Lang;

pub(super) const PLURAL: &str = "FUDBWXM";
pub(super) const SINGULAR: &str = "fudbwxm";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Filter {
    pub(super) mimes: Vec<String>,
    pub(super) names: Vec<String>,
    pub(super) match_case: bool,
    pub(super) min: usize,
    pub(super) max: usize,
    pub(super) only: Vec<usize>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            mimes: vec!["*".to_string()],
            names: Vec::new(),
            match_case: true,
            min: 1,
            max: usize::MAX,
            only: Vec::new(),
        }
    }
}

impl Filter {
    pub(super) fn accepts(&self, db: &MimeDb, targets: &[Target]) -> bool {
        let count = targets.len();
        let counted =
            if self.only.is_empty() { (self.min..=self.max).contains(&count) } else { self.only.contains(&count) };
        counted && targets.iter().all(|target| self.fits(db, target))
    }

    fn fits(&self, db: &MimeDb, target: &Target) -> bool {
        let (allow, deny) = split_negated(&self.mimes);
        let typed = (allow.is_empty() || allow.iter().any(|pattern| db.is_a(&target.mime, pattern)))
            && !deny.iter().any(|pattern| db.is_a(&target.mime, pattern));
        if !typed || self.names.is_empty() {
            return typed;
        }
        let fold = |text: &str| {
            if self.match_case { text.to_string() } else { text.to_lowercase() }
        };
        let name = fold(&target.name());
        let (allow, deny) = split_negated(&self.names);
        (allow.is_empty() || allow.iter().any(|pattern| glob_match(&fold(pattern), &name)))
            && !deny.iter().any(|pattern| glob_match(&fold(pattern), &name))
    }
}

fn split_negated(patterns: &[String]) -> (Vec<&str>, Vec<&str>) {
    let (deny, allow): (Vec<&str>, Vec<&str>) =
        patterns.iter().map(|pattern| pattern.trim()).partition(|pattern| pattern.starts_with('!'));
    (allow, deny.into_iter().map(|pattern| &pattern[1..]).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Profile {
    pub(super) filter: Filter,
    pub(super) run: Run,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub label: String,
    pub group: Option<String>,
    pub(super) profiles: Vec<Profile>,
}

fn serves_files(group: &Group, keys: &[&str]) -> bool {
    let schemes: Vec<String> = keys.iter().flat_map(|key| list(group, key)).collect();
    schemes.is_empty() || schemes.iter().any(|scheme| scheme == "file")
}

pub(super) fn service_menu(file: &Path, lang: Lang) -> Vec<Action> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let groups = parse_ini(&text);
    let Some(entry) = groups.get("Desktop Entry") else {
        return Vec::new();
    };
    if !usable(entry) || !serves_files(entry, &["X-KDE-Protocols", "X-KDE-Protocol"]) {
        return Vec::new();
    }
    let mut mimes = list(entry, "MimeType");
    mimes.extend(
        ["ServiceTypes", "X-KDE-ServiceTypes"]
            .iter()
            .flat_map(|key| list(entry, key))
            .filter(|kind| kind.contains('/') && !kind.ends_with("/Plugin")),
    );
    if mimes.is_empty() {
        return Vec::new();
    }
    mimes.extend(
        ["ExcludeServiceTypes", "X-KDE-ExcludeServiceTypes"]
            .iter()
            .flat_map(|key| list(entry, key))
            .map(|kind| format!("!{kind}")),
    );
    let filter = Filter {
        mimes,
        min: number(entry, "X-KDE-MinNumberOfUrls").unwrap_or(1),
        max: number(entry, "X-KDE-MaxNumberOfUrls").unwrap_or(usize::MAX),
        only: list(entry, "X-KDE-RequiredNumberOfUrls").iter().filter_map(|count| count.parse().ok()).collect(),
        ..Filter::default()
    };
    let group = localized(entry, "X-KDE-Submenu", lang);
    list(entry, "Actions")
        .iter()
        .filter_map(|id| {
            let section = groups.get(&format!("Desktop Action {id}"))?;
            if !usable(section) {
                return None;
            }
            let label = localized(section, "Name", lang)?;
            let icon =
                section.get("Icon").or_else(|| entry.get("Icon")).filter(|icon| !icon.trim().is_empty()).cloned();
            let codes = Codes::Entry { name: label.clone(), icon };
            Some(Action {
                label,
                group: group.clone(),
                profiles: vec![Profile {
                    filter: filter.clone(),
                    run: Run::Exec { line: section.get("Exec")?.clone(), desktop: file.to_path_buf(), codes },
                }],
            })
        })
        .collect()
}

fn selection_count(spec: &str, filter: &mut Filter) {
    let spec = spec.trim();
    let Some(count) = spec.get(1..).and_then(|n| n.trim().parse::<usize>().ok()) else {
        return;
    };
    match spec.chars().next() {
        Some('<') => filter.max = count.saturating_sub(1),
        Some('>') => filter.min = count.saturating_add(1),
        Some('=') => (filter.min, filter.max) = (count, count),
        _ => {}
    }
}

pub(super) fn file_manager_action(file: &Path, lang: Lang) -> Option<Action> {
    let text = std::fs::read_to_string(file).ok()?;
    let groups = parse_ini(&text);
    let entry = groups.get("Desktop Entry")?;
    let kind = entry.get("Type").map_or("Action", String::as_str);
    if kind != "Action"
        || !usable(entry)
        || flag(entry, "Enabled") == Some(false)
        || flag(entry, "TargetContext") == Some(false)
    {
        return None;
    }
    let profiles: Vec<Profile> = list(entry, "Profiles")
        .iter()
        .filter_map(|id| {
            let section = groups.get(&format!("X-Action-Profile {id}"))?;
            if !serves_files(section, &["Schemes"]) {
                return None;
            }
            let mut filter = Filter {
                match_case: flag(section, "Matchcase") != Some(false),
                names: list(section, "Basenames"),
                ..Filter::default()
            };
            let mimes = list(section, "MimeTypes");
            if !mimes.is_empty() {
                filter.mimes = mimes;
            }
            if let Some(spec) = section.get("SelectionCount") {
                selection_count(spec, &mut filter);
            }
            let line = section.get("Exec")?.clone();
            Some(Profile { filter, run: Run::Exec { line, desktop: file.to_path_buf(), codes: Codes::Action } })
        })
        .collect();
    if profiles.is_empty() {
        return None;
    }
    Some(Action { label: localized(entry, "Name", lang)?, group: None, profiles })
}
