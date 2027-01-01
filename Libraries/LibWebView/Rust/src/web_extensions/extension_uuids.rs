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

use super::manifest::MAX_VERSION_LENGTH;
use super::profile_files::{self, MissingDirectory};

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
    ak::fill_with_random(&mut bytes);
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
    // Keep path bindings even for verified installs so that a developer load with the same ID cannot reuse
    // the installed extension's storage.
    directory: Option<Vec<u8>>,
    /// Whether the extension is yet to be told that it was installed, which it is once its background page loaded. This
    /// is kept apart from the binding, so that an extension whose binding was written before the browser closed is
    /// told at its next load.
    install_event_pending: bool,
    /// The version of the extension when it was last told all that there was to tell it, from which the next load tells
    /// whether its version changed.
    version: Option<String>,
    /// The filters of the blocking webRequest listeners of the extension's background page, as JSON, which hold
    /// requests at the next start until that page added them again.
    blocking_listeners: Option<String>,
    /// The values that the extension gave settings of the browser, as JSON, which hold from the next start on.
    browser_settings: Option<String>,
}

/// The longest JSON of blocking webRequest listeners that is kept for an extension.
pub const MAX_BLOCKING_LISTENERS_LENGTH: usize = 256 * 1024;

/// Why an extension gets no UUID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UuidError {
    /// The ID belongs to the extension that was first loaded from another directory, whose path this is.
    BoundToAnotherDirectory(String),
    /// Another process of the profile bound the ID to the same directory meanwhile, with another UUID, which is now the
    /// one that lookup() gives.
    BoundMeanwhile(String),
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

/// An ID that was forgotten, with the UUID it had. What was kept for the UUID is deleted, unless another entry of the
/// file still holds the UUID, as a hand edit can make it.
#[derive(Debug, PartialEq, Eq)]
pub struct Forgotten {
    pub uuid: String,
    pub kept_for_another_entry: bool,
}

/// The UUIDs of the extensions of a profile, by extension ID, with the directory each ID is bound to.
#[derive(Debug, Default)]
pub struct ExtensionUuids {
    // The file that keeps them, or none to keep them in memory only.
    path: Option<PathBuf>,
    entries: BTreeMap<String, Entry>,
    // UUIDs that tests give extensions, which are never written to the file.
    pinned_uuids: HashMap<String, String>,
    // The blocking listeners of the extensions with pinned UUIDs, which are never written to the file either.
    pinned_blocking_listeners: HashMap<String, String>,
    // The entries of the file that are not understood, as a newer version or a hand edit may have written them. They
    // are written back as they are, as the UUIDs they may hold still own their site data.
    unknown_entries: Map<String, Value>,
    // Whether the file was there when it was last read.
    file_exists: bool,
}

impl ExtensionUuids {
    /// Reads the UUIDs from the file at the path. A missing file is taken for one with no UUIDs, and entries that are
    /// not understood are ignored, but written back as they are. A file that cannot be read or is not a JSON object is
    /// an error, so that nothing is ever written over the UUIDs and bindings it may still hold. An entry that is only a
    /// UUID, as the file had before IDs were bound to directories, is bound to the directory the extension is loaded
    /// from next.
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let mut uuids = Self {
            path: path.map(Path::to_path_buf),
            ..Self::default()
        };
        uuids.reread()?;
        Ok(uuids)
    }

    // Reads the file again into what is in memory.
    fn read_file(&mut self, path: &Path) -> Result<(), String> {
        let text = match std::fs::read_to_string(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.entries.clear();
                self.unknown_entries.clear();
                self.file_exists = false;
                return Ok(());
            }
            Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
            Ok(text) => text,
        };
        let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(&text) else {
            return Err(format!("{} is not a JSON object", path.display()));
        };
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        let mut unknown_entries = Map::new();
        for (id, value) in stored {
            match Self::entry_of(&value) {
                Some(entry)
                    if is_valid_uuid(&entry.uuid) && !entries.values().any(|existing| existing.uuid == entry.uuid) =>
                {
                    entries.insert(id, entry);
                }
                _ => {
                    unknown_entries.insert(id, value);
                }
            }
        }
        self.entries = entries;
        self.unknown_entries = unknown_entries;
        self.file_exists = true;
        Ok(())
    }

    /// Whether the file was there when it was last read, and every entry of it was understood, so that is_in_use()
    /// tells of every UUID that it binds.
    pub fn knows_every_uuid(&self) -> bool {
        self.file_exists && self.unknown_entries.is_empty()
    }

    // The UUID that an entry of the file holds, whether or not the rest of the entry is understood.
    fn uuid_of(value: &Value) -> Option<&str> {
        match value {
            Value::String(uuid) => Some(uuid),
            Value::Object(object) => object.get("uuid").and_then(Value::as_str),
            _ => None,
        }
    }

    fn entry_of(value: &Value) -> Option<Entry> {
        match value {
            Value::String(uuid) => Some(Entry {
                uuid: uuid.clone(),
                directory: None,
                install_event_pending: false,
                version: None,
                blocking_listeners: None,
                browser_settings: None,
            }),
            Value::Object(object) => {
                let Some(Value::String(uuid)) = object.get("uuid") else {
                    return None;
                };
                let directory = object
                    .get("directoryBytes")
                    .and_then(Value::as_str)
                    .and_then(bytes_of_hex)?;
                Some(Entry {
                    uuid: uuid.clone(),
                    directory: Some(directory),
                    install_event_pending: object.get("installEventPending") == Some(&Value::Bool(true)),
                    version: object
                        .get("version")
                        .and_then(Value::as_str)
                        .filter(|version| version.len() <= MAX_VERSION_LENGTH)
                        .map(str::to_owned),
                    blocking_listeners: object
                        .get("blockingListeners")
                        .and_then(Value::as_str)
                        .filter(|listeners| listeners.len() <= MAX_BLOCKING_LISTENERS_LENGTH)
                        .map(str::to_owned),
                    browser_settings: object.get("browserSettings").and_then(Value::as_str).map(str::to_owned),
                })
            }
            _ => None,
        }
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
        match self.bind(id, directory, &uuid) {
            Err(UuidError::BoundMeanwhile(_)) => {
                let uuid = self.lookup(id, directory)?;
                self.bind(id, directory, &uuid)?;
                Ok(uuid)
            }
            result => result.map(|()| uuid),
        }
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

    /// Reads the file again, so that binding() and is_bound() tell what it holds now.
    pub fn reread(&mut self) -> Result<(), String> {
        if let Some(path) = self.path.clone() {
            self.read_file(&path)?;
        }
        Ok(())
    }

    /// The UUID that the ID is bound to, with the directory it is bound to, if any, as the file held them when it was last
    /// read. A pinned UUID is never bound.
    pub fn binding(&self, id: &str) -> Option<(String, Option<Vec<u8>>)> {
        if self.pinned_uuids.contains_key(id) {
            return None;
        }
        self.entries
            .get(id)
            .map(|entry| (entry.uuid.clone(), entry.directory.clone()))
    }

    /// Whether the extension with the ID is yet to be told that it was installed, as the file held it when it was last
    /// read. One with a pinned UUID always is, as nothing of it is kept.
    pub fn is_install_event_pending(&self, id: &str) -> bool {
        self.pinned_uuids.contains_key(id) || self.entries.get(id).is_some_and(|entry| entry.install_event_pending)
    }

    /// The version that the extension with the ID had when it was last told of its install or update, if the file held
    /// one that is not the version given when it was last read. A pinned UUID has none.
    pub fn version_before(&self, id: &str, version: &str) -> Option<String> {
        if self.pinned_uuids.contains_key(id) {
            return None;
        }
        self.entries
            .get(id)?
            .version
            .clone()
            .filter(|previous| previous != version)
    }

    /// Notes that the extension with the ID, at the version, was told that it was installed or updated, or that there
    /// was nothing to tell it, so that it is not told again.
    pub fn did_deliver_install_event(&mut self, id: &str, version: &str) -> Result<(), String> {
        if self.pinned_uuids.contains_key(id) {
            return Ok(());
        }
        self.update(|entries| {
            let Some(entry) = entries
                .get_mut(id)
                .filter(|entry| entry.install_event_pending || entry.version.as_deref() != Some(version))
            else {
                return Ok(false);
            };
            entry.install_event_pending = false;
            entry.version = Some(version.to_owned());
            Ok(true)
        })
    }

    /// The blocking webRequest listeners that set_blocking_listeners() kept for the extension with the ID.
    pub fn blocking_listeners(&self, id: &str) -> Option<&str> {
        if self.pinned_uuids.contains_key(id) {
            return self.pinned_blocking_listeners.get(id).map(String::as_str);
        }
        self.entries.get(id)?.blocking_listeners.as_deref()
    }

    /// Keeps the JSON of the blocking webRequest listeners of the extension with the ID and the UUID for its next start.
    /// Nothing is kept for an ID that the file does not bind to that UUID, as when another browser of the profile bound
    /// it to another since.
    pub fn set_blocking_listeners(&mut self, id: &str, uuid: &str, listeners: &str) -> Result<(), String> {
        if listeners.len() > MAX_BLOCKING_LISTENERS_LENGTH {
            return Err("The listeners are too long to keep".to_owned());
        }
        if let Some(pinned_uuid) = self.pinned_uuids.get(id) {
            if pinned_uuid == uuid {
                self.pinned_blocking_listeners
                    .insert(id.to_owned(), listeners.to_owned());
            }
            return Ok(());
        }
        self.update(|entries| {
            let Some(entry) = entries
                .get_mut(id)
                .filter(|entry| entry.uuid == uuid && entry.blocking_listeners.as_deref() != Some(listeners))
            else {
                return Ok(false);
            };
            entry.blocking_listeners = Some(listeners.to_owned());
            Ok(true)
        })
    }

    /// The values that set_browser_settings() kept for the extension with the ID and the UUID.
    pub fn browser_settings(&self, id: &str, uuid: &str) -> Option<&str> {
        let entry = self.entries.get(id).filter(|entry| entry.uuid == uuid)?;
        entry.browser_settings.as_deref()
    }

    /// Keeps the values that the extension with the ID gave settings of the browser, as JSON, for its next start, or that
    /// it has none. Nothing is kept for an extension with a pinned UUID, nor for one whose ID has another UUID by now.
    pub fn set_browser_settings(&mut self, id: &str, uuid: &str, settings: Option<&str>) -> Result<(), String> {
        if self.pinned_uuids.contains_key(id) || self.browser_settings(id, uuid) == settings {
            return Ok(());
        }
        self.update(|entries| {
            let Some(entry) = entries.get_mut(id).filter(|entry| entry.uuid == uuid) else {
                return Ok(false);
            };
            entry.browser_settings = settings.map(str::to_owned);
            Ok(true)
        })
    }

    /// Include bindings made by other browsers of the profile since we last read the file.
    /// Keep our own bindings as well, even if another browser just removed one.
    pub(super) fn uuids_for_cache_clear(&self) -> Result<Vec<String>, String> {
        let mut uuids: Vec<_> = self.entries.values().map(|entry| entry.uuid.clone()).collect();
        uuids.extend(self.pinned_uuids.values().cloned());
        if let Some(path) = &self.path {
            let current = Self::load(Some(path))?;
            // Tests with only pinned extensions never create the file.
            let had_file = self.file_exists || !self.entries.is_empty();
            if !current.unknown_entries.is_empty() || (had_file && !current.file_exists) {
                return Err("Cannot determine all extension UUIDs".to_owned());
            }
            uuids.extend(current.entries.into_values().map(|entry| entry.uuid));
        }
        Ok(uuids)
    }

    /// Whether the file binds any ID to the UUID, as it held it when it was last read, or the UUID is pinned.
    pub fn is_in_use(&self, uuid: &str) -> bool {
        self.pinned_uuids.values().any(|pinned| pinned == uuid) || self.entries.values().any(|entry| entry.uuid == uuid)
    }

    /// Whether the file binds the ID to a UUID, as it held it when it was last read. A pinned UUID is never bound.
    pub fn is_bound(&self, id: &str) -> bool {
        !self.pinned_uuids.contains_key(id) && self.entries.contains_key(id)
    }

    /// Binds the ID to the directory with the UUID that lookup() gave, and writes it to the file if that is new. Keeps
    /// nothing if the file cannot be written.
    pub fn bind(&mut self, id: &str, directory: &Path, uuid: &str) -> Result<(), UuidError> {
        if self.pinned_uuids.contains_key(id) {
            return Ok(());
        }
        let entry = Entry {
            uuid: uuid.to_owned(),
            directory: Some(directory.as_os_str().as_encoded_bytes().to_vec()),
            install_event_pending: true,
            version: None,
            blocking_listeners: None,
            browser_settings: None,
        };
        // NB: A UUID that lookup() took from the file is one that another process may have forgotten since. It is never
        //     bound again, so that what is left of its site data stays without an owner, and the start of the browser
        //     that owns the profile deletes it.
        let was_bound = self.entries.get(id).is_some_and(|existing| existing.uuid == uuid);
        let mut bound_to_this_directory = false;
        let result = self.update(|entries| {
            // NB: Another process of the profile may have bound the ID, or given out the UUID, since lookup().
            if was_bound && !entries.contains_key(id) {
                bound_to_this_directory = true;
                return Err(format!("Another process forgot the extension ID {id} meanwhile"));
            }
            match entries.get(id) {
                Some(existing) if existing.uuid == entry.uuid && existing.directory == entry.directory => {
                    return Ok(false);
                }
                Some(existing) if existing.uuid != entry.uuid || existing.directory.is_some() => {
                    bound_to_this_directory = existing.directory == entry.directory;
                    return Err(format!("Another process bound the extension ID {id} meanwhile"));
                }
                _ => {}
            }
            if entries
                .iter()
                .any(|(other_id, other)| other.uuid == entry.uuid && other_id != id)
            {
                return Err(format!(
                    "Another process gave the UUID {uuid} to another extension meanwhile"
                ));
            }
            // NB: An extension that loaded before IDs were bound to directories was told that it was installed then.
            let install_event_pending = entries.get(id).is_none();
            entries.insert(
                id.to_owned(),
                Entry {
                    install_event_pending,
                    ..entry.clone()
                },
            );
            Ok(true)
        });
        result.map_err(|message| {
            if bound_to_this_directory {
                UuidError::BoundMeanwhile(message)
            } else {
                UuidError::Write(message)
            }
        })
    }

    /// Forgets the UUID of the extension with the ID, and the directory the ID is bound to, so that the extension is
    /// new to the profile the next time that it loads, from whatever directory. Returns what was forgotten, if there
    /// was anything to forget. Under the lock of the file, so that no other process of the profile binds the ID
    /// meanwhile, what was kept for the UUID is deleted first, and a failure to delete it leaves the UUID for the next
    /// attempt.
    pub fn forget(
        &mut self,
        id: &str,
        delete_what_was_kept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Option<Forgotten>, String> {
        self.forget_if(id, |_| true, delete_what_was_kept)
    }

    /// Unpins the UUID of the extension with the ID, once what was kept for it is deleted, and returns it. A pinned
    /// UUID is never in the file, so this leaves what the file binds the ID to for forget().
    pub fn unpin(
        &mut self,
        id: &str,
        delete_what_was_kept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Option<String>, String> {
        let Some(uuid) = self.pinned_uuids.get(id).cloned() else {
            return Ok(None);
        };
        delete_what_was_kept(&uuid)?;
        self.pinned_uuids.remove(id);
        self.pinned_blocking_listeners.remove(id);
        Ok(Some(uuid))
    }

    /// Forgets the UUID of the extension with the ID as forget() does, but only if the ID is bound to the directory, a
    /// canonical path, so that what another extension with the ID uses is kept.
    pub fn forget_if_bound_to(
        &mut self,
        id: &str,
        directory: &Path,
        delete_what_was_kept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Option<Forgotten>, String> {
        let directory = directory.as_os_str().as_encoded_bytes();
        self.forget_if(
            id,
            |entry| entry.directory.as_deref() == Some(directory),
            delete_what_was_kept,
        )
    }

    /// Forgets the UUID of the extension with the ID as forget() does, but only if the file still binds the ID to the
    /// UUID and the directory that binding() gave, so that what another browser of the profile bound since is kept.
    pub fn forget_if_binding_is(
        &mut self,
        id: &str,
        uuid: &str,
        directory: Option<&[u8]>,
        delete_what_was_kept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Option<Forgotten>, String> {
        self.forget_if(
            id,
            |entry| entry.uuid == uuid && entry.directory.as_deref() == directory,
            delete_what_was_kept,
        )
    }

    fn forget_if(
        &mut self,
        id: &str,
        condition: impl Fn(&Entry) -> bool,
        delete_what_was_kept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Option<Forgotten>, String> {
        let Some(path) = self.path.clone() else {
            let Some(entry) = self.entries.get(id).filter(|entry| condition(entry)) else {
                return Ok(None);
            };
            let uuid = entry.uuid.clone();
            delete_what_was_kept(&uuid)?;
            self.entries.remove(id);
            return Ok(Some(Forgotten {
                uuid,
                kept_for_another_entry: false,
            }));
        };
        // NB: A file that holds nothing to forget is not locked, so that forgetting writes nothing to a new profile.
        self.read_file(&path)?;
        if !self.entries.get(id).is_some_and(&condition) {
            return Ok(None);
        }

        // NB: The lock is released when it is dropped, as when this returns.
        let _lock = profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Create)?;
        self.read_file(&path)?;
        let mut entries = self.entries.clone();
        if !entries.get(id).is_some_and(&condition) {
            return Ok(None);
        }
        let Some(entry) = entries.remove(id) else {
            return Ok(None);
        };
        // NB: An entry that is not understood, as a hand edit that gives the UUID to a second ID, binds the UUID once
        //     it is understood, so what was kept for the UUID stays while one holds it.
        let kept_for_another_entry = self
            .unknown_entries
            .values()
            .any(|value| Self::uuid_of(value) == Some(entry.uuid.as_str()));
        if !kept_for_another_entry {
            delete_what_was_kept(&entry.uuid)?;
        }
        Self::save(Some(&path), &entries, &self.unknown_entries)?;
        self.entries = entries;
        Ok(Some(Forgotten {
            uuid: entry.uuid,
            kept_for_another_entry,
        }))
    }

    /// Changes the entries as the file holds them right then, and keeps what it then holds only if writing it worked,
    /// so that what is in memory never differs from what the next start will read. The change says whether it changed
    /// anything, and only then is the file written, under a lock that other processes of the profile take too, so
    /// that none drops what another bound.
    fn update(
        &mut self,
        mut change: impl FnMut(&mut BTreeMap<String, Entry>) -> Result<bool, String>,
    ) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            let mut entries = self.entries.clone();
            change(&mut entries)?;
            self.entries = entries;
            return Ok(());
        };
        // NB: What is in memory is what the file holds, even when the change fails.
        // NB: The file is replaced whole on each write, so it can be read without the lock.
        self.read_file(&path)?;
        if !change(&mut self.entries.clone())? {
            return Ok(());
        }

        // NB: The lock is released when it is dropped, as when this returns.
        let lock = profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Create)?;
        self.read_file(&path)?;
        let mut entries = self.entries.clone();
        if change(&mut entries)? {
            Self::save(Some(&path), &entries, &self.unknown_entries)?;
        }
        drop(lock);
        self.entries = entries;
        Ok(())
    }

    fn save(
        path: Option<&Path>,
        entries: &BTreeMap<String, Entry>,
        unknown_entries: &Map<String, Value>,
    ) -> Result<(), String> {
        let Some(path) = path else {
            return Ok(());
        };
        let mut object: Map<String, Value> = entries
            .iter()
            .map(|(id, entry)| {
                let value = match &entry.directory {
                    // NB: The path is written as the bytes the platform encodes it in, which it may be in no text
                    //     encoding, and as text for people to read.
                    Some(directory) => {
                        let mut value = json!({
                            "uuid": entry.uuid,
                            "directory": display_of(directory),
                            "directoryBytes": hex_of(directory),
                        });
                        if entry.install_event_pending {
                            value["installEventPending"] = Value::Bool(true);
                        }
                        if let Some(version) = &entry.version {
                            value["version"] = Value::String(version.clone());
                        }
                        if let Some(listeners) = &entry.blocking_listeners {
                            value["blockingListeners"] = Value::String(listeners.clone());
                        }
                        if let Some(settings) = &entry.browser_settings {
                            value["browserSettings"] = Value::String(settings.clone());
                        }
                        value
                    }
                    None => Value::String(entry.uuid.clone()),
                };
                (id.clone(), value)
            })
            .collect();
        for (id, value) in unknown_entries {
            if !object.contains_key(id) {
                object.insert(id.clone(), value.clone());
            }
        }
        let text = serde_json::to_string_pretty(&Value::Object(object)).map_err(|error| error.to_string())?;

        profile_files::replace(path, text.as_bytes(), MissingDirectory::Create)
            .map_err(|error| format!("Could not write {}: {error}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    fn forgotten_with_data_deleted(uuid: &str) -> Forgotten {
        Forgotten {
            uuid: uuid.to_owned(),
            kept_for_another_entry: false,
        }
    }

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
    fn cache_clearing_keeps_bound_and_pinned_extension_sites() {
        let directory = TemporaryDirectory::new("extension-cache-uuids");
        let path = directory.path.join("uuids.json");
        let mut first = ExtensionUuids::load(Some(&path)).unwrap();
        let bound = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        let pinned = generate_uuid();
        first.pin("pinned@example.com", &pinned).unwrap();
        let mut other = ExtensionUuids::load(Some(&path)).unwrap();
        let recent = other.uuid_for("b@example.com", Path::new("/b")).unwrap();
        let uuids = first.uuids_for_cache_clear().unwrap();
        assert!(uuids.contains(&bound));
        assert!(uuids.contains(&pinned));
        assert!(uuids.contains(&recent));

        std::fs::write(&path, r#"{"c@example.com": 5}"#).unwrap();
        assert!(first.uuids_for_cache_clear().is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(first.uuids_for_cache_clear().is_err());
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
    fn blocking_listeners_are_kept_for_bound_and_pinned_ids_only() {
        let directory = TemporaryDirectory::new("extension-uuids-listeners");
        let path = directory.path.join("uuids.json");
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let a = uuids.uuid_for("a@example.com", Path::new("/extensions/a")).unwrap();
        uuids.set_blocking_listeners("a@example.com", &a, "[1]").unwrap();
        // NB: An instance of the extension with another UUID, as one that another browser of the profile replaced,
        //     keeps nothing.
        uuids
            .set_blocking_listeners("a@example.com", &generate_uuid(), "[4]")
            .unwrap();
        uuids
            .set_blocking_listeners("unbound@example.com", &generate_uuid(), "[2]")
            .unwrap();
        let pinned = generate_uuid();
        uuids.pin("pinned@example.com", &pinned).unwrap();
        uuids
            .set_blocking_listeners("pinned@example.com", &pinned, "[3]")
            .unwrap();
        assert_eq!(uuids.blocking_listeners("pinned@example.com"), Some("[3]"));
        let too_long = "x".repeat(MAX_BLOCKING_LISTENERS_LENGTH + 1);
        assert!(uuids.set_blocking_listeners("a@example.com", &a, &too_long).is_err());

        // NB: Another browser of the profile may have kept other listeners since this one last read the file.
        let mut other_browser = ExtensionUuids::load(Some(&path)).unwrap();
        other_browser
            .set_blocking_listeners("a@example.com", &a, "[5]")
            .unwrap();
        uuids.set_blocking_listeners("a@example.com", &a, "[1]").unwrap();

        let reloaded = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(reloaded.blocking_listeners("a@example.com"), Some("[1]"));
        assert_eq!(reloaded.blocking_listeners("unbound@example.com"), None);
        assert_eq!(reloaded.blocking_listeners("pinned@example.com"), None);
    }

    #[test]
    fn an_install_event_stays_pending_until_it_is_delivered() {
        let directory = TemporaryDirectory::new("extension-uuids");
        let path = directory.path.join("uuids.json");
        let a = Path::new("/extensions/a");

        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        uuids.uuid_for("a@example.com", a).unwrap();
        assert!(uuids.is_install_event_pending("a@example.com"));
        // NB: The browser may close before the event is delivered.
        let mut reloaded = ExtensionUuids::load(Some(&path)).unwrap();
        assert!(reloaded.is_install_event_pending("a@example.com"));
        reloaded.did_deliver_install_event("a@example.com", "1").unwrap();
        assert!(!reloaded.is_install_event_pending("a@example.com"));
        let mut reloaded = ExtensionUuids::load(Some(&path)).unwrap();
        assert!(!reloaded.is_install_event_pending("a@example.com"));
        reloaded.uuid_for("a@example.com", a).unwrap();
        assert!(!reloaded.is_install_event_pending("a@example.com"));

        // An extension that loaded before IDs were bound to directories was told then.
        std::fs::write(&path, r#"{ "b@example.com": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51" }"#).unwrap();
        let mut legacy = ExtensionUuids::load(Some(&path)).unwrap();
        legacy.uuid_for("b@example.com", a).unwrap();
        assert!(!legacy.is_install_event_pending("b@example.com"));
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

        // A directory in the way of the lock makes every change fail.
        std::fs::remove_file(path.with_extension("json.lock")).unwrap();
        std::fs::create_dir(path.with_extension("json.lock")).unwrap();
        assert!(matches!(
            uuids.uuid_for("b@example.com", Path::new("/b")),
            Err(UuidError::Write(_))
        ));
        // The binding that was not written was not kept either, so another directory is not refused for it.
        assert!(matches!(
            uuids.uuid_for("b@example.com", Path::new("/c")),
            Err(UuidError::Write(_))
        ));
        assert!(
            uuids
                .forget("a@example.com", |_| panic!("deleted without the lock"))
                .is_err()
        );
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
        assert_eq!(
            uuids.forget("a@example.com", |_| Ok(())),
            Ok(Some(forgotten_with_data_deleted(&uuid)))
        );
        assert_eq!(uuids.forget("a@example.com", |_| Ok(())), Ok(None));
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let new_uuid = uuids.uuid_for("a@example.com", impostor).unwrap();
        assert_ne!(new_uuid, uuid);
        assert!(uuids.uuid_for("a@example.com", installed).is_err());
    }

    #[test]
    fn processes_of_one_profile_keep_what_the_others_bound() {
        let directory = TemporaryDirectory::new("extension-uuids-shared");
        let path = directory.path.join("uuids.json");
        let mut first = ExtensionUuids::load(Some(&path)).unwrap();
        let mut second = ExtensionUuids::load(Some(&path)).unwrap();
        let mut third = ExtensionUuids::load(Some(&path)).unwrap();

        let a = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        let b = second.uuid_for("b@example.com", Path::new("/b")).unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(uuids.uuid_for("a@example.com", Path::new("/a")).unwrap(), a);
        assert_eq!(uuids.uuid_for("b@example.com", Path::new("/b")).unwrap(), b);

        // The third process did not see the first bind the ID, but the file it writes to did.
        assert!(matches!(
            third.uuid_for("a@example.com", Path::new("/impostor")),
            Err(UuidError::Write(_))
        ));
        assert!(third.uuid_for("a@example.com", Path::new("/impostor")).is_err());
        assert_eq!(third.uuid_for("a@example.com", Path::new("/a")).unwrap(), a);
        // The first process forgets the binding that the file holds, which it had not read yet, and deletes what was
        // kept for that one.
        let mut deleted = None;
        let forgotten = first.forget("b@example.com", |uuid| {
            deleted = Some(uuid.to_owned());
            Ok(())
        });
        assert_eq!(forgotten, Ok(Some(forgotten_with_data_deleted(&b))));
        assert_eq!(deleted, Some(b.clone()));
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_ne!(uuids.uuid_for("b@example.com", Path::new("/other")).unwrap(), b);
    }

    #[test]
    fn a_binding_that_another_process_changed_is_not_taken_as_it_was() {
        let directory = TemporaryDirectory::new("extension-uuids-rebound");
        let path = directory.path.join("uuids.json");
        let mut first = ExtensionUuids::load(Some(&path)).unwrap();
        let uuid = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        let mut second = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(
            second.forget("a@example.com", |_| Ok(())),
            Ok(Some(forgotten_with_data_deleted(&uuid)))
        );
        assert_ne!(second.uuid_for("a@example.com", Path::new("/b")).unwrap(), uuid);

        assert!(matches!(
            first.uuid_for("a@example.com", Path::new("/a")),
            Err(UuidError::Write(_))
        ));
        assert_eq!(
            first.uuid_for("a@example.com", Path::new("/a")),
            Err(UuidError::BoundToAnotherDirectory("/b".to_owned()))
        );
    }

    #[test]
    fn an_id_that_another_process_bound_to_the_same_directory_meanwhile_gets_its_uuid() {
        let directory = TemporaryDirectory::new("extension-uuids-bound-meanwhile");
        let path = directory.path.join("uuids.json");
        let mut first = ExtensionUuids::load(Some(&path)).unwrap();
        let mut second = ExtensionUuids::load(Some(&path)).unwrap();
        let mut third = ExtensionUuids::load(Some(&path)).unwrap();

        let looked_up = second.lookup("a@example.com", Path::new("/a")).unwrap();
        let bound = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        assert!(matches!(
            second.bind("a@example.com", Path::new("/a"), &looked_up),
            Err(UuidError::BoundMeanwhile(_))
        ));
        assert_eq!(second.lookup("a@example.com", Path::new("/a")), Ok(bound.clone()));

        // uuid_for() looks the UUID up once more by itself.
        assert_eq!(third.uuid_for("a@example.com", Path::new("/a")), Ok(bound));
    }

    #[test]
    fn a_lock_that_another_process_keeps_is_given_up_on() {
        let directory = TemporaryDirectory::new("extension-uuids-kept-lock");
        let path = directory.path.join("uuids.json");
        let kept_lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("json.lock"))
            .unwrap();
        kept_lock.lock().unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert!(matches!(
            uuids.uuid_for("a@example.com", Path::new("/a")),
            Err(UuidError::Write(_))
        ));
        assert!(!path.exists());

        drop(kept_lock);
        assert!(uuids.uuid_for("a@example.com", Path::new("/a")).is_ok());
        assert!(path.exists());
    }

    #[test]
    fn forgetting_what_the_file_does_not_hold_writes_nothing() {
        let directory = TemporaryDirectory::new("extension-uuids-forget-nothing");
        let path = directory.path.join("profile/uuids.json");
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(uuids.forget("a@example.com", |_| Ok(())), Ok(None));
        assert!(!directory.path.join("profile").exists());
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

    #[test]
    fn a_uuid_that_another_process_forgot_is_never_bound_again() {
        let directory = TemporaryDirectory::new("extension-uuids-forgotten-elsewhere");
        let path = directory.path.join("uuids.json");
        let mut first = ExtensionUuids::load(Some(&path)).unwrap();
        let uuid = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        assert!(first.is_in_use(&uuid));

        // The first process still has the binding in memory when the second one forgets it.
        let mut second = ExtensionUuids::load(Some(&path)).unwrap();
        assert_eq!(
            second.forget("a@example.com", |_| Ok(())),
            Ok(Some(forgotten_with_data_deleted(&uuid)))
        );
        assert_eq!(first.lookup("a@example.com", Path::new("/a")), Ok(uuid.clone()));
        assert!(matches!(
            first.bind("a@example.com", Path::new("/a"), &uuid),
            Err(UuidError::BoundMeanwhile(_))
        ));
        assert!(!first.is_in_use(&uuid));

        let new_uuid = first.uuid_for("a@example.com", Path::new("/a")).unwrap();
        assert_ne!(new_uuid, uuid);
        second.reread().unwrap();
        assert!(second.is_in_use(&new_uuid));
        assert!(!second.is_in_use(&uuid));
    }

    #[test]
    fn a_pinned_uuid_is_in_use_until_it_is_unpinned() {
        let mut uuids = ExtensionUuids::load(None).unwrap();
        let uuid = "00000000-0000-4000-8000-0000000000aa";
        uuids.pin("a@example.com", uuid).unwrap();
        assert!(uuids.is_in_use(uuid));

        // Each unpin deletes what was kept for it, as the extension may have been pinned to it again since.
        for _ in 0..2 {
            let mut deleted = Vec::new();
            let forgotten = uuids.unpin("a@example.com", |uuid| {
                deleted.push(uuid.to_owned());
                Ok(())
            });
            assert_eq!(forgotten, Ok(Some(uuid.to_owned())));
            assert_eq!(deleted, [uuid]);
            assert!(!uuids.is_in_use(uuid));
            uuids.pin("a@example.com", uuid).unwrap();
        }
    }

    #[test]
    fn entries_that_are_not_understood_are_kept_and_tell_that_not_every_uuid_is_known() {
        let directory = TemporaryDirectory::new("extension-uuids-unknown");
        let path = directory.path.join("uuids.json");
        assert!(!ExtensionUuids::load(Some(&path)).unwrap().knows_every_uuid());
        assert!(!ExtensionUuids::load(None).unwrap().knows_every_uuid());

        let known = r#""a@example.com": "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51""#;
        std::fs::write(&path, format!("{{ {known} }}")).unwrap();
        assert!(ExtensionUuids::load(Some(&path)).unwrap().knows_every_uuid());

        for unknown in [
            r#"{ "uuid": "00000000-0000-4000-8000-0000000000aa", "directory": "/b" }"#,
            r#"{ "uuid": "00000000-0000-4000-8000-0000000000aa", "directoryBytes": "2f6" }"#,
            r#"{ "id": "00000000-0000-4000-8000-0000000000aa" }"#,
            r#""00000000-0000-4000-8000-0000000000AA""#,
            r#""0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51""#,
            "2",
            "[]",
        ] {
            std::fs::write(&path, format!(r#"{{ {known}, "b@example.com": {unknown} }}"#)).unwrap();
            let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
            assert!(!uuids.knows_every_uuid(), "{unknown}");

            // A write keeps what it does not understand as it was.
            uuids.uuid_for("c@example.com", Path::new("/c")).unwrap();
            let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(stored["b@example.com"], serde_json::from_str::<Value>(unknown).unwrap());
            assert!(stored["c@example.com"].is_object());
            assert!(uuids.forget("c@example.com", |_| Ok(())).unwrap().is_some());
            let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(stored["b@example.com"], serde_json::from_str::<Value>(unknown).unwrap());
            uuids.reread().unwrap();
            assert!(!uuids.knows_every_uuid());
        }
    }

    #[test]
    fn a_uuid_that_another_entry_holds_keeps_what_was_kept_for_it() {
        let directory = TemporaryDirectory::new("extension-uuids-shared-uuid");
        let path = directory.path.join("uuids.json");
        let uuid = "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51";
        std::fs::write(
            &path,
            format!(r#"{{ "a@example.com": "{uuid}", "b@example.com": "{uuid}" }}"#),
        )
        .unwrap();
        let mut uuids = ExtensionUuids::load(Some(&path)).unwrap();
        let (forgotten_id, other_id) = if uuids.is_bound("a@example.com") {
            ("a@example.com", "b@example.com")
        } else {
            ("b@example.com", "a@example.com")
        };

        // The ID is forgotten, but what was kept for the UUID stays for the other entry, which binds it from now on.
        let mut deleted = false;
        let result = uuids.forget(forgotten_id, |_| {
            deleted = true;
            Ok(())
        });
        assert_eq!(
            result,
            Ok(Some(Forgotten {
                uuid: uuid.to_owned(),
                kept_for_another_entry: true,
            }))
        );
        assert!(!deleted);
        let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(stored.get(forgotten_id).is_none());
        assert_eq!(stored[other_id], Value::String(uuid.to_owned()));
        uuids.reread().unwrap();
        assert!(uuids.is_bound(other_id));
        assert!(uuids.knows_every_uuid());

        // Forgetting the other ID now deletes what was kept.
        assert_eq!(
            uuids.forget(other_id, |_| Ok(())),
            Ok(Some(forgotten_with_data_deleted(uuid)))
        );
    }
}
