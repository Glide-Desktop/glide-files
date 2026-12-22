use std::path::PathBuf;

use crate::fs::{file_uri, path_from_arg};

pub const URI_LIST: &str = "text/uri-list";
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
pub(super) const PLAIN: &str = "text/plain;charset=utf-8";

pub(super) const PASTABLE: [(&str, &str, bool); 7] = [
    ("image/png", "png", true),
    ("image/jpeg", "jpg", true),
    ("image/webp", "webp", true),
    ("image/gif", "gif", true),
    (PLAIN, "txt", false),
    ("text/plain", "txt", false),
    ("UTF8_STRING", "txt", false),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dropped {
    Files,
    Named { mime: String, name: Option<String> },
    Data { mime: &'static str, extension: &'static str, image: bool },
}

impl Dropped {
    pub(super) fn mime(&self) -> &str {
        match self {
            Self::Files => URI_LIST,
            Self::Named { mime, .. } => mime,
            Self::Data { mime, .. } => mime,
        }
    }
}

const NAMED: &str = "application/octet-stream;";

#[must_use]
pub fn dropped(mimes: &[String]) -> Vec<Dropped> {
    let mut found = Vec::new();
    if mimes.iter().any(|mime| mime == URI_LIST) {
        found.push(Dropped::Files);
    }
    if let Some(mime) = mimes.iter().find(|mime| mime.starts_with(NAMED)) {
        found.push(Dropped::Named { mime: mime.clone(), name: named_payload(mime) });
    }
    for wanted in [true, false] {
        found.extend(
            PASTABLE
                .iter()
                .find(|(mime, _, image)| *image == wanted && mimes.iter().any(|offered| offered == mime))
                .map(|&(mime, extension, image)| Dropped::Data { mime, extension, image }),
        );
    }
    found
}

#[must_use]
pub fn named_payload(mime: &str) -> Option<String> {
    let value = mime.strip_prefix(NAMED)?.split(';').map(str::trim).find_map(|part| part.strip_prefix("name="))?;
    let base = std::path::Path::new(value.trim_matches('"')).file_name()?.to_str()?;
    crate::fs::validate_name(base).ok().map(str::to_string)
}

#[must_use]
pub fn uri_list(paths: &[PathBuf]) -> String {
    paths.iter().map(|path| file_uri(path)).collect::<Vec<_>>().join("\r\n") + "\r\n"
}

#[must_use]
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines().map(str::trim).filter(|line| line.starts_with("file://")).filter_map(path_from_arg).collect()
}

#[must_use]
pub fn gnome_files(paths: &[PathBuf], cut: bool) -> String {
    std::iter::once(String::from(if cut { "cut" } else { "copy" }))
        .chain(paths.iter().map(|path| file_uri(path)))
        .collect::<Vec<_>>()
        .join("\n")
}

#[must_use]
pub fn parse_gnome_files(text: &str) -> Option<(bool, Vec<PathBuf>)> {
    let mut lines = text.lines();
    let cut = match lines.next()?.trim() {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let rest: String = lines.collect::<Vec<_>>().join("\n");
    Some((cut, parse_uri_list(&rest)))
}

pub(super) fn plain(paths: &[PathBuf]) -> String {
    paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n")
}
