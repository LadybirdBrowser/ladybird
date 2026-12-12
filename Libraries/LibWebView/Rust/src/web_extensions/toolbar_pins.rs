/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which extensions the user took off the toolbar. Every extension with a toolbar button shows it in the toolbar until
//! the user takes it off, so only those are kept, by ID, in a file of the profile.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::profile_files::{self, MissingDirectory};

#[derive(Debug, Default)]
pub struct ToolbarPins {
    // The file that keeps the IDs, or none to keep them in memory only.
    path: Option<PathBuf>,
    unpinned: BTreeSet<String>,
}

impl ToolbarPins {
    /// Reads the IDs from the file at the path. A file that is missing or cannot be read holds none, as no more than
    /// where some buttons show is lost.
    pub fn load(path: Option<&Path>) -> Self {
        Self {
            path: path.map(Path::to_path_buf),
            unpinned: path.map(Self::read).unwrap_or_default(),
        }
    }

    fn read(path: &Path) -> BTreeSet<String> {
        let Ok(text) = std::fs::read_to_string(path) else {
            return BTreeSet::new();
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return BTreeSet::new();
        };
        value
            .get("unpinned")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        !self.unpinned.contains(id)
    }

    /// Puts the toolbar button of the extension with the ID in the toolbar, or takes it off. The file is changed as it
    /// holds it right then, under a lock that other browsers of the profile take too, so that none drops what another
    /// changed.
    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            self.apply(id, pinned);
            return Ok(());
        };
        // NB: A change that changes nothing writes nothing, so that a new profile gets no file.
        self.unpinned = Self::read(&path);
        if self.is_pinned(id) == pinned {
            return Ok(());
        }
        // NB: The lock is released when it is dropped, as when this returns.
        let _lock = profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Create)?;
        self.unpinned = Self::read(&path);
        // NB: The change is kept only once it is written, so that what shows is what the next start reads.
        let mut unpinned = self.unpinned.clone();
        Self::apply_to(&mut unpinned, id, pinned);
        let text = serde_json::to_string_pretty(&json!({ "unpinned": unpinned })).map_err(|error| error.to_string())?;
        profile_files::replace(&path, text.as_bytes(), MissingDirectory::Create)
            .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
        self.unpinned = unpinned;
        Ok(())
    }

    fn apply(&mut self, id: &str, pinned: bool) {
        Self::apply_to(&mut self.unpinned, id, pinned);
    }

    fn apply_to(unpinned: &mut BTreeSet<String>, id: &str, pinned: bool) {
        if pinned {
            unpinned.remove(id);
        } else {
            unpinned.insert(id.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    #[test]
    fn extensions_are_pinned_until_taken_off() {
        let directory = TemporaryDirectory::new("toolbar-pins");
        let path = directory.path.join("toolbar.json");
        let mut pins = ToolbarPins::load(Some(&path));
        assert!(pins.is_pinned("a@example.org"));
        pins.set_pinned("a@example.org", false).unwrap();
        assert!(!pins.is_pinned("a@example.org"));
        assert!(pins.is_pinned("b@example.org"));

        // NB: The next start reads what was written.
        let pins = ToolbarPins::load(Some(&path));
        assert!(!pins.is_pinned("a@example.org"));
        let mut pins = pins;
        pins.set_pinned("a@example.org", true).unwrap();
        assert!(ToolbarPins::load(Some(&path)).is_pinned("a@example.org"));
    }

    #[test]
    fn a_change_that_cannot_be_written_is_not_kept() {
        let directory = TemporaryDirectory::new("toolbar-pins");
        let path = directory.path.join("toolbar.json");
        // NB: Nothing can replace a directory with the file.
        std::fs::create_dir(&path).unwrap();
        let mut pins = ToolbarPins::load(Some(&path));
        assert!(pins.set_pinned("a@example.org", false).is_err());
        assert!(pins.is_pinned("a@example.org"));
    }

    #[test]
    fn changes_of_other_browsers_are_kept() {
        let directory = TemporaryDirectory::new("toolbar-pins");
        let path = directory.path.join("toolbar.json");
        let mut first = ToolbarPins::load(Some(&path));
        let mut second = ToolbarPins::load(Some(&path));
        first.set_pinned("a@example.org", false).unwrap();
        second.set_pinned("b@example.org", false).unwrap();
        let pins = ToolbarPins::load(Some(&path));
        assert!(!pins.is_pinned("a@example.org"));
        assert!(!pins.is_pinned("b@example.org"));
    }

    #[test]
    fn a_file_that_cannot_be_read_holds_nothing() {
        let directory = TemporaryDirectory::new("toolbar-pins");
        let path = directory.path.join("toolbar.json");
        std::fs::write(&path, "not json").unwrap();
        let mut pins = ToolbarPins::load(Some(&path));
        assert!(pins.is_pinned("a@example.org"));
        pins.set_pinned("a@example.org", false).unwrap();
        assert!(!ToolbarPins::load(Some(&path)).is_pinned("a@example.org"));
        let mut in_memory = ToolbarPins::load(None);
        in_memory.set_pinned("a@example.org", false).unwrap();
        assert!(!in_memory.is_pinned("a@example.org"));
    }
}
