use std::path::{Path, PathBuf};

use iced::Task;
use iced::widget::operation;

use super::{App, Dialog, Message, Surfaces, ViewMode, file_name, quit};
use crate::fs::operations::{occupied, unique_path};
use crate::i18n::Key;
use crate::widgets;

impl App {
    pub(super) fn open_as_dialog(&mut self) -> Task<Message> {
        let Some(chooser) = &self.chooser else {
            return Task::none();
        };
        self.view = ViewMode::List;
        self.motion = Surfaces::new();
        if chooser.request.mode != crate::chooser::Mode::Save {
            return Task::none();
        }
        let id = widgets::chooser::NAME_ID;
        Task::batch([operation::focus(id), operation::select_range(id, 0, chooser.name_stem())])
    }

    pub(super) fn chooser_pick(&mut self, path: PathBuf) -> Task<Message> {
        let saving = self.chooser.as_ref().is_some_and(|chooser| chooser.request.mode == crate::chooser::Mode::Save);
        if saving {
            if let Some(chooser) = self.chooser.as_mut() {
                chooser.name = file_name(&path);
            }
        } else {
            self.select_only(path);
        }
        self.chooser_accept()
    }

    pub(super) fn chooser_accept(&mut self) -> Task<Message> {
        use crate::chooser::Mode;
        let Some(chooser) = self.chooser.as_ref() else {
            return Task::none();
        };
        let selected = self.selected();
        let request = &chooser.request;
        let mut picked: Vec<PathBuf> = match request.mode {
            Mode::Open if request.directory => {
                let folders: Vec<PathBuf> = selected.into_iter().filter(|path| path.is_dir()).collect();
                if folders.is_empty() { vec![self.current.clone()] } else { folders }
            }
            Mode::Open => {
                let files: Vec<PathBuf> = selected.iter().filter(|path| !path.is_dir()).cloned().collect();
                if files.is_empty() {
                    return match selected.as_slice() {
                        [folder] => self.navigate(folder.clone()),
                        _ => Task::none(),
                    };
                }
                files
            }
            Mode::Save => {
                let name = chooser.name.trim().to_string();
                if !crate::chooser::valid_name(&name) {
                    return self.notify(Key::ChooserBadName.text(self.lang).to_string(), None);
                }
                let target = self.current.join(&name);
                if target.is_dir() {
                    return self.navigate(target);
                }
                if target.exists() && chooser.confirm.as_ref() != Some(&target) {
                    return self.prompt(Dialog::Replace(target), String::new(), None);
                }
                vec![target]
            }
            Mode::SaveFiles => {
                let folder = match selected.as_slice() {
                    [folder] if folder.is_dir() => folder.clone(),
                    _ => self.current.clone(),
                };
                if !request.files.iter().all(|name| crate::chooser::valid_name(name)) {
                    return self.notify(Key::ChooserBadName.text(self.lang).to_string(), None);
                }
                free_names(&folder, &request.files)
            }
        };
        if request.mode == Mode::Open && !request.multiple {
            picked.truncate(1);
        }
        let response = crate::chooser::Response {
            uris: picked.iter().map(|path| crate::fs::file_uri(path)).collect(),
            filter: chooser.filter,
            choices: chooser.answered_choices(),
        };
        crate::chooser::finish(&response);
        quit()
    }

    pub(super) fn filter_for_chooser(&mut self) {
        let Some(chooser) = self.chooser.as_ref() else {
            return;
        };
        let db = &self.extensions.mime;
        self.entries.retain(|entry| chooser.shows(&entry.path, entry.is_dir, db));
    }
}

fn free_names(folder: &Path, names: &[String]) -> Vec<PathBuf> {
    let mut picked: Vec<PathBuf> = Vec::new();
    for name in names {
        let path = unique_path(folder, std::ffi::OsStr::new(name.trim()), true, |path| {
            occupied(path) || picked.iter().any(|taken| taken == path)
        });
        picked.push(path);
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_with_one_name_get_a_file_each() {
        let folder = std::env::temp_dir().join(format!("glide-attachments-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("image.png"), b"old").expect("file already there");
        let names = ["image.png", "image.png", "notes.txt"].map(String::from);
        let expected = ["image (1).png", "image (2).png", "notes.txt"].map(|name| folder.join(name));
        assert_eq!(free_names(&folder, &names), expected);
        let _ = std::fs::remove_dir_all(folder);
    }
}
