/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The storage areas of an extension, which the Hub keeps: storage.local and storage.sync in files of the profile, and
//! storage.session in memory, for as long as the extension is loaded.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage
//!
//! A value is either JSON or a base64-encoded structured clone. Large values of an area with a file stay in the
//! file, and the Hub only keeps where they are there, so that an extension that stores much does not take as much
//! memory. The quotas count a key and the JSON of its value, including any base64 encoding.
//!
//! Another process of the profile can change an area's file, so each call to an area with a file takes the file's
//! lock, and works on what the file holds right then, which it reads again if the file was replaced since it last
//! did. The directory of the files is made as the extension loads, and a call fails once it is gone, as when the
//! extension was forgotten meanwhile, rather than make it again.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hasher};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::profile_files::{self, FileLock, MissingDirectory};
use super::resource_path::{self, ResourcePathError};

/// The quotas of a storage area, which the page sees as the constants of the area's object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Quotas {
    bytes: usize,
    bytes_per_item: Option<usize>,
    items: Option<usize>,
}

// https://developer.chrome.com/docs/extensions/reference/api/storage#property-local
const LOCAL_QUOTA_BYTES: usize = 10 * 1024 * 1024;
// https://developer.chrome.com/docs/extensions/reference/api/storage#property-sync
const SYNC_QUOTAS: Quotas = Quotas {
    bytes: 100 * 1024,
    bytes_per_item: Some(8 * 1024),
    items: Some(512),
};
// https://developer.chrome.com/docs/extensions/reference/api/storage#property-session
pub(super) const SESSION_QUOTA_BYTES: usize = 10 * 1024 * 1024;
/// How much an extension with the unlimitedStorage permission may keep in storage.local. Other browsers bound it only by
/// the disk; a bound keeps one extension from filling the disk, and the memory of the Hub, which holds all of the items
/// as it writes them.
// FIXME: Write only the items that change, and not on the event loop, so that a large area does not cost a rewrite of
//        its file on each change.
const UNLIMITED_STORAGE_BYTES: usize = 256 * 1024 * 1024;

/// A storage area of the API.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AreaName {
    Local,
    Sync,
    Session,
}

impl AreaName {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "local" => Some(Self::Local),
            "sync" => Some(Self::Sync),
            "session" => Some(Self::Session),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Sync => "sync",
            Self::Session => "session",
        }
    }

    fn quotas(self) -> Quotas {
        match self {
            Self::Local => Quotas {
                bytes: LOCAL_QUOTA_BYTES,
                bytes_per_item: None,
                items: None,
            },
            // NB: storage.sync keeps its items on this device only, as storage.local does, under the quotas that
            //     extensions expect of it.
            Self::Sync => SYNC_QUOTAS,
            Self::Session => Quotas {
                bytes: SESSION_QUOTA_BYTES,
                bytes_per_item: None,
                items: None,
            },
        }
    }
}

/// Which contexts may use a storage area: the extension's own pages only, or its content scripts too.
/// https://developer.chrome.com/docs/extensions/reference/api/storage#type-AccessLevel
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessLevel {
    TrustedContexts,
    TrustedAndUntrustedContexts,
}

impl AccessLevel {
    pub fn parse(level: &str) -> Option<Self> {
        match level {
            "TRUSTED_CONTEXTS" => Some(Self::TrustedContexts),
            "TRUSTED_AND_UNTRUSTED_CONTEXTS" => Some(Self::TrustedAndUntrustedContexts),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TrustedContexts => "TRUSTED_CONTEXTS",
            Self::TrustedAndUntrustedContexts => "TRUSTED_AND_UNTRUSTED_CONTEXTS",
        }
    }

    // INTEROP: storage.session holds what an extension keeps from the processes of web pages, where content scripts
    //          run, unless the extension opens it to them.
    fn default_of(area: AreaName) -> Self {
        match area {
            AreaName::Local | AreaName::Sync => Self::TrustedAndUntrustedContexts,
            AreaName::Session => Self::TrustedContexts,
        }
    }
}

/// The file in the storage directory of an extension that keeps the access levels it set, as other browsers keep them
/// across restarts too.
const ACCESS_LEVELS_FILE: &str = "access-levels.json";

/// The constants of each storage area's object, as JSON for the pages of the extension.
pub fn quota_constants() -> Value {
    let mut constants = Map::new();
    for area in [AreaName::Local, AreaName::Sync, AreaName::Session] {
        let quotas = area.quotas();
        let mut object = Map::new();
        object.insert("QUOTA_BYTES".to_owned(), json!(quotas.bytes));
        if let Some(bytes_per_item) = quotas.bytes_per_item {
            object.insert("QUOTA_BYTES_PER_ITEM".to_owned(), json!(bytes_per_item));
        }
        if let Some(items) = quotas.items {
            object.insert("MAX_ITEMS".to_owned(), json!(items));
        }
        constants.insert(area.as_str().to_owned(), Value::Object(object));
    }
    Value::Object(constants)
}

/// What a request to a storage area did.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The call resolves with the JSON.
    Result(String),
    /// The call resolves with nothing. If items changed, storage.onChanged fires with these arguments, as JSON.
    Changed(Option<String>),
}

fn json_string(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// The largest JSON of a value that is kept in memory if it is in a file too, in bytes.
const LARGEST_VALUE_IN_MEMORY: usize = 16 * 1024;

/// The JSON of a value.
#[derive(Clone, Debug)]
enum StoredValue {
    InMemory(String),
    /// The bytes at the offset in the file that the items were last read from or written to, and their hash.
    InFile {
        offset: u64,
        length: usize,
        hash: u64,
    },
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

impl StoredValue {
    /// The value whose JSON is at the offset in the file of the area.
    fn at(offset: usize, value_json: Cow<'_, str>) -> Self {
        if value_json.len() <= LARGEST_VALUE_IN_MEMORY {
            return Self::InMemory(value_json.into_owned());
        }
        Self::InFile {
            offset: offset as u64,
            length: value_json.len(),
            hash: hash_of(value_json.as_bytes()),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::InMemory(value_json) => value_json.len(),
            Self::InFile { length, .. } => *length,
        }
    }
}

/// Why a value could not be read from the file of its area.
#[derive(Debug, PartialEq)]
enum ReadError {
    /// The file does not have the value where it was, so it is not the one that the items were read from.
    FileChanged,
    Failed(String),
}

impl From<String> for ReadError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

/// Reads the values of an area that are in its file, which it opens for the first of them. The caller holds the lock of
/// the area, so nothing replaces the file meanwhile.
struct ValueReader {
    path: Option<PathBuf>,
    file: Option<File>,
}

impl ValueReader {
    fn new(path: Option<PathBuf>) -> Self {
        Self { path, file: None }
    }

    /// The JSON of the value of the key.
    fn read<'a>(&mut self, key: &str, value: &'a StoredValue) -> Result<Cow<'a, str>, ReadError> {
        let (offset, length, hash) = match value {
            StoredValue::InMemory(value_json) => return Ok(Cow::Borrowed(value_json)),
            StoredValue::InFile { offset, length, hash } => (*offset, *length, *hash),
        };
        let path = self.path.as_ref().expect("only an area with a file has values in it");
        let read_error = |error: std::io::Error| match error.kind() {
            ErrorKind::UnexpectedEof => ReadError::FileChanged,
            // NB: The key tells the extension what to remove if the value stays unreadable, as every change of the area
            //     needs the values that it does not touch.
            _ => {
                let message = format!("The value of {} could not be read", json_string(key));
                ReadError::Failed(file_error(&message, path, error))
            }
        };
        if self.file.is_none() {
            self.file = Some(File::open(path).map_err(read_error)?);
        }
        let file = self.file.as_mut().expect("the file was opened");
        let mut bytes = vec![0; length];
        file.seek(SeekFrom::Start(offset)).map_err(read_error)?;
        file.read_exact(&mut bytes).map_err(read_error)?;
        // NB: The stamp of a file can be that of the one it replaced, where the time of a file is coarse.
        if hash_of(&bytes) != hash {
            return Err(ReadError::FileChanged);
        }
        let value_json = String::from_utf8(bytes).map_err(|_| ReadError::FileChanged)?;
        Ok(Cow::Owned(value_json))
    }
}

/// The representation of an item is separate from its value. No string, object or key of the extension itself
/// can be mistaken for a structured clone, including in an existing profile.
#[derive(Debug)]
struct Item<T> {
    data: T,
    structured: bool,
}

impl<T> Item<T> {
    fn new(data: T, structured: bool) -> Self {
        Self { data, structured }
    }
}

impl Item<StoredValue> {
    // A null among the encoded strings stands for undefined. It is small enough to always be in memory.
    fn is_undefined(&self) -> bool {
        self.structured && matches!(&self.data, StoredValue::InMemory(text) if text == "null")
    }
}

type StoredItems = BTreeMap<String, Item<StoredValue>>;
type ReplacedItems = Vec<(String, Option<Item<StoredValue>>)>;
type PendingChanges = Vec<(String, Option<Item<String>>)>;

/// Both the file and the API carry an object of JSON items, or a pair of objects with the structured clones in
/// the second. Keep the existing format as long as all of the items are JSON.
struct ItemGroups<'a> {
    json: &'a Map<String, Value>,
    clones: Option<&'a Map<String, Value>>,
}

impl<'a> ItemGroups<'a> {
    fn parse(value: &'a Value) -> Option<Self> {
        match value {
            Value::Object(json) => Some(Self { json, clones: None }),
            Value::Array(groups) => {
                let [Value::Object(json), Value::Object(clones)] = groups.as_slice() else {
                    return None;
                };
                if clones
                    .iter()
                    .any(|(key, value)| json.contains_key(key) || !(value.is_string() || value.is_null()))
                {
                    return None;
                }
                Some(Self {
                    json,
                    clones: Some(clones),
                })
            }
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<(&Value, bool)> {
        if let Some(value) = self.json.get(key) {
            Some((value, false))
        } else {
            Some((self.clones?.get(key)?, true))
        }
    }

    fn entries(&self) -> impl Iterator<Item = (&String, &Value, bool)> {
        let json = self.json.iter().map(|(key, value)| (key, value, false));
        let clones = self.clones.into_iter().flatten().map(|(key, value)| (key, value, true));
        json.chain(clones)
    }
}

#[derive(Debug, Default)]
struct Items {
    values: StoredItems,
    bytes_in_use: usize,
}

/// The size of an item, for the quotas and getBytesInUse(): the length of its key and of the JSON of its value, in bytes
/// of UTF-8.
// INTEROP: The key counts without the quotes and escapes that it has in JSON, as in other browsers.
fn item_size(key: &str, value_length: usize) -> usize {
    key.len() + value_length
}

impl Items {
    /// The items of a file that holds the text.
    fn parse(text: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(text).ok()?;
        let groups = ItemGroups::parse(&value)?;
        let mut items = Self::default();
        // NB: The browser writes the items in the order of their keys, without spaces. In a file that something else
        //     wrote in another form, the values from there on are not found where they would be, and stay in memory.
        let mut rest = match (groups.clones.is_some(), groups.json.is_empty()) {
            (false, _) => text.strip_prefix(b"{"),
            (true, false) => text.strip_prefix(b"[{"),
            (true, true) => text.strip_prefix(b"[{},{"),
        };
        for (key, value, structured) in groups.entries() {
            let value_json = value.to_string();
            items.bytes_in_use += item_size(key, value_json.len());
            let at_value = rest
                .and_then(|rest| rest.strip_prefix(json_string(key).as_bytes()))
                .and_then(|rest| rest.strip_prefix(b":"));
            rest = at_value
                .and_then(|at_value| at_value.strip_prefix(value_json.as_bytes()))
                .and_then(|rest| {
                    rest.strip_prefix(b"},{")
                        .or_else(|| rest.strip_prefix(b","))
                        .or_else(|| rest.strip_prefix(b"}"))
                });
            let value = match at_value {
                Some(at_value) if rest.is_some() => {
                    StoredValue::at(text.len() - at_value.len(), Cow::Owned(value_json))
                }
                _ => StoredValue::InMemory(value_json),
            };
            items.values.insert(key.clone(), Item::new(value, structured));
        }
        Some(items)
    }

    /// The text of a file that holds the items, and the values as they are kept once it was written.
    fn serialize(&self, reader: &mut ValueReader) -> Result<(String, StoredItems), ReadError> {
        let mut text = String::with_capacity(self.bytes_in_use + 8 * self.values.len() + 2);
        let mut values = BTreeMap::new();
        let has_clones = self.values.values().any(|item| item.structured);
        let mut write_group = |text: &mut String, structured| -> Result<(), ReadError> {
            text.push('{');
            let group = self.values.iter().filter(|(_, item)| item.structured == structured);
            for (index, (key, item)) in group.enumerate() {
                if index > 0 {
                    text.push(',');
                }
                text.push_str(&json_string(key));
                text.push(':');
                let offset = text.len();
                let value_json = reader.read(key, &item.data)?;
                text.push_str(&value_json);
                values.insert(key.clone(), Item::new(StoredValue::at(offset, value_json), structured));
            }
            text.push('}');
            Ok(())
        };
        if has_clones {
            text.push('[');
        }
        write_group(&mut text, false)?;
        if has_clones {
            text.push(',');
            write_group(&mut text, true)?;
            text.push(']');
        }
        Ok((text, values))
    }

    /// Sets the value of the key, or removes the key, and returns what it had.
    fn replace(&mut self, key: &str, value: Option<Item<StoredValue>>) -> Option<Item<StoredValue>> {
        if let Some(value) = &value {
            self.bytes_in_use += item_size(key, value.data.len());
        }
        let old_value = match value {
            Some(value) => self.values.insert(key.to_owned(), value),
            None => self.values.remove(key),
        };
        if let Some(old_value) = &old_value {
            self.bytes_in_use -= item_size(key, old_value.data.len());
        }
        old_value
    }
}

/// A change of an item: its key, the JSON of what it had, and the JSON of what it has.
type Change = (String, Option<Item<String>>, Option<Item<String>>);

fn changes_json(changes: &[Change], area: AreaName) -> Option<String> {
    if changes.is_empty() {
        return None;
    }
    let mut text = String::from("[{");
    for (index, (key, old_value, new_value)) in changes.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(&json_string(key));
        text.push_str(":{");
        if let Some(old_value) = old_value {
            text.push_str(if old_value.structured {
                "\"oldClone\":"
            } else {
                "\"oldValue\":"
            });
            text.push_str(&old_value.data);
        }
        if let Some(new_value) = new_value {
            if old_value.is_some() {
                text.push(',');
            }
            text.push_str(if new_value.structured {
                "\"newClone\":"
            } else {
                "\"newValue\":"
            });
            text.push_str(&new_value.data);
        }
        text.push('}');
    }
    text.push_str("},");
    text.push_str(&json_string(area.as_str()));
    text.push(']');
    Some(text)
}

/// The keys of a request, which can be a key, a list of keys, or null for every key.
/// The keys that the argument names, each once, so that a key that is named many times costs no more than its name.
fn keys_of<'a>(keys: &'a Value, items: &'a Items) -> Result<BTreeSet<&'a str>, String> {
    match keys {
        Value::Null => Ok(items.values.keys().map(String::as_str).collect()),
        Value::String(key) => Ok(BTreeSet::from([key.as_str()])),
        Value::Array(keys) => keys
            .iter()
            .map(|key| key.as_str().ok_or_else(|| "A key is not a string".to_owned()))
            .collect(),
        _ => Err("The keys are not valid".to_owned()),
    }
}

/// What tells whether a file was replaced since it was read.
#[derive(Clone, Debug, PartialEq)]
struct FileStamp {
    length: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}

fn file_stamp(path: &Path) -> std::io::Result<Option<FileStamp>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Some(FileStamp {
        length: metadata.len(),
        modified: metadata.modified().ok(),
        #[cfg(unix)]
        inode: (metadata.dev(), metadata.ino()),
    }))
}

/// The message of an error with a file, for the extension and its content scripts. The path of the file, which can have
/// the name of the user, only goes to the log of the browser.
fn file_error(message: &str, file: &Path, error: impl std::fmt::Display) -> String {
    eprintln!("{message}: {}: {error}", file.display());
    message.to_owned()
}

struct Area {
    name: AreaName,
    quotas: Quotas,
    /// The largest quota that the area can have had when its file was written, as before the extension lost the
    /// unlimitedStorage permission, which bounds what is read of the file.
    largest_quota_bytes: usize,
    /// The file that keeps the items, if they outlive the extension's loading.
    file: Option<PathBuf>,
    /// The items, once they were read, and the stamp of the file they were read from.
    items: Option<(Items, Option<FileStamp>)>,
}

impl Area {
    fn new(name: AreaName, quotas: Quotas, largest_quota_bytes: usize, file: Option<PathBuf>) -> Self {
        Self {
            name,
            quotas,
            largest_quota_bytes,
            file,
            items: None,
        }
    }

    /// Takes the lock of the area's file, if it has one.
    fn lock(&self) -> Result<Option<FileLock>, String> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        lock_storage_file(file)
            .map(Some)
            .map_err(|error| file_error("The storage could not be locked", file, error))
    }

    /// The items, under the lock of the area, which are read from the file if it was replaced since they last were. A
    /// file that cannot be read
    /// fails the call, and the next call tries again. A file that is not valid, which the browser never writes, is
    /// kept aside under another name, so that nothing is ever written over what it may still hold, and the area goes
    /// on without its items.
    fn items(&mut self) -> Result<&mut Items, String> {
        let Some(file) = self.file.clone() else {
            return Ok(&mut self.items.get_or_insert_with(|| (Items::default(), None)).0);
        };
        let read_error = |error: std::io::Error| file_error("The storage could not be read", &file, error);
        let stamp = file_stamp(&file).map_err(read_error)?;
        if self.items.as_ref().is_none_or(|(_, read_stamp)| *read_stamp != stamp) {
            self.items = None;
            let items = match stamp {
                None => Items::default(),
                // NB: The file has its items, a ":" and a "," for each, and braces. A key takes up to 6 bytes in JSON
                //     for each of its bytes, and 2 for its quotes, and a value at least 1 byte, so an item takes up to
                //     6 times its size in the file.
                Some(_) => match resource_path::read_at_most(&file, (6 * self.largest_quota_bytes + 2) as u64) {
                    Ok(text) => match Items::parse(&text) {
                        Some(items) => items,
                        None => {
                            keep_aside(&file)?;
                            Items::default()
                        }
                    },
                    Err(ResourcePathError::TooLarge) => {
                        keep_aside(&file)?;
                        Items::default()
                    }
                    Err(ResourcePathError::NotFound) if !file.exists() => Items::default(),
                    Err(error) => {
                        return Err(file_error(
                            "The storage could not be read",
                            &file,
                            format_args!("{error:?}"),
                        ));
                    }
                },
            };
            let stamp = file_stamp(&file).map_err(read_error)?;
            self.items = Some((items, stamp));
        }
        Ok(&mut self.items.as_mut().expect("the items were read").0)
    }

    fn save(&mut self) -> Result<(), ReadError> {
        let Some(file) = self.file.clone() else {
            return Ok(());
        };
        // NB: The reader closes the file before it is replaced.
        let (text, values) = self.items()?.serialize(&mut ValueReader::new(Some(file.clone())))?;
        profile_files::replace(&file, text.as_bytes(), MissingDirectory::Fail)
            .map_err(|error| file_error("The storage could not be written", &file, error))?;
        // NB: The items are read again if the file cannot be told apart from another, which is never the case on a
        //     platform where each write makes a new file.
        match (file_stamp(&file), &mut self.items) {
            (Ok(stamp), Some((items, read_stamp))) => {
                items.values = values;
                *read_stamp = stamp;
            }
            _ => self.items = None,
        }
        Ok(())
    }

    // Makes the changes, if the area can keep them, and writes them to the file. Nothing changes if that fails. A quota
    // fails only a change that adds bytes or items, so that an area over its quota, as one that lost the
    // unlimitedStorage permission, can still be made smaller.
    fn change(&mut self, changes: PendingChanges) -> Result<Outcome, ReadError> {
        let quotas = self.quotas;
        let mut reader = ValueReader::new(self.file.clone());
        let items = self.items()?;
        let (bytes_before, items_before) = (items.bytes_in_use, items.values.len());
        let mut made: Vec<Change> = Vec::new();
        let mut replaced: ReplacedItems = Vec::new();
        for (key, value_json) in changes {
            if let (Some(value_json), Some(bytes_per_item)) = (&value_json, quotas.bytes_per_item)
                && item_size(&key, value_json.data.len()) > bytes_per_item
            {
                undo(items, replaced);
                return Err("QUOTA_BYTES_PER_ITEM quota exceeded".to_owned().into());
            }
            let saved = items.values.get(&key);
            let old_value_json = match saved.map(|item| reader.read(&key, &item.data)).transpose() {
                Ok(old_value_json) => {
                    let structured = saved.is_some_and(|item| item.structured);
                    if old_value_json.as_deref() == value_json.as_ref().map(|item| item.data.as_str())
                        && structured == value_json.as_ref().is_some_and(|item| item.structured)
                    {
                        continue;
                    }
                    old_value_json.map(|data| Item::new(data.into_owned(), structured))
                }
                Err(ReadError::FileChanged) => {
                    undo(items, replaced);
                    return Err(ReadError::FileChanged);
                }
                // NB: A value that cannot be read can still be replaced or removed. The change then goes without it.
                Err(ReadError::Failed(_)) => None,
            };
            let new_value = value_json
                .as_ref()
                .map(|item| Item::new(StoredValue::InMemory(item.data.clone()), item.structured));
            let old_value = items.replace(&key, new_value);
            replaced.push((key.clone(), old_value));
            made.push((key, old_value_json, value_json));
        }
        let error = if items.bytes_in_use > bytes_before && items.bytes_in_use > quotas.bytes {
            Some("QUOTA_BYTES quota exceeded".to_owned())
        } else if items.values.len() > items_before
            && quotas.items.is_some_and(|max_items| items.values.len() > max_items)
        {
            Some("MAX_ITEMS quota exceeded".to_owned())
        } else {
            None
        };
        if let Some(error) = error {
            undo(items, replaced);
            return Err(error.into());
        }
        // NB: The file is replaced below, which nothing may have open then.
        drop(reader);
        if !made.is_empty()
            && let Err(error) = self.save()
        {
            if let Some((items, _)) = &mut self.items {
                undo(items, replaced);
            }
            return Err(error);
        }
        Ok(Outcome::Changed(changes_json(&made, self.name)))
    }

    fn handle(&mut self, function: &str, arguments: &[Value]) -> Result<Outcome, String> {
        let _lock = self.lock()?;
        let mut result = self.handle_under_lock(function, arguments);
        // NB: Nothing changed if the file turned out not to be the one that the items were read from, so the call can be
        //     made again with what the file has now.
        if result == Err(ReadError::FileChanged) {
            self.items = None;
            result = self.handle_under_lock(function, arguments);
        }
        result.map_err(|error| match error {
            ReadError::FileChanged => "The storage changed while it was read".to_owned(),
            ReadError::Failed(error) => error,
        })
    }

    fn handle_under_lock(&mut self, function: &str, arguments: &[Value]) -> Result<Outcome, ReadError> {
        let argument = |count: usize| -> Result<&Value, String> {
            if arguments.len() != count {
                return Err("Wrong number of arguments".to_owned());
            }
            Ok(arguments.first().unwrap_or(&Value::Null))
        };
        match function {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/get
            // NB: The keys come apart from their defaults, as a key may name an item to get but have no default.
            "get" => {
                let (keys, defaults) = match arguments {
                    [keys] => (keys, None),
                    [keys, defaults] => (
                        keys,
                        Some(ItemGroups::parse(defaults).ok_or_else(|| "The defaults are not an object".to_owned())?),
                    ),
                    _ => return Err("Wrong number of arguments".to_owned().into()),
                };
                // INTEROP: Firefox includes an undefined local item in get() and getKeys(), but an
                //          explicit request for its key behaves as if that key were missing.
                let skip_undefined = self.name == AreaName::Local && !keys.is_null();
                let mut reader = ValueReader::new(self.file.clone());
                let items = self.items()?;
                let mut result = String::from("{");
                let mut clones = String::from("{");
                for key in keys_of(keys, items)? {
                    let item = items
                        .values
                        .get(key)
                        .filter(|item| !skip_undefined || !item.is_undefined());
                    let (value_json, structured) = if let Some(item) = item {
                        (reader.read(key, &item.data)?, item.structured)
                    } else if let Some((default, structured)) = defaults.as_ref().and_then(|defaults| defaults.get(key))
                    {
                        (Cow::Owned(default.to_string()), structured)
                    } else {
                        continue;
                    };
                    let output = if structured { &mut clones } else { &mut result };
                    if output.len() > 1 {
                        output.push(',');
                    }
                    output.push_str(&json_string(key));
                    output.push(':');
                    output.push_str(&value_json);
                }
                result.push('}');
                if clones.len() > 1 {
                    clones.push('}');
                    result = format!("[{result},{clones}]");
                }
                Ok(Outcome::Result(result))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/getKeys
            "getKeys" => {
                argument(0)?;
                let keys: Vec<&String> = self.items()?.values.keys().collect();
                Ok(Outcome::Result(json!(keys).to_string()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/getBytesInUse
            "getBytesInUse" => {
                let keys = argument(1)?;
                let items = self.items()?;
                let bytes = match keys {
                    Value::Null => items.bytes_in_use,
                    _ => keys_of(keys, items)?
                        .into_iter()
                        .filter_map(|key| items.values.get(key).map(|value| item_size(key, value.data.len())))
                        .sum(),
                };
                Ok(Outcome::Result(bytes.to_string()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/set
            "set" => {
                let values = ItemGroups::parse(argument(1)?).ok_or_else(|| "The items are not an object".to_owned())?;
                if self.name == AreaName::Sync && values.clones.is_some() {
                    return Err("Synchronized values must be JSON".to_owned().into());
                }
                let changes = values
                    .entries()
                    .map(|(key, value, structured)| (key.clone(), Some(Item::new(value.to_string(), structured))))
                    .collect();
                self.change(changes)
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/remove
            "remove" => {
                let keys = argument(1)?;
                if keys.is_null() {
                    return Err("The keys are not valid".to_owned().into());
                }
                let items = self.items()?;
                let changes = keys_of(keys, items)?
                    .into_iter()
                    .map(|key| (key.to_owned(), None))
                    .collect();
                self.change(changes)
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/clear
            "clear" => {
                argument(0)?;
                let items = self.items()?;
                let changes = items.values.keys().map(|key| (key.clone(), None)).collect();
                self.change(changes)
            }
            _ => Err(format!("storage.{}.{function}() is not supported", self.name.as_str()).into()),
        }
    }
}

fn lock_storage_file(file: &Path) -> Result<FileLock, String> {
    // Hold the first lock only while taking the second. A waiter can then take the first lock during a write,
    // so the writer can't take the second lock again before the waiter gets it.
    let _turn = profile_files::lock(&file.with_extension("json.wait.lock"), MissingDirectory::Fail)?;
    profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Fail)
}

/// The areas whose items are kept in files.
const AREAS_WITH_FILES: [AreaName; 2] = [AreaName::Local, AreaName::Sync];

fn file_of(directory: &Path, area: AreaName) -> PathBuf {
    directory.join(format!("{}.json", area.as_str()))
}

/// Deletes the directory of an extension's storage, under the lock of each of its areas, so that a call of another
/// process of the profile to an area either finishes first, or fails once the directory is gone.
pub fn delete_directory(directory: &Path) -> Result<(), String> {
    let mut locks = Vec::new();
    for area in AREAS_WITH_FILES {
        match lock_storage_file(&file_of(directory, area)) {
            Ok(lock) => locks.push(lock),
            Err(_) if !directory.exists() => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    match std::fs::remove_dir_all(directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Could not delete {}: {error}", directory.display()))
        }
        _ => Ok(()),
    }
}

/// Renames the file that is not valid to one that no other has, next to it.
fn keep_aside(file: &Path) -> Result<(), String> {
    const NOT_KEPT_ASIDE: &str = "The storage is not valid, and could not be kept aside";
    for number in 1..1000 {
        let mut name = file.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".corrupt-{number}"));
        let aside = file.with_file_name(name);
        if aside.exists() {
            continue;
        }
        return std::fs::rename(file, &aside).map_err(|error| file_error(NOT_KEPT_ASIDE, file, error));
    }
    Err(file_error(NOT_KEPT_ASIDE, file, "every name is taken"))
}

/// Puts back what the items had before the changes that replaced it, in the order that they were made.
fn undo(items: &mut Items, replaced: ReplacedItems) {
    for (key, old_value) in replaced.into_iter().rev() {
        items.replace(&key, old_value);
    }
}

/// The storage areas of an extension.
pub struct ExtensionStorage {
    local: Area,
    sync: Area,
    session: Area,
    /// The access levels that the extension set, of local, sync and session, and the stamp of the file that they were
    /// read from, if they are kept in one.
    access_levels: RefCell<([Option<AccessLevel>; 3], Option<FileStamp>)>,
    access_levels_file: Option<PathBuf>,
}

fn index_of(area: AreaName) -> usize {
    match area {
        AreaName::Local => 0,
        AreaName::Sync => 1,
        AreaName::Session => 2,
    }
}

/// The access levels of each area, as closed as they can be.
const CLOSED_ACCESS_LEVELS: [Option<AccessLevel>; 3] = [Some(AccessLevel::TrustedContexts); 3];

/// The access levels in the file, and its stamp. An area that the file has no level for has none. A file that cannot be
/// read, or that is not valid, which the browser never writes, keeps every area from content scripts.
fn read_access_levels(file: &Path) -> ([Option<AccessLevel>; 3], Option<FileStamp>) {
    try_read_access_levels(file).unwrap_or((CLOSED_ACCESS_LEVELS, None))
}

/// The access levels in the file, and its stamp, as `read_access_levels()` reads them, or an error if the file exists
/// but cannot be read.
fn try_read_access_levels(file: &Path) -> Result<([Option<AccessLevel>; 3], Option<FileStamp>), String> {
    let read_error = |error: std::io::Error| file_error("The access levels could not be read", file, error);
    let stamp = file_stamp(file).map_err(read_error)?;
    if stamp.is_none() {
        return Ok(([None; 3], None));
    }
    let text = match resource_path::read_at_most(file, 4096) {
        Ok(text) => text,
        // NB: The browser never writes a file this large, so it is not valid.
        Err(ResourcePathError::TooLarge) => return Ok((CLOSED_ACCESS_LEVELS, None)),
        // NB: Only a file that is gone is missing: a link that leads nowhere is one that cannot be read.
        Err(ResourcePathError::NotFound)
            if std::fs::symlink_metadata(file).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(([None; 3], None));
        }
        Err(error) => {
            return Err(file_error(
                "The access levels could not be read",
                file,
                format_args!("{error:?}"),
            ));
        }
    };
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(&text) else {
        return Ok((CLOSED_ACCESS_LEVELS, None));
    };
    let mut levels = [None; 3];
    for area in [AreaName::Local, AreaName::Sync, AreaName::Session] {
        levels[index_of(area)] = object.get(area.as_str()).map(|level| {
            level
                .as_str()
                .and_then(AccessLevel::parse)
                .unwrap_or(AccessLevel::TrustedContexts)
        });
    }
    Ok((levels, stamp))
}

impl ExtensionStorage {
    /// Storage whose local and sync areas are files in the directory, or only in memory if there is none.
    /// Gives storage.local the quota of an extension with or without the unlimitedStorage permission, as after the user
    /// granted or took it away.
    pub fn set_has_unlimited_storage(&mut self, has_unlimited_storage: bool) {
        self.local.quotas.bytes = if has_unlimited_storage {
            UNLIMITED_STORAGE_BYTES
        } else {
            AreaName::Local.quotas().bytes
        };
    }

    pub fn new(directory: Option<PathBuf>, has_unlimited_storage: bool) -> Self {
        // NB: An area whose directory cannot be made fails each call.
        if let Some(directory) = &directory {
            profile_files::create_directories(directory).ok();
        }
        let file = |area: AreaName| directory.as_ref().map(|directory| file_of(directory, area));
        let mut local_quotas = AreaName::Local.quotas();
        if has_unlimited_storage {
            local_quotas.bytes = UNLIMITED_STORAGE_BYTES;
        }
        let largest_local_quota = LOCAL_QUOTA_BYTES.max(UNLIMITED_STORAGE_BYTES);
        Self {
            local: Area::new(
                AreaName::Local,
                local_quotas,
                largest_local_quota,
                file(AreaName::Local),
            ),
            sync: Area::new(AreaName::Sync, SYNC_QUOTAS, SYNC_QUOTAS.bytes, file(AreaName::Sync)),
            session: Area::new(AreaName::Session, AreaName::Session.quotas(), SESSION_QUOTA_BYTES, None),
            access_levels: RefCell::new(([None; 3], None)),
            access_levels_file: directory.map(|directory| directory.join(ACCESS_LEVELS_FILE)),
        }
    }

    /// The access levels that the extension set, which are read from their file again if another process of the
    /// profile replaced it since they last were.
    // NB: The file is only ever replaced whole, so it is read without the lock.
    fn access_levels(&self) -> [Option<AccessLevel>; 3] {
        let mut access_levels = self.access_levels.borrow_mut();
        let Some(file) = &self.access_levels_file else {
            return access_levels.0;
        };
        match file_stamp(file) {
            Ok(stamp) if stamp.is_some() && stamp == access_levels.1 => {}
            _ => *access_levels = read_access_levels(file),
        }
        access_levels.0
    }

    /// Which contexts may use the area.
    pub fn access_level(&self, area: AreaName) -> AccessLevel {
        self.access_levels()[index_of(area)].unwrap_or_else(|| AccessLevel::default_of(area))
    }

    /// Sets which contexts may use the area, which lasts until the extension sets it again, or is removed.
    pub fn set_access_level(&mut self, area: AreaName, level: AccessLevel) -> Result<(), String> {
        let Some(file) = self.access_levels_file.clone() else {
            self.access_levels.get_mut().0[index_of(area)] = Some(level);
            return Ok(());
        };
        // NB: Other processes of the profile may set the levels of other areas, so the file is read again under its
        //     lock, and written with the one level changed.
        let _lock = lock_storage_file(&file)
            .map_err(|error| file_error("The access levels could not be locked", &file, error))?;
        // NB: A file that cannot be read stays as it is, so that its levels come back once it can be read again. One that
        //     is not valid is replaced, with every other area kept from content scripts.
        let (mut levels, _) = try_read_access_levels(&file)?;
        levels[index_of(area)] = Some(level);
        let mut object = Map::new();
        for area in [AreaName::Local, AreaName::Sync, AreaName::Session] {
            if let Some(level) = levels[index_of(area)] {
                object.insert(area.as_str().to_owned(), Value::from(level.as_str()));
            }
        }
        profile_files::replace(
            &file,
            Value::Object(object).to_string().as_bytes(),
            MissingDirectory::Fail,
        )
        .map_err(|error| file_error("The access levels could not be written", &file, error))?;
        *self.access_levels.get_mut() = read_access_levels(&file);
        Ok(())
    }

    /// Runs the function of the storage area, with its arguments.
    pub fn handle(&mut self, area: AreaName, function: &str, arguments: &[Value]) -> Result<Outcome, String> {
        match area {
            AreaName::Local => &mut self.local,
            AreaName::Sync => &mut self.sync,
            AreaName::Session => &mut self.session,
        }
        .handle(function, arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    fn call(
        storage: &mut ExtensionStorage,
        area: AreaName,
        function: &str,
        arguments: &str,
    ) -> Result<Outcome, String> {
        let Value::Array(arguments) = serde_json::from_str(arguments).unwrap() else {
            panic!("the arguments are not a list");
        };
        storage.handle(area, function, &arguments)
    }

    fn get(storage: &mut ExtensionStorage, area: AreaName, keys: &str) -> String {
        let Ok(Outcome::Result(json)) = call(storage, area, "get", &format!("[{keys}]")) else {
            panic!("get() fails");
        };
        json
    }

    #[test]
    fn access_levels_last_across_loads() {
        let directory = TemporaryDirectory::new("extension-storage-access-levels");
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(
            storage.access_level(AreaName::Local),
            AccessLevel::TrustedAndUntrustedContexts
        );
        assert_eq!(storage.access_level(AreaName::Session), AccessLevel::TrustedContexts);
        storage
            .set_access_level(AreaName::Local, AccessLevel::TrustedContexts)
            .unwrap();
        let storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(storage.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        assert_eq!(
            storage.access_level(AreaName::Sync),
            AccessLevel::TrustedAndUntrustedContexts
        );
    }

    #[test]
    fn access_levels_of_other_processes_are_kept() {
        let directory = TemporaryDirectory::new("extension-storage-access-levels-shared");
        let mut first = ExtensionStorage::new(Some(directory.path.clone()), false);
        let mut second = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(
            second.access_level(AreaName::Local),
            AccessLevel::TrustedAndUntrustedContexts
        );
        first
            .set_access_level(AreaName::Local, AccessLevel::TrustedContexts)
            .unwrap();
        assert_eq!(second.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        second
            .set_access_level(AreaName::Session, AccessLevel::TrustedAndUntrustedContexts)
            .unwrap();
        assert_eq!(first.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        assert_eq!(
            first.access_level(AreaName::Session),
            AccessLevel::TrustedAndUntrustedContexts
        );
    }

    #[test]
    fn access_levels_file_that_is_not_valid_keeps_every_area_closed() {
        let directory = TemporaryDirectory::new("extension-storage-access-levels-not-valid");
        std::fs::write(directory.path.join(ACCESS_LEVELS_FILE), b"{").unwrap();
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(storage.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        assert_eq!(storage.access_level(AreaName::Sync), AccessLevel::TrustedContexts);
        storage
            .set_access_level(AreaName::Session, AccessLevel::TrustedAndUntrustedContexts)
            .unwrap();
        assert_eq!(storage.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        assert_eq!(
            storage.access_level(AreaName::Session),
            AccessLevel::TrustedAndUntrustedContexts
        );
    }

    #[test]
    fn access_levels_file_that_cannot_be_read_is_not_replaced() {
        let directory = TemporaryDirectory::new("extension-storage-access-levels-unreadable");
        let file = directory.path.join(ACCESS_LEVELS_FILE);
        // NB: A directory in place of the file is one that cannot be read, whoever runs the test.
        std::fs::create_dir(&file).unwrap();
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(storage.access_level(AreaName::Local), AccessLevel::TrustedContexts);
        assert!(
            storage
                .set_access_level(AreaName::Session, AccessLevel::TrustedAndUntrustedContexts)
                .is_err()
        );
        assert!(file.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn access_levels_file_that_links_nowhere_keeps_every_area_closed() {
        let directory = TemporaryDirectory::new("extension-storage-access-levels-dangling");
        let file = directory.path.join(ACCESS_LEVELS_FILE);
        std::os::unix::fs::symlink(directory.path.join("missing.json"), &file).unwrap();
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        for area in [AreaName::Local, AreaName::Sync, AreaName::Session] {
            assert_eq!(storage.access_level(area), AccessLevel::TrustedContexts);
        }
        assert!(
            storage
                .set_access_level(AreaName::Session, AccessLevel::TrustedAndUntrustedContexts)
                .is_err()
        );
        assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
    }

    #[test]
    fn items_are_set_read_and_removed() {
        let mut storage = ExtensionStorage::new(None, false);
        let local = AreaName::Local;
        assert_eq!(
            call(&mut storage, local, "set", r#"[{"a":1,"b":{"c":[true]}}]"#),
            Ok(Outcome::Changed(Some(
                r#"[{"a":{"newValue":1},"b":{"newValue":{"c":[true]}}},"local"]"#.to_owned()
            )))
        );
        assert_eq!(
            call(&mut storage, local, "set", r#"[{"a":1}]"#),
            Ok(Outcome::Changed(None))
        );
        assert_eq!(get(&mut storage, local, "null"), r#"{"a":1,"b":{"c":[true]}}"#);
        assert_eq!(get(&mut storage, local, r#""a""#), r#"{"a":1}"#);
        assert_eq!(get(&mut storage, local, r#"["b","x"]"#), r#"{"b":{"c":[true]}}"#);
        assert_eq!(
            get(&mut storage, local, r#"["a","x"],{"a":5,"x":6}"#),
            r#"{"a":1,"x":6}"#
        );
        assert_eq!(get(&mut storage, local, r#"["a","x"],{}"#), r#"{"a":1}"#);
        assert_eq!(
            call(&mut storage, local, "getKeys", "[]"),
            Ok(Outcome::Result(r#"["a","b"]"#.to_owned()))
        );
        assert_eq!(
            call(&mut storage, local, "getBytesInUse", r#"[["a","a"]]"#),
            Ok(Outcome::Result("2".to_owned()))
        );
        assert_eq!(
            call(&mut storage, local, "remove", r#"[["a","x"]]"#),
            Ok(Outcome::Changed(Some(r#"[{"a":{"oldValue":1}},"local"]"#.to_owned())))
        );
        assert_eq!(get(&mut storage, AreaName::Sync, "null"), "{}");
        assert_eq!(
            call(&mut storage, local, "clear", "[]"),
            Ok(Outcome::Changed(Some(
                r#"[{"b":{"oldValue":{"c":[true]}}},"local"]"#.to_owned()
            )))
        );
        assert_eq!(
            call(&mut storage, local, "getBytesInUse", "[null]"),
            Ok(Outcome::Result("0".to_owned()))
        );
    }

    #[test]
    fn requests_that_are_not_valid_fail() {
        let mut storage = ExtensionStorage::new(None, false);
        for (function, arguments) in [
            ("set", "[[1]]"),
            ("set", "[]"),
            ("get", "[1]"),
            ("get", "[[1]]"),
            ("get", r#"[{"a":1}]"#),
            ("get", r#"[["a"],1]"#),
            ("get", r#"[["a"],{},null]"#),
            ("remove", "[null]"),
            ("clear", "[null]"),
            ("nothing", "[]"),
        ] {
            assert!(call(&mut storage, AreaName::Session, function, arguments).is_err());
        }
    }

    #[test]
    fn quotas_are_kept() {
        let mut storage = ExtensionStorage::new(None, false);
        let sync = AreaName::Sync;
        let item = |length: usize| format!(r#"[{{"k":"{}"}}]"#, "x".repeat(length));
        // NB: The key takes 1 byte and the quotes of the value 2.
        assert!(call(&mut storage, sync, "set", &item(8192 - 3)).is_ok());
        assert_eq!(
            call(&mut storage, sync, "set", &item(8192 - 2)),
            Err("QUOTA_BYTES_PER_ITEM quota exceeded".to_owned())
        );
        let many: Map<String, Value> = (0..512).map(|index| (format!("{index}"), json!(0))).collect();
        assert_eq!(
            call(&mut storage, sync, "set", &format!("[{}]", Value::Object(many))),
            Err("MAX_ITEMS quota exceeded".to_owned())
        );
        assert_eq!(
            call(&mut storage, sync, "getBytesInUse", "[null]"),
            Ok(Outcome::Result("8192".to_owned()))
        );

        let large = format!(r#"[{{"k":"{}"}}]"#, "x".repeat(LOCAL_QUOTA_BYTES));
        assert_eq!(
            call(&mut storage, AreaName::Local, "set", &large),
            Err("QUOTA_BYTES quota exceeded".to_owned())
        );
        let mut unlimited = ExtensionStorage::new(None, true);
        assert!(call(&mut unlimited, AreaName::Local, "set", &large).is_ok());
        let larger = format!(r#"[{{"l":"{}"}}]"#, "x".repeat(40 * 1024 * 1024));
        assert!(call(&mut unlimited, AreaName::Local, "set", &larger).is_ok());
        assert_eq!(
            call(&mut unlimited, AreaName::Local, "getBytesInUse", "[null]"),
            Ok(Outcome::Result(
                (LOCAL_QUOTA_BYTES + 40 * 1024 * 1024 + 2 * 3).to_string()
            ))
        );
    }

    #[test]
    fn local_and_sync_items_are_kept_in_files() {
        let directory = TemporaryDirectory::new("storage");
        let storage_directory = directory.path.join("Storage").join("uuid");
        let mut storage = ExtensionStorage::new(Some(storage_directory.clone()), false);
        for area in [AreaName::Local, AreaName::Sync, AreaName::Session] {
            let arguments = format!(r#"[{{"area":"{}"}}]"#, area.as_str());
            assert!(call(&mut storage, area, "set", &arguments).is_ok());
        }
        assert!(!storage_directory.join("session.json").exists());

        let mut storage = ExtensionStorage::new(Some(storage_directory.clone()), false);
        assert_eq!(get(&mut storage, AreaName::Local, "null"), r#"{"area":"local"}"#);
        assert_eq!(get(&mut storage, AreaName::Sync, "null"), r#"{"area":"sync"}"#);
        assert_eq!(get(&mut storage, AreaName::Session, "null"), "{}");

        // A file that is not valid is kept aside, and the area goes on without its items.
        std::fs::write(storage_directory.join("local.json"), "[").unwrap();
        std::fs::write(storage_directory.join("local.json.corrupt-1"), "]").unwrap();
        let mut storage = ExtensionStorage::new(Some(storage_directory.clone()), false);
        assert_eq!(get(&mut storage, AreaName::Local, "null"), "{}");
        assert!(call(&mut storage, AreaName::Local, "set", r#"[{"a":1}]"#).is_ok());
        let read = |name: &str| std::fs::read_to_string(storage_directory.join(name)).unwrap();
        assert_eq!(read("local.json.corrupt-1"), "]");
        assert_eq!(read("local.json.corrupt-2"), "[");
        assert_eq!(read("local.json"), r#"{"a":1}"#);
    }

    #[test]
    fn an_area_over_its_quota_can_be_made_smaller() {
        let directory = TemporaryDirectory::new("storage-over-quota");
        let large = format!(
            r#"[{{"a":"{}","b":"{}"}}]"#,
            "x".repeat(LOCAL_QUOTA_BYTES / 2),
            "x".repeat(LOCAL_QUOTA_BYTES / 2)
        );
        let mut unlimited = ExtensionStorage::new(Some(directory.path.clone()), true);
        assert!(call(&mut unlimited, AreaName::Local, "set", &large).is_ok());

        // NB: As once the extension lost the unlimitedStorage permission.
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(
            call(&mut storage, AreaName::Local, "set", r#"[{"c":1}]"#),
            Err("QUOTA_BYTES quota exceeded".to_owned())
        );
        assert!(call(&mut storage, AreaName::Local, "set", r#"[{"a":1}]"#).is_ok());
        assert!(call(&mut storage, AreaName::Local, "remove", r#"["b"]"#).is_ok());
        assert_eq!(get(&mut storage, AreaName::Local, "null"), r#"{"a":1}"#);

        std::fs::write(
            directory.path.join("sync.json"),
            Value::Object((0..600).map(|index| (format!("{index}"), json!(0))).collect()).to_string(),
        )
        .unwrap();
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(
            call(&mut storage, AreaName::Sync, "set", r#"[{"new":0}]"#),
            Err("MAX_ITEMS quota exceeded".to_owned())
        );
        assert!(call(&mut storage, AreaName::Sync, "remove", r#"["1"]"#).is_ok());
        assert!(call(&mut storage, AreaName::Sync, "clear", "[]").is_ok());
    }

    #[test]
    fn two_processes_of_a_profile_see_each_others_changes() {
        let directory = TemporaryDirectory::new("storage-two-processes");
        let mut first = ExtensionStorage::new(Some(directory.path.clone()), false);
        let mut second = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(get(&mut first, AreaName::Local, "null"), "{}");
        assert_eq!(get(&mut second, AreaName::Local, "null"), "{}");
        assert!(call(&mut first, AreaName::Local, "set", r#"[{"a":1}]"#).is_ok());
        assert!(call(&mut second, AreaName::Local, "set", r#"[{"b":2}]"#).is_ok());
        assert_eq!(get(&mut first, AreaName::Local, "null"), r#"{"a":1,"b":2}"#);
        assert!(call(&mut first, AreaName::Local, "remove", r#"["b"]"#).is_ok());
        assert_eq!(get(&mut second, AreaName::Local, "null"), r#"{"a":1}"#);
    }

    #[test]
    fn a_key_that_is_named_many_times_is_read_once() {
        let mut storage = ExtensionStorage::new(None, false);
        assert!(call(&mut storage, AreaName::Local, "set", r#"[{"k":[1,2]}]"#).is_ok());
        let keys = Value::Array(vec![Value::String("k".to_owned()); 10000]).to_string();
        assert_eq!(get(&mut storage, AreaName::Local, &keys), r#"{"k":[1,2]}"#);
        let Ok(Outcome::Result(bytes)) = call(&mut storage, AreaName::Local, "getBytesInUse", &format!("[{keys}]"))
        else {
            panic!("getBytesInUse() fails");
        };
        assert_eq!(bytes, "6");
        let Ok(Outcome::Changed(Some(changes))) = call(&mut storage, AreaName::Local, "remove", &format!("[{keys}]"))
        else {
            panic!("remove() changes nothing");
        };
        assert_eq!(changes.matches("oldValue").count(), 1, "{changes}");
    }

    #[test]
    fn changes_of_two_processes_at_the_same_time_are_all_kept() {
        let directory = TemporaryDirectory::new("storage-two-writers");
        std::thread::scope(|scope| {
            for writer in ["first", "second"] {
                let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
                scope.spawn(move || {
                    for index in 0..50 {
                        let items = format!(r#"[{{"{writer} {index}":{index}}}]"#);
                        // The other writer can keep the lock busy until a call gives up, which changes nothing.
                        assert!((0..30).any(|_| call(&mut storage, AreaName::Local, "set", &items).is_ok()));
                    }
                });
            }
        });
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        let Value::Object(items) = serde_json::from_str(&get(&mut storage, AreaName::Local, "null")).unwrap() else {
            panic!("get() gives no object");
        };
        assert_eq!(items.len(), 100);
    }

    #[test]
    fn a_file_that_another_process_repaired_is_not_kept_aside() {
        let directory = TemporaryDirectory::new("storage-repaired");
        let mut first = ExtensionStorage::new(Some(directory.path.clone()), false);
        let mut second = ExtensionStorage::new(Some(directory.path.clone()), false);
        std::fs::write(directory.path.join("local.json"), "[").unwrap();
        assert_eq!(get(&mut first, AreaName::Local, "null"), "{}");
        assert!(call(&mut first, AreaName::Local, "set", r#"[{"a":1}]"#).is_ok());
        assert_eq!(get(&mut second, AreaName::Local, "null"), r#"{"a":1}"#);
        assert!(directory.path.join("local.json.corrupt-1").exists());
        assert!(!directory.path.join("local.json.corrupt-2").exists());
    }

    #[test]
    fn clear_removes_what_another_process_just_set() {
        let directory = TemporaryDirectory::new("storage-clear");
        let mut first = ExtensionStorage::new(Some(directory.path.clone()), false);
        let mut second = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(get(&mut first, AreaName::Local, "null"), "{}");
        assert!(call(&mut second, AreaName::Local, "set", r#"[{"b":2}]"#).is_ok());
        let Ok(Outcome::Changed(Some(changes))) = call(&mut first, AreaName::Local, "clear", "[]") else {
            panic!("clear() changes nothing");
        };
        assert!(changes.contains(r#""b":{"oldValue":2}"#), "{changes}");
        assert_eq!(get(&mut second, AreaName::Local, "null"), "{}");
    }

    #[test]
    fn a_deleted_storage_directory_is_not_made_again() {
        let directory = TemporaryDirectory::new("storage-deleted");
        let storage_directory = directory.path.join("Storage").join("uuid");
        let mut storage = ExtensionStorage::new(Some(storage_directory.clone()), false);
        assert!(call(&mut storage, AreaName::Local, "set", r#"[{"a":1}]"#).is_ok());
        delete_directory(&storage_directory).unwrap();
        assert!(!storage_directory.exists());
        assert!(call(&mut storage, AreaName::Local, "set", r#"[{"a":2}]"#).is_err());
        assert!(call(&mut storage, AreaName::Sync, "get", "[null]").is_err());
        assert!(!storage_directory.exists());
        delete_directory(&storage_directory).unwrap();
    }

    /// The keys of the values that are only in the file, once the area was read.
    fn keys_in_file(storage: &ExtensionStorage) -> Vec<String> {
        let (items, _) = storage.local.items.as_ref().unwrap();
        let in_file = |value: &StoredValue| matches!(value, StoredValue::InFile { .. });
        let keys = items.values.iter().filter(|(_, value)| in_file(&value.data));
        keys.map(|(key, _)| key.clone()).collect()
    }

    #[test]
    fn large_values_stay_in_the_file() {
        let directory = TemporaryDirectory::new("storage-large-values");
        // NB: The escapes and the characters of several bytes make the length of the JSON differ from that of the text.
        let large = |letter: &str| format!("{}\"\\\n\u{e9}\u{1f600}", letter.repeat(LARGEST_VALUE_IN_MEMORY));
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        let items = json!({"a": large("a"), "b": 1, "c": [large("c")], "d": large("d")}).to_string();
        call(&mut storage, AreaName::Local, "set", &format!("[{items}]")).unwrap();
        assert_eq!(keys_in_file(&storage), ["a", "c", "d"]);
        assert_eq!(get(&mut storage, AreaName::Local, "null"), items);

        // The values move in the file as items before them change, and the change has what the item had.
        let outcome = call(&mut storage, AreaName::Local, "set", r#"[{"a": "small"}]"#).unwrap();
        let changes = json!([{"a": {"oldValue": large("a"), "newValue": "small"}}, "local"]);
        assert_eq!(outcome, Outcome::Changed(Some(changes.to_string())));
        call(&mut storage, AreaName::Local, "remove", r#"["b"]"#).unwrap();
        let items = json!({"a": "small", "c": [large("c")], "d": large("d")}).to_string();
        assert_eq!(get(&mut storage, AreaName::Local, "null"), items);
        assert_eq!(keys_in_file(&storage), ["c", "d"]);

        // Setting what an item already has is no change.
        let same = format!("[{}]", json!({"d": large("d")}));
        assert_eq!(
            call(&mut storage, AreaName::Local, "set", &same).unwrap(),
            Outcome::Changed(None)
        );

        // A change that fails leaves the values where they are.
        let too_large = format!("[{}]", json!({"c": 1, "z": "z".repeat(LOCAL_QUOTA_BYTES)}));
        assert!(call(&mut storage, AreaName::Local, "set", &too_large).is_err());
        assert_eq!(get(&mut storage, AreaName::Local, "null"), items);

        let mut other = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(get(&mut other, AreaName::Local, "null"), items);
        assert_eq!(keys_in_file(&other), ["c", "d"]);
        let bytes = |storage: &mut ExtensionStorage| call(storage, AreaName::Local, "getBytesInUse", "[null]").unwrap();
        assert_eq!(bytes(&mut other), bytes(&mut storage));
    }

    #[test]
    fn large_values_that_something_else_wrote_are_read_as_they_are_kept() {
        let directory = TemporaryDirectory::new("storage-large-values-of-others");
        let numbers = vec!["1"; LARGEST_VALUE_IN_MEMORY];
        let text = format!(r#"{{ "a" : [ {} ], "b": 2 }}"#, numbers.join(" , "));
        std::fs::write(file_of(&directory.path, AreaName::Local), text).unwrap();
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        let items = format!(r#"{{"a":[{}],"b":2}}"#, numbers.join(","));
        assert_eq!(get(&mut storage, AreaName::Local, "null"), items);
        assert!(keys_in_file(&storage).is_empty());
        call(&mut storage, AreaName::Local, "set", r#"[{"b": 3}]"#).unwrap();
        assert_eq!(keys_in_file(&storage), ["a"]);
        assert_eq!(
            get(&mut storage, AreaName::Local, "null"),
            items.replace("\"b\":2", "\"b\":3")
        );
    }

    #[test]
    fn a_file_with_the_stamp_of_another_is_read_again() {
        let directory = TemporaryDirectory::new("storage-same-stamp");
        let mut first = ExtensionStorage::new(Some(directory.path.clone()), false);
        let mut second = ExtensionStorage::new(Some(directory.path.clone()), false);
        let [a, b] = ["a", "b"].map(|letter| letter.repeat(LARGEST_VALUE_IN_MEMORY));
        let set = |items: &Value| format!("[{items}]");
        call(&mut first, AreaName::Local, "set", &set(&json!({"x": a, "y": b}))).unwrap();
        let swapped = json!({"x": b, "y": a});
        let write_with_same_stamp = |first: &mut ExtensionStorage, second: &mut ExtensionStorage, items: &Value| {
            call(second, AreaName::Local, "set", &set(items)).unwrap();
            first.local.items.as_mut().unwrap().1 = file_stamp(&file_of(&directory.path, AreaName::Local)).unwrap();
        };
        write_with_same_stamp(&mut first, &mut second, &swapped);
        assert_eq!(get(&mut first, AreaName::Local, "null"), swapped.to_string());

        // A change keeps what the file has, too.
        let items = json!({"x": a, "y": b});
        write_with_same_stamp(&mut first, &mut second, &items);
        call(&mut first, AreaName::Local, "set", r#"[{"z": 1}]"#).unwrap();
        let items = json!({"x": a, "y": b, "z": 1}).to_string();
        assert_eq!(get(&mut second, AreaName::Local, "null"), items);
    }

    #[test]
    fn objects_keep_keys_that_a_json_library_could_give_a_meaning() {
        let directory = TemporaryDirectory::new("storage-private-keys");
        let mut storage = ExtensionStorage::new(Some(directory.path.clone()), false);
        let items = r#"{"a":{"$serde_json::private::RawValue":"[1]"},"b":{"$serde_json::private::Number":"1"}}"#;
        call(&mut storage, AreaName::Local, "set", &format!("[{items}]")).unwrap();
        let mut other = ExtensionStorage::new(Some(directory.path.clone()), false);
        assert_eq!(get(&mut other, AreaName::Local, "null"), items);
    }

    #[test]
    fn a_value_that_cannot_be_read_is_named() {
        let directory = TemporaryDirectory::new("storage-unreadable");
        let mut reader = ValueReader::new(Some(directory.path.join("missing.json")));
        let value = StoredValue::at(0, Cow::Owned("1".repeat(LARGEST_VALUE_IN_MEMORY + 1)));
        let Err(ReadError::Failed(error)) = reader.read("the key", &value) else {
            panic!("the value is read");
        };
        assert_eq!(error, r#"The value of "the key" could not be read"#);
    }

    #[test]
    fn errors_do_not_tell_where_the_profile_is() {
        let directory = TemporaryDirectory::new("storage-error-paths");
        let storage_directory = directory.path.join("Storage");
        let mut storage = ExtensionStorage::new(Some(storage_directory.clone()), false);
        let error = |result: Result<Outcome, String>| result.err().expect("the call fails");

        // A directory in the place of a file cannot be read.
        std::fs::create_dir(file_of(&storage_directory, AreaName::Local)).unwrap();
        std::fs::create_dir(storage_directory.join(ACCESS_LEVELS_FILE)).unwrap();
        let unreadable = "The storage could not be read";
        assert_eq!(error(call(&mut storage, AreaName::Local, "get", "[null]")), unreadable);
        assert_eq!(
            error(call(&mut storage, AreaName::Local, "set", r#"[{"a":1}]"#)),
            unreadable
        );
        assert_eq!(
            storage.set_access_level(AreaName::Local, AccessLevel::TrustedContexts),
            Err("The access levels could not be read".to_owned())
        );

        // Nothing can be locked in a directory that is gone.
        std::fs::remove_dir_all(&storage_directory).unwrap();
        let unlocked = "The storage could not be locked";
        assert_eq!(error(call(&mut storage, AreaName::Local, "get", "[null]")), unlocked);
        assert_eq!(
            storage.set_access_level(AreaName::Local, AccessLevel::TrustedContexts),
            Err("The access levels could not be locked".to_owned())
        );
    }
}
