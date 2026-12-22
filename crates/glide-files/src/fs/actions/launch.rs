use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::service_menus::{PLURAL, SINGULAR};
use super::{Target, set_default_app};
use crate::fs::uri::file_uri;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    Exec { line: String, desktop: PathBuf, codes: Codes },
    Tap { script: PathBuf, verb: &'static str },
    SetDefault { mime: String, app: String },
}

impl Run {
    pub fn launch(&self, targets: &[Target], cwd: &Path) -> io::Result<()> {
        if let Self::SetDefault { mime, app } = self {
            return set_default_app(mime, app);
        }
        let home = glide_config::home();
        let dir = match (self, &home) {
            (Self::Exec { codes: Codes::Entry { .. }, .. }, Some(home)) => home.as_path(),
            _ => cwd,
        };
        for argv in self.commands(targets, cwd)? {
            spawn(&argv, dir)?;
        }
        Ok(())
    }

    pub fn commands(&self, targets: &[Target], cwd: &Path) -> io::Result<Vec<Vec<OsString>>> {
        match self {
            Self::SetDefault { .. } => Ok(Vec::new()),
            Self::Tap { script, verb } => {
                let mut argv: Vec<OsString> = vec!["sh".into(), script.into(), (*verb).into(), cwd.into()];
                argv.extend(targets.iter().map(|target| target.path.clone().into()));
                Ok(vec![argv])
            }
            Self::Exec { line, desktop, codes } => {
                let args = split_exec(line)
                    .filter(|args| !args.is_empty())
                    .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "malformed Exec"))?;
                let found: String = args.iter().flat_map(|arg| field_codes(arg)).collect();
                let (plural, singular) = match codes {
                    Codes::Entry { .. } => ("FU", "fu"),
                    Codes::Action => (PLURAL, SINGULAR),
                };
                let items: Vec<&Target> = targets.iter().collect();
                let runs: Vec<&[&Target]> =
                    if !found.contains(|c| plural.contains(c)) && found.contains(|c| singular.contains(c)) {
                        items.chunks(1).collect()
                    } else {
                        vec![&items[..]]
                    };
                Ok(runs.into_iter().map(|run| expand(&args, run, desktop, codes)).collect())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Codes {
    Entry { name: String, icon: Option<String> },
    Action,
}

fn spawn(command: &[OsString], cwd: &Path) -> io::Result<()> {
    let (program, args) =
        command.split_first().ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "empty command"))?;
    let mut child = Command::new(program)
        .args(args)
        .envs(glide_sdk::system::launch_env())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn split_exec(line: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut literal = false;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !quoted => {
                literal = !literal;
                started = true;
            }
            c if literal => current.push(c),
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => current.push(chars.next()?),
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if quoted || literal {
        return None;
    }
    if started {
        args.push(current);
    }
    Some(args)
}

fn field_codes(arg: &str) -> Vec<char> {
    let mut codes = Vec::new();
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(code) = chars.next()
        {
            codes.push(code);
        }
    }
    codes
}

fn field(code: char, items: &[&Target], desktop: &Path, codes: &Codes) -> Vec<OsString> {
    let each = |value: &dyn Fn(&Target) -> OsString| -> Vec<OsString> {
        let values = items.iter().map(|target| value(target));
        if code.is_ascii_lowercase() { values.take(1).collect() } else { values.collect() }
    };
    if let Codes::Entry { name, icon } = codes {
        return match code {
            'f' | 'F' => each(&|target| target.path.clone().into()),
            'u' | 'U' => each(&|target| file_uri(&target.path).into()),
            'c' => vec![name.into()],
            'i' => icon.iter().flat_map(|icon| [OsString::from("--icon"), icon.into()]).collect(),
            'k' => vec![desktop.into()],
            _ => Vec::new(),
        };
    }
    match code.to_ascii_lowercase() {
        'f' => each(&|target| target.path.clone().into()),
        'u' => each(&|target| file_uri(&target.path).into()),
        'd' => each(&|target| target.path.parent().map(|parent| parent.as_os_str().to_owned()).unwrap_or_default()),
        'b' => each(&|target| target.path.file_name().map(ToOwned::to_owned).unwrap_or_default()),
        'w' => each(&|target| target.path.file_stem().map(ToOwned::to_owned).unwrap_or_default()),
        'x' => each(&|target| {
            target
                .path
                .extension()
                .map(|ext| {
                    let mut dotted = OsString::from(".");
                    dotted.push(ext);
                    dotted
                })
                .unwrap_or_default()
        }),
        'm' => each(&|target| target.mime.clone().into()),
        'c' => vec![items.len().to_string().into()],
        'k' => vec![desktop.into()],
        _ => Vec::new(),
    }
}

fn shell_script(words: &[String], position: usize) -> bool {
    const SHELLS: [&str; 7] = ["sh", "bash", "dash", "zsh", "ksh", "mksh", "fish"];
    let Some(mut flag_at) = position.checked_sub(1) else { return false };
    if words[flag_at] == "--" {
        let Some(before) = flag_at.checked_sub(1) else { return false };
        flag_at = before;
    }
    let flag = &words[flag_at];
    if !(flag.starts_with('-') && !flag.starts_with("--") && flag.contains('c')) {
        return false;
    }
    words[..flag_at]
        .iter()
        .rev()
        .find(|word| !word.starts_with('-'))
        .and_then(|word| Path::new(word).file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| SHELLS.contains(&name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Bare,
    Single,
    Double,
}

impl Quoting {
    fn after(self, c: char, escaped: &mut bool) -> Self {
        if std::mem::take(escaped) {
            return self;
        }
        match (self, c) {
            (Self::Bare | Self::Double, '\\') => {
                *escaped = true;
                self
            }
            (Self::Bare, '\'') => Self::Single,
            (Self::Bare, '"') => Self::Double,
            (Self::Single, '\'') | (Self::Double, '"') => Self::Bare,
            _ => self,
        }
    }
}

fn shell_quoted(value: &std::ffi::OsStr, quoting: Quoting) -> OsString {
    let raw = std::os::unix::ffi::OsStrExt::as_bytes(value);
    let mut bytes = Vec::with_capacity(raw.len() + 2);
    if quoting == Quoting::Bare {
        bytes.push(b'\'');
    }
    for &byte in raw {
        match (quoting, byte) {
            (Quoting::Bare | Quoting::Single, b'\'') => bytes.extend_from_slice(b"'\\''"),
            (Quoting::Double, b'"' | b'\\' | b'$' | b'`') => bytes.extend_from_slice(&[b'\\', byte]),
            _ => bytes.push(byte),
        }
    }
    if quoting == Quoting::Bare {
        bytes.push(b'\'');
    }
    <OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes)
}

fn expand(words: &[String], items: &[&Target], desktop: &Path, codes: &Codes) -> Vec<OsString> {
    let mut argv = Vec::new();
    for (position, arg) in words.iter().enumerate() {
        let script = shell_script(words, position);
        let mut chars = arg.chars();
        if let (Some('%'), Some(code), None) = (chars.next(), chars.next(), chars.next())
            && code != '%'
        {
            argv.extend(field(code, items, desktop, codes));
            continue;
        }
        let mut out = OsString::new();
        let mut chars = arg.chars();
        let (mut quoting, mut escaped) = (Quoting::Bare, false);
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c.encode_utf8(&mut [0; 4]));
                quoting = quoting.after(c, &mut escaped);
                continue;
            }
            escaped = false;
            match chars.next() {
                Some('%') => out.push("%"),
                Some(code) => {
                    let values = field(code, items, desktop, codes);
                    for (index, value) in values.iter().enumerate() {
                        if index > 0 {
                            out.push(" ");
                        }
                        if script {
                            out.push(shell_quoted(value, quoting));
                        } else {
                            out.push(value);
                        }
                    }
                }
                None => {}
            }
        }
        argv.push(out);
    }
    if matches!(codes, Codes::Entry { .. })
        && !words.iter().flat_map(|arg| field_codes(arg)).any(|c| matches!(c, 'f' | 'F' | 'u' | 'U'))
    {
        argv.extend(items.iter().map(|target| target.path.clone().into()));
    }
    argv
}
