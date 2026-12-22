use std::path::PathBuf;

use super::desktop::{desktop_files, usable};
use super::ini::{list, localized, parse_ini};
use super::service_menus::{Filter, Profile};
use super::{Action, Roots, Run};
use crate::i18n::{Key, Lang};

struct Archiver {
    name: String,
    script: PathBuf,
    mimes: Vec<String>,
}

fn archiver(roots: &Roots, script: PathBuf, lang: Lang) -> Option<Archiver> {
    let id = script.file_stem()?.to_string_lossy().into_owned();
    let text = roots
        .data
        .iter()
        .find_map(|dir| std::fs::read_to_string(dir.join(format!("applications/{id}.desktop"))).ok())?;
    let groups = parse_ini(&text);
    let entry = groups.get("Desktop Entry")?;
    if !usable(entry) {
        return None;
    }
    Some(Archiver { name: localized(entry, "Name", lang).unwrap_or(id), mimes: list(entry, "MimeType"), script })
}

pub(super) fn archivers(roots: &Roots, lang: Lang) -> Vec<Action> {
    let mut found: Vec<Archiver> = Vec::new();
    for script in roots.taps.iter().flat_map(|dir| desktop_files(dir, "tap", 1)) {
        let known = found.iter().any(|archiver| archiver.script.file_name() == script.file_name());
        if !known && let Some(archiver) = archiver(roots, script, lang) {
            found.push(archiver);
        }
    }
    let several = found.len() > 1;
    found
        .into_iter()
        .flat_map(|archiver| {
            let group = several.then(|| archiver.name.clone());
            let extract = Filter { mimes: archiver.mimes.clone(), ..Filter::default() };
            let verbs = [
                (Key::Compress, "create", Filter::default()),
                (Key::ExtractHere, "extract-here", extract.clone()),
                (Key::ExtractTo, "extract-to", extract),
            ];
            verbs.into_iter().filter(|(_, _, filter)| !filter.mimes.is_empty()).map(move |(key, verb, filter)| Action {
                label: key.text(lang).to_string(),
                group: group.clone(),
                profiles: vec![Profile { filter, run: Run::Tap { script: archiver.script.clone(), verb } }],
            })
        })
        .collect()
}
