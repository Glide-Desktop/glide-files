use std::collections::HashMap;

use crate::i18n::Lang;

pub(super) type Group = HashMap<String, String>;

pub(super) fn parse_ini(text: &str) -> HashMap<String, Group> {
    let mut groups: HashMap<String, Group> = HashMap::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            groups.entry(name.to_string()).or_default();
            current = Some(name.to_string());
        } else if let (Some(group), Some((key, value))) = (&current, line.split_once('='))
            && let Some(group) = groups.get_mut(group)
        {
            group.entry(key.trim().to_string()).or_insert_with(|| unescape(value.trim()));
        }
    }
    groups
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

pub(super) fn localized(group: &Group, key: &str, lang: Lang) -> Option<String> {
    let code = match lang {
        Lang::Uk => "uk",
        Lang::En => "en",
    };
    let regional = format!("{key}[{code}_");
    group
        .get(&format!("{key}[{code}]"))
        .or_else(|| group.iter().find(|(name, _)| name.starts_with(&regional)).map(|(_, value)| value))
        .or_else(|| group.get(key))
        .filter(|value| !value.is_empty())
        .cloned()
}

pub(super) fn list(group: &Group, key: &str) -> Vec<String> {
    group
        .get(key)
        .map(|value| {
            value.split([';', ',']).map(str::trim).filter(|item| !item.is_empty()).map(str::to_string).collect()
        })
        .unwrap_or_default()
}

pub(super) fn flag(group: &Group, key: &str) -> Option<bool> {
    group.get(key).map(|value| value.trim() == "true")
}

pub(super) fn number(group: &Group, key: &str) -> Option<usize> {
    group.get(key).and_then(|value| value.trim().parse().ok())
}
