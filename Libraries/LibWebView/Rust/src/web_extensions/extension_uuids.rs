/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The internal UUID of each extension, which is the host of its URLs.
//!
//! An extension's UUID is made at random the first time it loads in a profile, and kept in a file of the profile from
//! then on. Its URLs stay the same across restarts, but differ from one profile to another, so that a website cannot
//! tell which extensions are installed by loading their files from URLs that it knows.
//!
//! An ID is only a string that the package declares, so it says nothing of who made the package. The file also binds
//! each ID to the directory that the extension was first loaded from, and a package in another directory that
//! declares the same ID is refused, so that it never gets the UUID, the storage or the permissions of the extension
//! the user installed. Only the user can undo a binding, which deletes all that was kept for the ID.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Whether the text is a UUID as this makes them: 36 lowercase hexadecimal digits and dashes, in groups of 8-4-4-4-12.
pub fn is_valid_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length
                && group
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

/// Makes a random (version 4) UUID.
pub fn generate_uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the platform CSPRNG fills buffers");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// What the profile keeps for an extension ID.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    uuid: String,
    /// The canonical path of the directory the extension was first loaded from, as the platform encodes it, if it was
    /// loaded since IDs were bound to directories.
    // FIXME: Once extensions can be installed from signed packages, the key that signed a package should be what
    //        proves that it is the extension with its ID, in place of the directory it is in.
    directory: Option<Vec<u8>>,
}

/// Why an extension gets no UUID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UuidError {
    /// The ID belongs to the extension that was first loaded from another directory, whose path this is.
    BoundToAnotherDirectory(String),
    /// The file could not be written.
    Write(String),
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bytes_of_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).ok())
        .collect()
}

fn display_of(directory: &[u8]) -> String {
    String::from_utf8_lossy(directory).into_owned()
}

fn display_path(path: Option<&Path>) -> String {
    path.map(|path| path.display().to_string()).unwrap_or_default()
}

/// The UUIDs of the extensions of a profile, by extension ID, with the directory each ID is bound to.
#[derive(Debug, Default)]
pub struct ExtensionUuids {
    // The file that keeps them, or none to keep them in memory only.
    path: Option<PathBuf>,
    entries: BTreeMap<String, Entry>,
    // UUIDs that tests give extensions, which are never written to the file.
    pinned_uuids: HashMap<String, String>,
}

impl ExtensionUuids {
    /// Reads the UUIDs from the file at the path. A missing file is taken for one with no UUIDs, and entries that are
    /// not valid are dropped. A file that cannot be read or is not a JSON object is an error, so that nothing is ever
    /// written over the UUIDs and bindings it may still hold. An entry that is only a UUID, as the file had before IDs
    /// were bound to directories, is bound to the directory the extension is loaded from next.
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        let text = match path.map(std::fs::read_to_string) {
            None => None,
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Some(Err(error)) => return Err(format!("Could not read {}: {error}", display_path(path))),
            Some(Ok(text)) => Some(text),
        };
        if let Some(text) = text {
            let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(&text) else {
                return Err(format!("{} is not a JSON object", display_path(path)));
            };
            for (id, value) in stored {
                let entry = match value {
                    Value::String(uuid) => Entry { uuid, directory: None },
                    Value::Object(object) => {
                        let Some(Value::String(uuid)) = object.get("uuid") else {
                            continue;
                        };
                        let Some(directory) = object
                            .get("directoryBytes")
                            .and_then(Value::as_str)
                            .and_then(bytes_of_hex)
                        else {
                            continue;
                        };
                        Entry {
                            uuid: uuid.clone(),
                            directory: Some(directory),
                        }
                    }
                    _ => continue,
                };
                if is_valid_uuid(&entry.uuid) && !entries.values().any(|existing| existing.uuid == entry.uuid) {
                    entries.insert(id, entry);
                }
            }
        }
        Ok(Self {
            path: path.map(Path::to_path_buf),
            entries,
            pinned_uuids: HashMap::new(),
        })
    }

    /// Gives the extension with the ID the UUID, which is used in place of any other, and never written to the file.
    pub fn pin(&mut self, id: &str, uuid: &str) -> Result<(), String> {
        if !is_valid_uuid(uuid) {
            return Err(format!("\"{uuid}\" is not a UUID in lowercase"));
        }
        if self
            .pinned_uuids
            .iter()
            .any(|(other_id, other_uuid)| other_uuid == uuid && other_id != id)
        {
            return Err(format!("The UUID {uuid} is pinned for another extension"));
        }
        self.pinned_uuids.insert(id.to_owned(), uuid.to_owned());
        Ok(())
    }

    /// The UUID of the extension with the ID that is loaded from the directory, a canonical path. The ID is bound to
    /// the directory, and gets a UUID, if it has none yet, which is written to the file. An ID that is bound to another
    /// directory gets none.
    pub fn uuid_for(&mut self, id: &str, directory: &Path) -> Result<String, UuidError> {
        let uuid = self.lookup(id, directory)?;
        self.bind(id, directory, &uuid).map_err(UuidError::Write)?;
        Ok(uuid)
    }

    /// The UUID that the extension with the ID that is loaded from the directory, a canonical path, would get from
    /// uuid_for(), without binding anything yet. A new UUID is only kept once bind() is called with it, as when the
    /// extension has loaded.
    pub fn lookup(&self, id: &str, directory: &Path) -> Result<String, UuidError> {
        if let Some(uuid) = self.pinned_uuids.get(id) {
            return Ok(uuid.clone());
        }
        if let Some(entry) = self.entries.get(id) {
            return match &entry.directory {
                Some(bound) if bound.as_slice() != directory.as_os_str().as_encoded_bytes() => {
                    Err(UuidError::BoundToAnotherDirectory(display_of(bound)))
                }
                _ => Ok(entry.uuid.clone()),
            };
        }
        Ok(loop {
            let uuid = generate_uuid();
            if !self.entries.values().any(|existing| existing.uuid == uuid) {
                break uuid;
            }
        })
    }

    /// Binds the ID to the directory with the UUID that lookup() gave, and writes it to the file if that is new. Keeps
    /// nothing if the file cannot be written.
    pub fn bind(&mut self, id: &str, directory: &Path, uuid: &str) -> Result<(), String> {
        if self.pinned_uuids.contains_key(id) {
            return Ok(());
        }
        let entry = Entry {
            uuid: uuid.to_owned(),
            directory: Some(directory.as_os_str().as_encoded_bytes().to_vec()),
        };
        if self.entries.get(id) == Some(&entry) {
            return Ok(());
        }
        let mut entries = self.entries.clone();
        entries.insert(id.to_owned(), entry);
        self.commit(entries)
    }

    /// Forgets the UUID of the extension with the ID, and the directory the ID is bound to, so that the extension is
    /// new to the profile the next time that it loads, from whatever directory. Returns whether there was anything to
    /// forget.
    pub fn forget(&mut self, id: &str) -> Result<bool, String> {
        let mut entries = self.entries.clone();
        if entries.remove(id).is_none() {
            return Ok(false);
        }
        self.commit(entries)?;
        Ok(true)
    }

    /// Writes the entries to the file, and keeps them only if that worked, so that what is in memory never differs
    /// from what the next start will read.
    fn commit(&mut self, entries: BTreeMap<String, Entry>) -> Result<(), String> {
        Self::save(self.path.as_deref(), &entries)?;
        self.entries = entries;
        Ok(())
    }

    fn save(path: Option<&Path>, entries: &BTreeMap<String, Entry>) -> Result<(), String> {
        let Some(path) = path else {
            return Ok(());
        };
        let object: Map<String, Value> = entries
            .iter()
            .map(|(id, entry)| {
                let value = match &entry.directory {
                    // NB: The path is written as the bytes the platform encodes it in, which it may be in no text
                    //     encoding, and as text for people to read.
                    Some(directory) => json!({
                        "uuid": entry.uuid,
                        "directory": display_of(directory),
                        "directoryBytes": hex_of(directory),
                    }),
                    None => Value::String(entry.uuid.clone()),
                };
                (id.clone(), value)
            })
            .collect();
        let text = serde_json::to_string_pretty(&Value::Object(object)).map_err(|error| error.to_string())?;

        let write = || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // The file is replaced whole, so that it is never left half written.
            let temporary_path = path.with_extension("json.tmp");
            std::fs::write(&temporary_path, text)?;
            std::fs::rename(&temporary_path, path)
        };
        write().map_err(|error| format!("Could not write {}: {error}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    #[test]
    fn generated_uuids_are_valid_and_differ() {
        let first = generate_uuid();
        let second = generate_uuid();
        assert!(is_valid_uuid(&first), "{first}");
        assert_ne!(first, second);
        assert_eq!(&first[14..15], "4");
    }

    #[test]
    fn uuids_are_validated() {
        assert!(is_valid_uuid("0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51"));
        assert!(!is_valid_uuid("0B4E6B7A-6C1E-4F43-A8CF-7A5E2F2C8A51"));
        assert!(!is_valid_uuid("0b4e6b7a6c1e4f43a8cf7a5e2f2c8a51"));
        assert!(!is_valid_uuid("{0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51}"));
        assert!(!is_valid_uuid("0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a5g"));
    }

    #[test]
    fn uuids_are_kept_across_loads() {
        let directory = TemporaryDirectory::new("extension-uuids");
        let path = directory.path.join("Extensions").join("uuids.json");

        let a = Path::new("/extensions/a");
        let b = Path::new("/extensions/b");

        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let first = uuids.uuid_for("a@example.com", a).unwrap();
        let second = uuids.uuid_for("b@example.com", b).unwrap();
        assert_ne!(first, second);
        assert_eq!(uuids.uuid_for("a@example.com", a).unwrap(), first);

        let mut reloaded = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(reloaded.uuid_for("a@example.com", a).unwrap(), first);
        assert_eq!(reloaded.uuid_for("b@example.com", b).unwrap(), second);

        // Another profile has a file of its own, and so other UUIDs.
        let mut other_profile = ExtensionUuids::load(Some(&directory.path.join("other.json"))).unwrap();
        assert_ne!(other_profile.uuid_for("a@example.com", a).unwrap(), first);
    }

    #[test]
    fn pinned_uuids_win_and_are_not_written() {
        let directory = TemporaryDirectory::new("extension-uuids-pinned");
        let path = directory.path.join("uuids.json");
        let pinned = "00000000-0000-4000-8000-000000000001";

        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        uuids.pin("a@example.com", pinned).unwrap();
        assert_eq!(uuids.uuid_for("a@example.com", Path::new("/a")).unwrap(), pinned);
        assert!(uuids.pin("b@example.com", pinned).is_err());
        assert!(uuids.pin("b@example.com", "not-a-uuid").is_err());
        assert!(!path.exists());
    }

    #[test]
    fn broken_files_are_taken_for_empty_ones() {
        let directory = TemporaryDirectory::new("extension-uuids-broken");
        let path = directory.path.join("uuids.json");
        std::fs::write(
            &path,
            r#"{ "a@example.com": "not-a-uuid", "b@example.com": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51", "c@example.com": 5 }"#,
        )
        .unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let directory = Path::new("/b");
        assert_eq!(
            uuids.uuid_for("b@example.com", directory).unwrap(),
            "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51"
        );
        assert!(is_valid_uuid(&uuids.uuid_for("a@example.com", directory).unwrap()));
    }

    #[test]
    fn only_a_missing_file_is_taken_for_an_empty_one() {
        let directory = TemporaryDirectory::new("extension-uuids-unreadable");
        let path = directory.path.join("uuids.json");
        assert!(ExtensionUuids::load(Some(&path)).is_ok());

        // A truncated or unreadable file may hold the UUIDs of other extensions, which a save would lose.
        let stored = r#"{ "a@example.com": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51" }"#;
        std::fs::write(&path, &stored[..10]).unwrap();
        assert!(ExtensionUuids::load(Some(&path)).is_err());
        std::fs::write(&path, "[]").unwrap();
        assert!(ExtensionUuids::load(Some(&path)).is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(ExtensionUuids::load(Some(&path)).is_err());
    }

    #[test]
    fn a_change_that_cannot_be_written_is_not_kept() {
        let directory = TemporaryDirectory::new("extension-uuids-unwritable");
        let path = directory.path.join("uuids.json");
        let installed = Path::new("/extensions/installed");
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let uuid = uuids.uuid_for("a@example.com", installed).unwrap();

        // A directory in the way of the temporary file makes every save fail.
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        assert!(matches!(
            uuids.uuid_for("b@example.com", Path::new("/b")),
            Err(UuidError::Write(_))
        ));
        // The binding that was not written was not kept either, so another directory is not refused for it.
        assert!(matches!(
            uuids.uuid_for("b@example.com", Path::new("/c")),
            Err(UuidError::Write(_))
        ));
        assert!(uuids.forget("a@example.com").is_err());
        assert_eq!(uuids.uuid_for("a@example.com", installed).unwrap(), uuid);
        assert!(uuids.uuid_for("a@example.com", Path::new("/impostor")).is_err());
    }

    #[test]
    fn an_id_is_bound_to_the_directory_it_first_loaded_from() {
        let directory = TemporaryDirectory::new("extension-uuids-bound");
        let path = directory.path.join("uuids.json");
        let installed = Path::new("/extensions/installed");
        let impostor = Path::new("/downloads/impostor");

        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let uuid = uuids.uuid_for("a@example.com", installed).unwrap();
        assert_eq!(
            uuids.uuid_for("a@example.com", impostor),
            Err(UuidError::BoundToAnotherDirectory("/extensions/installed".to_owned()))
        );

        // The binding is kept across restarts.
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert!(uuids.uuid_for("a@example.com", impostor).is_err());
        assert_eq!(uuids.uuid_for("a@example.com", installed).unwrap(), uuid);

        // Forgetting the ID makes the extension new, wherever it loads from next, and so it gets a new UUID.
        assert_eq!(uuids.forget("a@example.com"), Ok(true));
        assert_eq!(uuids.forget("a@example.com"), Ok(false));
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let new_uuid = uuids.uuid_for("a@example.com", impostor).unwrap();
        assert_ne!(new_uuid, uuid);
        assert!(uuids.uuid_for("a@example.com", installed).is_err());
    }

    #[test]
    fn an_id_without_a_directory_is_bound_to_the_next_one() {
        let directory = TemporaryDirectory::new("extension-uuids-unbound");
        let path = directory.path.join("uuids.json");
        std::fs::write(&path, r#"{ "a@example.com": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51" }"#).unwrap();

        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(
            uuids.uuid_for("a@example.com", Path::new("/first")).unwrap(),
            "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51"
        );
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert!(uuids.uuid_for("a@example.com", Path::new("/second")).is_err());
        assert!(uuids.uuid_for("a@example.com", Path::new("/first")).is_ok());

        // An entry whose directory cannot be read is dropped, and so binds nothing to the wrong directory.
        std::fs::write(
            &path,
            r#"{ "a@example.com": { "uuid": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51", "directoryBytes": "zz" } }"#,
        )
        .unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_ne!(
            uuids.uuid_for("a@example.com", Path::new("/second")).unwrap(),
            "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_whose_path_is_not_text_is_bound_as_it_is() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let directory = TemporaryDirectory::new("extension-uuids-bytes");
        let path = directory.path.join("uuids.json");
        let first = Path::new(OsStr::from_bytes(b"/extensions/\xff"));
        let second = Path::new(OsStr::from_bytes(b"/extensions/\xfe"));
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let uuid = uuids.uuid_for("a@example.com", first).unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(uuids.uuid_for("a@example.com", first).unwrap(), uuid);
        assert!(uuids.uuid_for("a@example.com", second).is_err());
    }
}
