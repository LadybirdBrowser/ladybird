/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The extensions that the user installed from a file, which the browser keeps in the profile and loads at every start.
//!
//! The package of each extension is copied into the profile, under a name made of a UUID that the extension keeps for
//! as long as it is installed, so that an update replaces the package at the same path. The internal UUID of the
//! extension, its storage and its permissions are bound to that path (see extension_uuids.rs), so they stay the same
//! across updates. A list of what is installed is kept next to the packages.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use libwebcommon_rust::web_extensions::match_pattern::MatchPattern;

use super::extension_uuids::{generate_uuid, is_valid_uuid};
use super::manifest::{MAX_VERSION_LENGTH, Manifest, is_valid_extension_id};
use super::profile_files::{self, MissingDirectory};
use super::ui_text::{MAX_NAME_LENGTH, escape_ui_text, sanitize_ui_text};

/// The file that lists the installed extensions, in the directory of the profile's extensions.
pub const LIST_FILE_NAME: &str = "InstalledExtensions.json";
/// The directory with the packages of the installed extensions, in the directory of the profile's extensions.
pub const PACKAGES_DIRECTORY_NAME: &str = "Installed";
// The start of the name of a package that waits for the user to accept its install.
const PENDING_PACKAGE_PREFIX: &str = ".pending-";

/// An installed extension, as the list keeps it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledExtension {
    pub id: String,
    /// The name of the extension in the user's locale when it was installed, for when it is not loaded.
    pub name: String,
    pub version: String,
    /// Names the package of the extension, and stays the same across updates.
    pub uuid: String,
    pub enabled: bool,
    /// When the extension was first installed, and last installed, in milliseconds since the epoch.
    pub install_time: u64,
    pub update_time: u64,
    /// Whether the user removed the extension while it was loaded. Its package and its data are deleted at the next
    /// start, before any extension loads.
    pub removed: bool,
    /// Whether the extension has not loaded since it was installed, so that it is told it was installed when it first
    /// loads, even if that is at the next start.
    pub first_load_pending: bool,
    /// The version that last ran before the extension was updated, if the update has not loaded since, so that it is
    /// told it was updated when it first loads, even if that is at the next start.
    pub previous_version: Option<String>,
}

impl InstalledExtension {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "uuid": self.uuid,
            "enabled": self.enabled,
            "installTime": self.install_time,
            "updateTime": self.update_time,
            "removed": self.removed,
            "firstLoadPending": self.first_load_pending,
            "previousVersion": self.previous_version,
        })
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let object = value.as_object().ok_or("an entry is not an object")?;
        let string = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        let id = string("id").ok_or("an entry has no ID")?;
        if !is_valid_extension_id(&id) {
            return Err(format!(
                "the ID \"{}\" is not valid",
                sanitize_ui_text(&id, MAX_NAME_LENGTH)
            ));
        }
        let uuid = string("uuid").filter(|uuid| is_valid_uuid(uuid));
        let Some(uuid) = uuid else {
            return Err(format!("the extension {id} has no valid UUID"));
        };
        // NB: A field that is missing has its default, but one of the wrong type means the entry was changed by
        //     something else, so the entry is skipped rather than read as something it does not say.
        fn field<T>(
            object: &Map<String, Value>,
            id: &str,
            key: &str,
            convert: impl Fn(&Value) -> Option<T>,
            default: T,
        ) -> Result<T, String> {
            match object.get(key) {
                None => Ok(default),
                Some(value) => {
                    convert(value).ok_or_else(|| format!("the extension {id} has a {key} that is not valid"))
                }
            }
        }
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let optional_text = |value: &Value| match value {
            Value::Null => Some(None),
            value => value.as_str().map(|text| Some(text.to_owned())),
        };
        let name = field(object, &id, "name", text, id.clone())?;
        let version = field(object, &id, "version", text, String::new())?;
        // NB: The versions are kept as the manifests have them, as the extension is told them, and are made fit to show
        //     where they are shown. One longer than a manifest may have is not told.
        let is_version = |version: &String| version.len() <= MAX_VERSION_LENGTH;
        Ok(Self {
            name: sanitize_ui_text(&name, MAX_NAME_LENGTH),
            version: Some(version).filter(is_version).unwrap_or_default(),
            enabled: field(object, &id, "enabled", Value::as_bool, true)?,
            install_time: field(object, &id, "installTime", Value::as_u64, 0)?,
            update_time: field(object, &id, "updateTime", Value::as_u64, 0)?,
            removed: field(object, &id, "removed", Value::as_bool, false)?,
            first_load_pending: field(object, &id, "firstLoadPending", Value::as_bool, false)?,
            previous_version: field(object, &id, "previousVersion", optional_text, None)?.filter(is_version),
            id,
            uuid,
        })
    }

    fn package_file_name(&self) -> String {
        format!("{}.xpi", self.uuid)
    }
}

/// What the user is asked before an extension is installed. All the text is fit to show in the browser's UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallPrompt {
    pub id: String,
    pub name: String,
    pub version: String,
    /// The APIs that the extension may use, such as "storage" or "webRequest".
    pub api_permissions: Vec<String>,
    /// The match patterns of the sites whose pages the extension may read and change, all of them, the broadest first.
    pub hosts: Vec<String>,
    /// Whether the extension may read and change the pages of all websites.
    pub all_websites: bool,
    /// The version that is installed now, if this updates an installed extension.
    pub installed_version: Option<String>,
    /// Whether the extension replaces one with the same ID that is loaded from a directory, as for development, whose
    /// data is deleted.
    pub replaces_folder_copy: bool,
}

/// How an extension uses a match pattern, which decides what the pattern grants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PatternUse {
    /// A host permission grants every page of each host that it matches, whatever the path.
    HostPermission,
    /// A content script runs only in the pages whose URL the pattern matches, its path included.
    ContentScript,
}

// Whether the pattern, as the extension uses it, reaches every website, which is any page of any http or https host.
fn covers_all_websites(pattern: &str, pattern_use: PatternUse) -> bool {
    let Ok(pattern) = MatchPattern::parse(pattern) else {
        return false;
    };
    ["http", "https"].into_iter().any(|scheme| match pattern_use {
        PatternUse::HostPermission => pattern.matches_every_host_with_scheme(scheme),
        PatternUse::ContentScript => pattern.matches_all_urls_with_scheme(scheme),
    })
}

// How much a match pattern covers, lowest for the broadest, so that the prompt lists those first: all URLs, then all
// websites, then every host of a scheme, then a domain with all its subdomains, the shorter domain first, then single
// hosts.
fn breadth_of_pattern(pattern: &str) -> (u8, usize) {
    // NB: "<all_urls>" also matches URLs of other schemes than those of websites, as file: URLs.
    if pattern == "<all_urls>" {
        return (0, 0);
    }
    if covers_all_websites(pattern, PatternUse::ContentScript) {
        return (0, 1);
    }
    let host = pattern
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .unwrap_or_default();
    if host == "*" {
        return (1, 0);
    }
    match host.strip_prefix("*.") {
        Some(domain) => (2, domain.split('.').count()),
        None => (3, 0),
    }
}

/// The most permissions and match patterns that an install prompt shows, together.
pub const MAX_PROMPT_ENTRIES: usize = 4096;
/// The most bytes of text of the permissions and match patterns that an install prompt shows, together.
pub const MAX_PROMPT_TEXT_LENGTH: usize = 256 * 1024;

/// The prompt for the install of the extension with the manifest, given the extension of the same ID that is installed,
/// if any. The hosts are those of the host permissions and those that content scripts run on, since a content script
/// can read and change the pages it runs in. An extension that asks for more than a prompt shows is refused, as the
/// user would not see all that they accept.
pub fn install_prompt(
    id: &str,
    display_name: &str,
    manifest: &Manifest,
    installed: Option<&InstalledExtension>,
) -> Result<InstallPrompt, String> {
    // NB: What the extension asks for is told apart as the manifest has it, and each is shown in full, so that no two
    //     look like one.
    let mut seen_permissions = HashSet::new();
    let api_permissions: Vec<String> = manifest
        .permissions
        .api
        .iter()
        .filter(|permission| seen_permissions.insert(permission.as_str()))
        .map(|permission| escape_ui_text(permission))
        .collect();
    let mut all_websites = false;
    let mut seen_hosts = HashSet::new();
    let mut hosts = Vec::new();
    let host_permissions = manifest
        .permissions
        .hosts
        .iter()
        .map(|pattern| (pattern, PatternUse::HostPermission));
    let content_script_patterns = manifest
        .content_scripts
        .iter()
        .flat_map(|entry| entry.matches.iter())
        .map(|pattern| (pattern, PatternUse::ContentScript));
    for (pattern, pattern_use) in host_permissions.chain(content_script_patterns) {
        all_websites |= covers_all_websites(pattern, pattern_use);
        if seen_hosts.insert(pattern.as_str()) {
            hosts.push(pattern.as_str());
        }
    }
    hosts.sort_by(|a, b| breadth_of_pattern(a).cmp(&breadth_of_pattern(b)).then_with(|| a.cmp(b)));
    let hosts: Vec<String> = hosts.into_iter().map(escape_ui_text).collect();
    let text_length: usize = api_permissions.iter().chain(&hosts).map(String::len).sum();
    if api_permissions.len() + hosts.len() > MAX_PROMPT_ENTRIES || text_length > MAX_PROMPT_TEXT_LENGTH {
        return Err(format!(
            "{display_name} asks for more permissions and sites than can be shown before it is installed, so it was \
             not installed"
        ));
    }
    Ok(InstallPrompt {
        id: id.to_owned(),
        name: display_name.to_owned(),
        // NB: The version is kept as the manifest has it, as the extension is told it, and is made fit to show where it
        //     is shown.
        version: manifest.version.clone(),
        api_permissions,
        hosts,
        all_websites,
        installed_version: installed.map(|installed| installed.version.clone()),
        replaces_folder_copy: false,
    })
}

/// Judges the package of an extension before the user is asked to install it. Only a package that this accepts is
/// installed.
// FIXME: Check the signature of the package, once the browser knows whose signatures it trusts. Until then, unsigned
//        packages are accepted, as the user picked the file.
pub fn judge_package(_package: &[u8]) -> Result<(), String> {
    Ok(())
}

// Puts a copy of the package at the other path, but leaves it where it is, so that it can be replaced in one step.
fn keep_aside(package: &Path, aside: &Path) -> std::io::Result<()> {
    // NB: A file left at the other path may be a link to the package itself, which a copy would empty.
    match std::fs::remove_file(aside) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // NB: A link to the same file needs no copy, but not every file system has them.
    std::fs::hard_link(package, aside).or_else(|_| std::fs::copy(package, aside).map(|_| ()))
}

// Puts the new package back where it was staged, and the installed one, if any, back in its place, in one step.
fn put_back(package: &Path, staged_package: &Path, previous_package: Option<&Path>) {
    match previous_package {
        Some(previous_package) => {
            keep_aside(package, staged_package).ok();
            std::fs::rename(previous_package, package).ok();
        }
        None => {
            std::fs::rename(package, staged_package).ok();
        }
    }
}

/// The installed extensions of a profile.
#[derive(Debug)]
pub struct InstalledExtensions {
    // The directory of the profile's extensions, or none if the browser keeps no installed extensions.
    directory: Option<PathBuf>,
    // NB: If the list cannot be read, no installed extension loads, and nothing is written over what the list holds.
    entries: Result<Vec<InstalledExtension>, String>,
    // NB: Tests make the list fail to be written this way, as no file permission stops every user from writing it.
    #[cfg(test)]
    pub(crate) fail_list_writes: bool,
}

impl InstalledExtensions {
    /// Reads the list in the directory of the profile's extensions, and deletes the packages that waited for the user's
    /// answer when the browser last stopped. Returns the warnings about what is skipped.
    pub fn open(directory: Option<&Path>) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let entries = match directory {
            Some(directory) => Self::read(directory, &mut warnings, &mut Vec::new()),
            None => Ok(Vec::new()),
        };
        if let Err(error) = &entries {
            warnings.push(format!("No installed extension loads: {error}"));
        }
        let installed = Self {
            directory: directory.map(Path::to_path_buf),
            entries,
            #[cfg(test)]
            fail_list_writes: false,
        };
        (installed, warnings)
    }

    /// Deletes the packages that waited for an answer that never came, as the browser stopped before. Only the browser
    /// that owns the profile does this, as another one may wait for an answer right then.
    pub fn delete_pending_packages(&self) {
        let Some(directory) = &self.directory else {
            return;
        };
        let Ok(packages) = std::fs::read_dir(directory.join(PACKAGES_DIRECTORY_NAME)) else {
            return;
        };
        for package in packages.flatten() {
            if package
                .file_name()
                .to_string_lossy()
                .starts_with(PENDING_PACKAGE_PREFIX)
            {
                // NB: Another one is made for the next install, so a package that stays changes nothing.
                std::fs::remove_file(package.path()).ok();
            }
        }
    }

    fn list_path(directory: &Path) -> PathBuf {
        directory.join(LIST_FILE_NAME)
    }

    // Reads the list, and gives the entries that it skips as not valid as they are in the file, for update() to write
    // back unchanged, as the package, the UUID and the storage of such an entry are kept for it. So is one that names
    // the UUID of an entry before it for another ID, as one of the two is damaged. An entry for an extension that is
    // listed already is dropped, so that it never takes the place of the one that is listed first.
    fn read(
        directory: &Path,
        warnings: &mut Vec<String>,
        skipped: &mut Vec<Value>,
    ) -> Result<Vec<InstalledExtension>, String> {
        let path = Self::list_path(directory);
        let text = match std::fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
            Ok(text) => text,
        };
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&text) else {
            return Err(format!("{} is not a JSON object", path.display()));
        };
        let Some(Value::Array(values)) = object.get("extensions") else {
            return Err(format!("{} has no list of extensions", path.display()));
        };
        let mut entries: Vec<InstalledExtension> = Vec::new();
        for value in values {
            match InstalledExtension::from_json(value) {
                Ok(entry) if entries.iter().any(|other| other.id == entry.id) => {
                    // NB: Only the entry is dropped. A package with another name that it named stays where it is.
                    warnings.push(format!(
                        "Dropped an entry of the installed extension {}, which is listed twice. Its package {} is \
                         left in place",
                        entry.id,
                        entry.package_file_name()
                    ));
                }
                Ok(entry) if entries.iter().any(|other| other.uuid == entry.uuid) => {
                    warnings.push(format!(
                        "Skipped the installed extension {}, whose UUID is that of another installed extension",
                        entry.id
                    ));
                    skipped.push(value.clone());
                }
                Ok(entry) => entries.push(entry),
                Err(error) => {
                    warnings.push(format!("Skipped an installed extension: {error}"));
                    skipped.push(value.clone());
                }
            }
        }
        Ok(entries)
    }

    fn directory(&self) -> Result<&Path, String> {
        self.directory
            .as_deref()
            .ok_or_else(|| "This browser keeps no installed extensions".to_owned())
    }

    pub fn entries(&self) -> &[InstalledExtension] {
        self.entries.as_deref().unwrap_or_default()
    }

    pub fn find(&self, id: &str) -> Option<&InstalledExtension> {
        self.entries().iter().find(|entry| entry.id == id)
    }

    /// The path of the package of the installed extension.
    pub fn package_path(&self, entry: &InstalledExtension) -> Option<PathBuf> {
        let directory = self.directory.as_ref()?;
        Some(directory.join(PACKAGES_DIRECTORY_NAME).join(entry.package_file_name()))
    }

    /// Changes the list as the file holds it right then, under a lock that the other processes of the profile take
    /// too, and writes it. What is in memory is what the file holds, so a change that fails or is not written leaves
    /// out all of its changes.
    fn update<T>(
        &mut self,
        change: impl FnOnce(&mut Vec<InstalledExtension>) -> Result<T, String>,
    ) -> Result<T, String> {
        self.update_and_finish(change, |_, _| {})
    }

    // Changes the list as update() does, then gives what the change gave and whether the list was written to finish,
    // which runs still under the lock.
    fn update_and_finish<T>(
        &mut self,
        change: impl FnOnce(&mut Vec<InstalledExtension>) -> Result<T, String>,
        finish: impl FnOnce(&T, bool),
    ) -> Result<T, String> {
        if let Err(error) = &self.entries {
            return Err(error.clone());
        }
        let directory = self.directory()?.to_path_buf();
        let path = Self::list_path(&directory);
        // NB: The lock is released when it is dropped, as when this returns.
        let _lock = profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Create)?;
        let mut warnings = Vec::new();
        let mut skipped = Vec::new();
        let entries = Self::read(&directory, &mut warnings, &mut skipped)?;
        let mut changed_entries = entries.clone();
        let result = change(&mut changed_entries).and_then(|value| {
            let values = changed_entries.iter().map(InstalledExtension::to_json).chain(skipped);
            let list = Value::Object(Map::from_iter([(
                "extensions".to_owned(),
                Value::Array(values.collect()),
            )]));
            let written = serde_json::to_string_pretty(&list)
                .map_err(|error| error.to_string())
                .and_then(|text| {
                    #[cfg(test)]
                    if self.fail_list_writes {
                        return Err(format!("Could not write {}", path.display()));
                    }
                    profile_files::replace(&path, text.as_bytes(), MissingDirectory::Create)
                        .map_err(|error| format!("Could not write {}: {error}", path.display()))
                });
            finish(&value, written.is_ok());
            written.map(|()| value)
        });
        self.entries = Ok(if result.is_ok() { changed_entries } else { entries });
        result
    }

    /// Copies the package of an extension, which the user picked, to where it waits for the user's answer. Returns the
    /// path of the copy, which is what gets judged and installed, so that a change to the picked file meanwhile changes
    /// nothing.
    pub fn stage_package(&self, package: &[u8]) -> Result<PathBuf, String> {
        if let Err(error) = &self.entries {
            return Err(error.clone());
        }
        let packages = self.directory()?.join(PACKAGES_DIRECTORY_NAME);
        let path = packages.join(format!("{PENDING_PACKAGE_PREFIX}{}.xpi", generate_uuid()));
        profile_files::replace(&path, package, MissingDirectory::Create)
            .map_err(|error| format!("Could not copy the extension into the profile: {error}"))?;
        Ok(path)
    }

    /// Installs the staged package of the extension that the prompt is about, which the user accepted, in place of the
    /// installed extension with the same ID, if any, which keeps its UUID. Returns the path of the installed package.
    /// If the install fails, the staged package and the installed one are where they were.
    pub fn install(
        &mut self,
        staged_package: &Path,
        prompt: &InstallPrompt,
        now: u64,
    ) -> Result<(InstalledExtension, PathBuf), String> {
        let packages = self.directory()?.join(PACKAGES_DIRECTORY_NAME);
        // NB: A copy of the package that is installed already is kept aside until the list names the new one, so that a
        //     list that fails to be written still names the package that is in place. The new package replaces the
        //     installed one in one step, so a package is at its path wherever the browser stops.
        let change = |entries: &mut Vec<InstalledExtension>| {
            // NB: Another prompt may have installed the extension since this one was made, so what the user accepted
            //     must still be what is installed: nothing for an install, and the version it showed for an update.
            let installed_version = entries
                .iter()
                .find(|entry| entry.id == prompt.id && !entry.removed)
                .map(|entry| &entry.version);
            if installed_version != prompt.installed_version.as_ref() {
                return Err(format!(
                    "{} was installed or updated meanwhile, so it was not changed. Install it again to see what it \
                     asks for now",
                    prompt.name
                ));
            }
            let entry = match entries.iter_mut().find(|entry| entry.id == prompt.id) {
                Some(entry) => entry,
                None => {
                    let uuid = loop {
                        let uuid = generate_uuid();
                        if !entries.iter().any(|entry| entry.uuid == uuid) {
                            break uuid;
                        }
                    };
                    entries.push(InstalledExtension {
                        id: prompt.id.clone(),
                        name: String::new(),
                        version: String::new(),
                        uuid,
                        enabled: true,
                        install_time: now,
                        update_time: now,
                        removed: false,
                        first_load_pending: true,
                        previous_version: None,
                    });
                    entries.last_mut().expect("an entry was just added")
                }
            };
            if entry.removed {
                // NB: The user removed the extension, so installing it again is a new install, as the prompt said,
                //     even if a removal that is not done yet leaves it its data.
                entry.first_load_pending = true;
                entry.previous_version = None;
            } else if !entry.first_load_pending && entry.previous_version.is_none() {
                // NB: An update that has not loaded yet is still an update of the version that ran before it.
                entry.previous_version = Some(entry.version.clone());
            }
            entry.name = prompt.name.clone();
            entry.version = prompt.version.clone();
            entry.update_time = now;
            // NB: The user installed the extension, so it is wanted, even if it was removed or disabled before.
            entry.enabled = true;
            entry.removed = false;
            let path = packages.join(entry.package_file_name());
            let aside = packages.join(format!("{PENDING_PACKAGE_PREFIX}{}.previous.xpi", entry.uuid));
            let previous_package = match keep_aside(&path, &aside) {
                Ok(()) => Some(aside),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("Could not install the extension: {error}")),
            };
            if let Err(error) = std::fs::rename(staged_package, &path) {
                if let Some(previous_package) = previous_package {
                    std::fs::remove_file(previous_package).ok();
                }
                return Err(format!("Could not install the extension: {error}"));
            }
            // NB: The list may only name the package once its new name is on the disk.
            if let Err(error) = profile_files::sync_directory(&packages) {
                put_back(&path, staged_package, previous_package.as_deref());
                return Err(format!("Could not install the extension: {error}"));
            }
            Ok((entry.clone(), path, previous_package))
        };
        // NB: This is done under the lock of the list too, so that no other process changes the packages meanwhile.
        let finish = |(_, path, previous_package): &(InstalledExtension, PathBuf, Option<PathBuf>),
                      is_written: bool| {
            if !is_written {
                put_back(path, staged_package, previous_package.as_deref());
            } else if let Some(previous_package) = previous_package {
                std::fs::remove_file(previous_package).ok();
            }
        };
        let (installed, path, _) = self.update_and_finish(change, finish)?;
        Ok((installed, path))
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id && !entry.removed)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            entry.enabled = enabled;
            Ok(())
        })
    }

    /// Notes that the installed extension loaded for the first time since it was installed or updated.
    pub fn did_first_load(&mut self, id: &str) -> Result<(), String> {
        self.update(|entries| {
            if let Some(entry) = entries.iter_mut().find(|entry| entry.id == id) {
                entry.first_load_pending = false;
                entry.previous_version = None;
            }
            Ok(())
        })
    }

    /// Marks the installed extension as removed, so that it is deleted at the next start, as it is loaded now. Returns
    /// the UUID of the extension that is marked.
    pub fn mark_removed(&mut self, id: &str) -> Result<String, String> {
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            entry.removed = true;
            entry.enabled = false;
            Ok(entry.uuid.clone())
        })
    }

    /// Deletes the package of the installed extension, and takes it off the list. The extension is marked as removed
    /// first, unless it was marked already with the UUID given, so that a deletion that fails or is not written is
    /// tried again at the next start. What else was kept for it is deleted before the package, and only while the list
    /// still has the extension marked as removed with the same UUID, as another browser of the profile may have
    /// installed it again meanwhile.
    pub fn remove(
        &mut self,
        id: &str,
        marked_uuid: Option<&str>,
        delete_what_was_kept: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let uuid = match marked_uuid {
            Some(uuid) => uuid.to_owned(),
            None => self.mark_removed(id)?,
        };
        let packages = self.directory()?.join(PACKAGES_DIRECTORY_NAME);
        self.update(|entries| {
            let index = entries
                .iter()
                .position(|entry| entry.id == id && entry.removed && entry.uuid == uuid)
                .ok_or_else(|| format!("The extension {id} is no longer to be removed"))?;
            delete_what_was_kept()?;
            match std::fs::remove_file(packages.join(entries[index].package_file_name())) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("Could not delete the package of {id}: {error}"));
                }
                _ => {}
            }
            entries.remove(index);
            Ok(())
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    fn manifest_of(text: &str) -> Manifest {
        Manifest::from_json(serde_json::from_str::<Value>(text).unwrap().as_object().unwrap()).unwrap()
    }

    fn update_prompt(id: &str, version: &str, installed_version: &str) -> InstallPrompt {
        InstallPrompt {
            installed_version: Some(installed_version.to_owned()),
            ..prompt(id, version)
        }
    }

    fn prompt(id: &str, version: &str) -> InstallPrompt {
        InstallPrompt {
            id: id.to_owned(),
            name: "Name".to_owned(),
            version: version.to_owned(),
            api_permissions: Vec::new(),
            hosts: Vec::new(),
            all_websites: false,
            installed_version: None,
            replaces_folder_copy: false,
        }
    }

    #[test]
    fn the_prompt_names_the_permissions_and_says_all_websites_plainly() {
        let manifest = manifest_of(
            r#"{ "manifest_version": 2, "name": "T", "version": "1.2",
                 "permissions": ["storage", "tabs", "storage", "https://a.example/*", "*://*/*"],
                 "content_scripts": [{ "matches": ["https://b.example/*", "https://a.example/*"], "js": ["a.js"] }] }"#,
        );
        let prompt = install_prompt("t@example.com", "T", &manifest, None).unwrap();
        assert_eq!(prompt.version, "1.2");
        assert_eq!(prompt.api_permissions, ["storage", "tabs"]);
        assert_eq!(prompt.hosts, ["*://*/*", "https://a.example/*", "https://b.example/*"]);
        assert!(prompt.all_websites);
        assert_eq!(prompt.installed_version, None);

        let manifest = manifest_of(
            r#"{ "manifest_version": 3, "name": "T", "version": "2",
                 "host_permissions": ["https://c.example/*"] }"#,
        );
        let installed = InstalledExtension {
            id: "t@example.com".to_owned(),
            name: "T".to_owned(),
            version: "1".to_owned(),
            uuid: generate_uuid(),
            enabled: true,
            install_time: 1,
            update_time: 1,
            removed: false,
            first_load_pending: false,
            previous_version: None,
        };
        let prompt = install_prompt("t@example.com", "T", &manifest, Some(&installed)).unwrap();
        assert_eq!(prompt.hosts, ["https://c.example/*"]);
        assert!(!prompt.all_websites);
        assert_eq!(prompt.installed_version.as_deref(), Some("1"));
    }

    #[test]
    fn all_websites_is_any_pattern_for_every_host() {
        for pattern in ["<all_urls>", "*://*/*", "*://*:*/*", "https://*/*", "http://*/*"] {
            assert!(covers_all_websites(pattern, PatternUse::HostPermission), "{pattern}");
            assert!(covers_all_websites(pattern, PatternUse::ContentScript), "{pattern}");
        }
        for pattern in [
            "https://*.example/*",
            "file:///*",
            "https://example.com/*",
            "https://*:8080/*",
            "*",
        ] {
            assert!(!covers_all_websites(pattern, PatternUse::HostPermission), "{pattern}");
            assert!(!covers_all_websites(pattern, PatternUse::ContentScript), "{pattern}");
        }
        // NB: A host permission grants every page of a host, so only a content script is limited by the path.
        assert!(covers_all_websites("https://*/docs/*", PatternUse::HostPermission));
        assert!(!covers_all_websites("https://*/docs/*", PatternUse::ContentScript));

        let manifest = manifest_of(
            r#"{ "manifest_version": 3, "name": "T", "version": "1",
                 "content_scripts": [{ "matches": ["https://*/docs/*"], "js": ["a.js"] }] }"#,
        );
        let prompt = install_prompt("t@example.com", "T", &manifest, None).unwrap();
        assert!(!prompt.all_websites);
        assert_eq!(prompt.hosts, ["https://*/docs/*"]);
    }

    #[test]
    fn the_prompt_tells_apart_what_differs_only_where_it_would_be_cut_short() {
        let long_path = "a".repeat(1100);
        let first = format!("https://example.com/{long_path}1");
        let second = format!("https://example.com/{long_path}2");
        let permissions: Vec<String> = (0..50_000).map(|index| format!("permission{}", index % 3)).collect();
        let manifest = manifest_of(&format!(
            r#"{{ "manifest_version": 3, "name": "T", "version": "1", "permissions": {},
                 "host_permissions": ["{first}", "{second}", "{first}"] }}"#,
            serde_json::to_string(&permissions).unwrap()
        ));
        let prompt = install_prompt("t@example.com", "T", &manifest, None).unwrap();
        assert_eq!(prompt.hosts, [first, second]);
        assert_eq!(
            prompt.api_permissions.len(),
            manifest.permissions.api.iter().collect::<HashSet<_>>().len()
        );
    }

    #[test]
    fn an_extension_that_asks_for_more_than_the_prompt_shows_is_refused() {
        let prompt_of = |permissions: Vec<String>| {
            let manifest = manifest_of(&format!(
                r#"{{ "manifest_version": 3, "name": "T", "version": "1", "permissions": {} }}"#,
                serde_json::to_string(&permissions).unwrap()
            ));
            install_prompt("t@example.com", "T", &manifest, None)
        };
        let many = |count: usize| (0..count).map(|index| format!("permission{index}")).collect();
        assert!(prompt_of(many(MAX_PROMPT_ENTRIES)).is_ok());
        assert!(prompt_of(many(MAX_PROMPT_ENTRIES + 1)).is_err());

        // Escapes make the text longer than the manifest has it.
        let invisible = "\u{200B}".repeat(MAX_PROMPT_TEXT_LENGTH / 8);
        assert!(prompt_of(vec![invisible.clone()]).is_ok());
        assert!(prompt_of(vec![invisible.clone() + "\u{200B}"]).is_err());
    }

    #[test]
    fn the_prompt_lists_every_host_the_broadest_first() {
        let mut hosts: Vec<String> = (0..20)
            .map(|index| format!("https://site{index:02}.example/*"))
            .collect();
        hosts.push("https://*.bank.example.com/*".to_owned());
        hosts.push("ws://*/*".to_owned());
        hosts.push("https://*.example/*".to_owned());
        hosts.push("*://*/*".to_owned());
        hosts.push("<all_urls>".to_owned());
        let manifest = manifest_of(&format!(
            r#"{{ "manifest_version": 3, "name": "T", "version": "1", "host_permissions": {} }}"#,
            serde_json::to_string(&hosts).unwrap()
        ));
        let prompt = install_prompt("t@example.com", "T", &manifest, None).unwrap();
        assert!(prompt.all_websites);
        assert_eq!(prompt.hosts.len(), hosts.len());
        assert_eq!(
            prompt.hosts[..6],
            [
                "<all_urls>",
                "*://*/*",
                "ws://*/*",
                "https://*.example/*",
                "https://*.bank.example.com/*",
                "https://site00.example/*"
            ]
        );
    }

    #[test]
    fn an_install_is_kept_and_an_update_keeps_its_uuid() {
        let profile = TemporaryDirectory::new("installed");
        let (mut installed, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert!(warnings.is_empty());

        let staged = installed.stage_package(b"version 1").unwrap();
        let (entry, path) = installed.install(&staged, &prompt("t@example.com", "1"), 10).unwrap();
        assert!(!staged.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert_eq!(path, installed.package_path(&entry).unwrap());
        installed.set_enabled("t@example.com", false).unwrap();

        let staged = installed.stage_package(b"version 2").unwrap();
        let (updated, updated_path) = installed
            .install(&staged, &update_prompt("t@example.com", "2", "1"), 20)
            .unwrap();
        assert_eq!(updated.uuid, entry.uuid);
        assert_eq!(updated_path, path);
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert_eq!((updated.install_time, updated.update_time), (10, 20));
        assert!(updated.enabled);

        let (reopened, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert!(warnings.is_empty());
        assert_eq!(reopened.entries(), [updated]);
    }

    #[test]
    fn an_unanswered_install_leaves_nothing_behind() {
        let profile = TemporaryDirectory::new("installed");
        let (installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"package").unwrap();
        assert!(staged.exists());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(staged.exists());
        reopened.delete_pending_packages();
        assert!(!staged.exists());
        assert!(reopened.entries().is_empty());
        assert!(!profile.path.join(LIST_FILE_NAME).exists());
    }

    #[test]
    fn an_update_whose_list_is_not_written_keeps_the_installed_package() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"version 1").unwrap();
        let (_, path) = installed.install(&staged, &prompt("t@example.com", "1"), 1).unwrap();

        let staged = installed.stage_package(b"version 2").unwrap();
        let fresh_staged = installed.stage_package(b"fresh").unwrap();
        installed.fail_list_writes = true;
        let update = installed.install(&staged, &update_prompt("t@example.com", "2", "1"), 2);
        let fresh = installed.install(&fresh_staged, &prompt("fresh@example.com", "1"), 2);
        installed.fail_list_writes = false;
        assert!(update.unwrap_err().starts_with("Could not write"));
        assert!(fresh.unwrap_err().starts_with("Could not write"));

        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert_eq!(std::fs::read(&staged).unwrap(), b"version 2");
        assert_eq!(std::fs::read(&fresh_staged).unwrap(), b"fresh");
        let packages = profile.path.join(PACKAGES_DIRECTORY_NAME);
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 3);
        assert_eq!(installed.entries().len(), 1);
        assert_eq!(installed.entries()[0].version, "1");
    }

    #[test]
    fn an_update_that_stops_midway_leaves_the_installed_package_in_place() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"version 1").unwrap();
        let (entry, path) = installed.install(&staged, &prompt("t@example.com", "1"), 1).unwrap();
        let aside = profile
            .path
            .join(PACKAGES_DIRECTORY_NAME)
            .join(format!("{PENDING_PACKAGE_PREFIX}{}.previous.xpi", entry.uuid));

        // The browser stops right after an update keeps the installed package aside, twice, and starts again.
        for _ in 0..2 {
            keep_aside(&path, &aside).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        }
        let (mut reopened, _) = InstalledExtensions::open(Some(&profile.path));
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert!(!aside.exists());

        let staged = reopened.stage_package(b"version 2").unwrap();
        reopened
            .install(&staged, &update_prompt("t@example.com", "2", "1"), 2)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert!(!aside.exists());
    }

    #[test]
    fn an_answer_installs_only_what_its_prompt_showed() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let first = installed.stage_package(b"version 1").unwrap();
        let second = installed.stage_package(b"version 2").unwrap();
        // Both prompts say "Add", and the second is accepted first.
        let (_, path) = installed.install(&second, &prompt("t@example.com", "2"), 1).unwrap();
        let error = installed.install(&first, &prompt("t@example.com", "1"), 2).unwrap_err();
        assert!(error.contains("meanwhile"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert_eq!(installed.entries()[0].version, "2");

        // An update that showed another installed version than the one there now is refused too.
        let third = installed.stage_package(b"version 3").unwrap();
        assert!(
            installed
                .install(&third, &update_prompt("t@example.com", "3", "1"), 3)
                .is_err()
        );
        installed
            .install(&third, &update_prompt("t@example.com", "3", "2"), 3)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 3");
    }

    #[test]
    fn a_failed_change_leaves_the_list_as_it_was() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"package").unwrap();
        std::fs::remove_file(&staged).unwrap();
        assert!(installed.install(&staged, &prompt("t@example.com", "1"), 1).is_err());
        assert!(installed.entries().is_empty());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(reopened.entries().is_empty());
    }

    #[test]
    fn a_removed_extension_loses_its_package_unless_what_was_kept_stays() {
        let profile = TemporaryDirectory::new("installed");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"package").unwrap();
        let (_, path) = installed.install(&staged, &prompt("t@example.com", "1"), 1).unwrap();

        installed.mark_removed("t@example.com").unwrap();
        let entry = &installed.entries()[0];
        assert!(entry.removed && !entry.enabled);
        assert!(installed.set_enabled("t@example.com", true).is_err());

        let uuid = installed.entries()[0].uuid.clone();
        assert!(
            installed
                .remove("t@example.com", Some(&uuid), || Err("busy".to_owned()))
                .is_err()
        );
        assert!(path.exists());
        assert_eq!(installed.entries().len(), 1);
        installed.remove("t@example.com", Some(&uuid), || Ok(())).unwrap();
        assert!(!path.exists());
        assert!(installed.entries().is_empty());
    }

    #[test]
    fn a_removal_that_fails_is_marked_for_the_next_start() {
        let profile = TemporaryDirectory::new("installed");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"package").unwrap();
        let (entry, path) = installed.install(&staged, &prompt("t@example.com", "1"), 1).unwrap();
        assert!(
            installed
                .remove("t@example.com", None, || Err("busy".to_owned()))
                .is_err()
        );
        assert!(path.exists());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(reopened.entries()[0].removed);

        // An extension that was installed again meanwhile is not removed by a removal that was asked for before.
        let staged = installed.stage_package(b"package").unwrap();
        installed.install(&staged, &prompt("t@example.com", "2"), 2).unwrap();
        assert!(installed.remove("t@example.com", Some(&entry.uuid), || Ok(())).is_err());
        assert!(path.exists());
        assert!(!installed.entries()[0].removed);
    }

    #[test]
    fn a_corrupt_list_loads_nothing_and_is_not_written_over() {
        let profile = TemporaryDirectory::new("installed");
        profile.write(LIST_FILE_NAME, "not json");
        let (mut installed, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert_eq!(warnings.len(), 1);
        assert!(installed.entries().is_empty());
        assert!(installed.stage_package(b"package").is_err());
        assert!(installed.set_enabled("t@example.com", false).is_err());
        assert_eq!(
            std::fs::read_to_string(profile.path.join(LIST_FILE_NAME)).unwrap(),
            "not json"
        );
    }

    #[test]
    fn entries_that_are_not_valid_are_skipped_with_a_warning() {
        let profile = TemporaryDirectory::new("installed");
        let uuid = generate_uuid();
        profile.write(
            LIST_FILE_NAME,
            &format!(
                r#"{{ "extensions": [
                    {{ "id": "good@example.com", "uuid": "{uuid}", "version": "1" }},
                    {{ "id": "../escape", "uuid": "{other}" }},
                    {{ "id": "no-uuid@example.com", "uuid": "../../file" }},
                    {{ "id": "good@example.com", "uuid": "{other}" }},
                    {{ "id": "string@example.com", "uuid": "{third}", "enabled": "false" }},
                    {{ "id": "removed@example.com", "uuid": "{fourth}", "removed": 1 }},
                    {{ "id": "time@example.com", "uuid": "{fifth}", "installTime": -1 }},
                    7
                ] }}"#,
                other = generate_uuid(),
                third = generate_uuid(),
                fourth = generate_uuid(),
                fifth = generate_uuid()
            ),
        );
        let (installed, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert_eq!(warnings.len(), 7);
        assert_eq!(installed.entries().len(), 1);
        let entry = &installed.entries()[0];
        assert_eq!(
            (entry.id.as_str(), entry.uuid.as_str()),
            ("good@example.com", uuid.as_str())
        );
        assert!(entry.enabled);
        assert_eq!(
            installed.package_path(entry).unwrap(),
            profile.path.join(PACKAGES_DIRECTORY_NAME).join(format!("{uuid}.xpi"))
        );
    }

    #[test]
    fn entries_that_are_skipped_are_written_back_unchanged() {
        let profile = TemporaryDirectory::new("installed");
        let skipped = format!(
            r#"{{ "id": "string@example.com", "uuid": "{}", "enabled": "false", "unknown": [1] }}"#,
            generate_uuid()
        );
        let good_uuid = generate_uuid();
        let same_uuid = format!(r#"{{ "id": "other@example.com", "uuid": "{good_uuid}" }}"#);
        profile.write(
            LIST_FILE_NAME,
            &format!(
                r#"{{ "extensions": [ {skipped}, {{ "id": "good@example.com", "uuid": "{good_uuid}" }},
                    {{ "id": "good@example.com", "uuid": "{}" }}, {same_uuid} ] }}"#,
                generate_uuid()
            ),
        );
        let (mut installed, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert_eq!(warnings.len(), 3);
        installed.set_enabled("good@example.com", false).unwrap();

        let (reopened, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert_eq!(warnings.len(), 2);
        assert_eq!(reopened.entries().len(), 1);
        assert!(!reopened.entries()[0].enabled);
        let list: Value =
            serde_json::from_str(&std::fs::read_to_string(profile.path.join(LIST_FILE_NAME)).unwrap()).unwrap();
        let extensions = list["extensions"].as_array().unwrap();
        assert!(extensions.contains(&serde_json::from_str(&skipped).unwrap()));
        // An entry with the UUID of another is damaged, so it is kept as it is too.
        assert!(extensions.contains(&serde_json::from_str(&same_uuid).unwrap()));

        // An entry for an extension that is listed twice is dropped, so none takes the place of one that is removed.
        assert_eq!(extensions.len(), 3);
        installed.remove("good@example.com", None, || Ok(())).unwrap();
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(reopened.find("good@example.com").is_none());
    }

    #[test]
    fn a_browser_without_a_profile_installs_nothing() {
        let (mut installed, warnings) = InstalledExtensions::open(None);
        assert!(warnings.is_empty());
        assert!(installed.stage_package(b"package").is_err());
        assert!(installed.mark_removed("t@example.com").is_err());
    }
}
