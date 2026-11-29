//! The simulated storage: files, folders, and the app's trash.

use std::collections::{BTreeMap, BTreeSet};

use crate::{ROOT, TRASH};

#[derive(Default)]
pub(crate) struct Tree {
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
}

impl Tree {
    pub fn new() -> Self {
        let mut tree = Self::default();
        tree.add_dir(TRASH);
        tree
    }

    pub fn exists(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.dirs.contains(path)
    }

    /// Adds a folder and its missing parents.
    pub fn add_dir(&mut self, path: &str) {
        let path = path.trim_end_matches('/');
        let parent = parent(path);
        if !parent.is_empty() {
            self.add_dir(parent);
        }
        self.dirs.insert(path.to_owned());
    }

    /// Adds a file, replacing any old one, and its missing parent folders.
    pub fn add_file(&mut self, path: &str, content: Vec<u8>) {
        self.add_dir(parent(path));
        self.files.insert(path.to_owned(), content);
    }

    /// Saves an upload; a clash is renamed `name_1.ext`.
    pub fn store(&mut self, folder: &str, name: &str, content: Vec<u8>) {
        let original = format!("{}/{name}", folder.trim_end_matches('/'));
        let target = self.unique(&original, "_", false);
        self.add_file(&target, content);
    }

    /// Copies or moves each item into `destination` under its base name.
    ///
    /// A folder copy is shallow: only an empty folder appears. A folder move is complete.
    pub fn transfer(&mut self, sources: &[String], destination: &str, is_move: bool) {
        let destination = destination.trim_end_matches('/');
        self.add_dir(destination);
        for source in sources {
            let target = self.unique(
                &format!("{destination}/{}", base_name(source)),
                "_copy_",
                true,
            );
            if let Some(content) = self.files.get(source).cloned() {
                self.files.insert(target, content);
                if is_move {
                    self.files.remove(source);
                }
            } else if self.dirs.contains(source) {
                if is_move {
                    self.relocate(source, &target);
                } else {
                    self.dirs.insert(target);
                }
            }
        }
    }

    /// Moves each item into the flat trash under its base name, with its contents.
    pub fn trash(&mut self, paths: &[String]) {
        for path in paths {
            if self.exists(path) {
                let target = self.unique(&format!("{TRASH}/{}", base_name(path)), "_copy_", true);
                self.relocate(path, &target);
            }
        }
    }

    /// Renames a file or a folder with everything inside it.
    fn relocate(&mut self, from: &str, to: &str) {
        let prefix = format!("{from}/");
        let rename = |path: &str| {
            path.strip_prefix(&prefix)
                .map(|rest| format!("{to}/{rest}"))
        };
        if let Some(content) = self.files.remove(from) {
            self.files.insert(to.to_owned(), content);
        }
        if self.dirs.remove(from) {
            self.dirs.insert(to.to_owned());
        }
        let files: Vec<_> = self
            .files
            .keys()
            .filter_map(|file| Some((file.clone(), rename(file)?)))
            .collect();
        for (old, new) in files {
            let content = self.files.remove(&old).unwrap_or_default();
            self.files.insert(new, content);
        }
        let dirs: Vec<_> = self
            .dirs
            .iter()
            .filter_map(|dir| Some((dir.clone(), rename(dir)?)))
            .collect();
        for (old, new) in dirs {
            self.dirs.remove(&old);
            self.dirs.insert(new);
        }
    }

    /// Removes the items that lie inside the trash; anything else is left alone.
    pub fn purge(&mut self, paths: &[String]) {
        for path in paths {
            if path.starts_with(&format!("{TRASH}/")) {
                self.remove(path);
            }
        }
    }

    pub fn empty_trash(&mut self) {
        let names = self.children(TRASH);
        for name in names {
            self.remove(&format!("{TRASH}/{name}"));
        }
    }

    /// Returns the names of the files and folders directly inside `path`.
    pub fn children(&self, path: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .files
            .keys()
            .map(String::as_str)
            .chain(self.dirs.iter().map(String::as_str))
            .filter(|entry| parent(entry) == path)
            .map(|entry| base_name(entry).to_owned())
            .collect();
        names.sort();
        names
    }

    fn remove(&mut self, path: &str) {
        let prefix = format!("{path}/");
        self.files.remove(path);
        self.dirs.remove(path);
        self.files.retain(|file, _| !file.starts_with(&prefix));
        self.dirs.retain(|dir| !dir.starts_with(&prefix));
    }

    /// Returns `original`, or the first free name made by inserting `{marker}{n}` before the extension.
    ///
    /// An extensionless name ends in a dot when `dotted`, as the server names copies.
    fn unique(&self, original: &str, marker: &str, dotted: bool) -> String {
        let mut target = original.to_owned();
        let mut attempt = 0;
        while self.exists(&target) {
            attempt += 1;
            let (folder, name) = original.rsplit_once('/').unwrap_or(("", original));
            target = match name.rsplit_once('.') {
                Some((stem, extension)) => format!("{folder}/{stem}{marker}{attempt}.{extension}"),
                None if dotted => format!("{folder}/{name}{marker}{attempt}."),
                None => format!("{folder}/{name}{marker}{attempt}"),
            };
        }
        target
    }
}

pub(crate) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

pub(crate) fn base_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Returns `path` relative to the storage root.
pub(crate) fn relative(path: &str) -> &str {
    path.strip_prefix(ROOT)
        .map_or(path, |rest| rest.trim_start_matches('/'))
}
