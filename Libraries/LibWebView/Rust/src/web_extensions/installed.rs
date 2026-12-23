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

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::extension_uuids::{generate_uuid, is_valid_uuid};
use super::manifest::{MAX_MATCH_PATTERNS, MAX_VERSION_LENGTH, Manifest, Permissions, is_valid_extension_id};
use super::permission_text::{Grants, PermissionGroup, describe_permissions, describe_update, has_all_websites};
use super::profile_files::{self, MissingDirectory};
use super::ui_text::{MAX_NAME_LENGTH, sanitize_ui_text};
use super::{permissions, resource_path, signature, zip_archive};

/// The file that lists the installed extensions, in the directory of the profile's extensions.
pub const LIST_FILE_NAME: &str = "InstalledExtensions.json";
/// The directory with the packages of the installed extensions, in the directory of the profile's extensions.
pub const PACKAGES_DIRECTORY_NAME: &str = "Installed";
// The start of the name of a package that waits for the user to accept its install.
const PENDING_PACKAGE_PREFIX: &str = ".pending-";
// Older browsers delete all .pending- files on startup, including those they do not recognize.
const BACKUP_PREFIX: &str = ".rollback-";

/// An installed extension, as the list keeps it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledExtension {
    /// The verified signer of a signed install. Its local ID may differ after migration.
    pub verified_id: Option<String>,
    /// SHA-256 of exactly the package the user approved. Older profiles have no recorded approval.
    pub package_digest: Option<String>,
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
    /// The host permissions that the user approved as the extension was last installed, if the install recorded them.
    pub approved_hosts: Option<Vec<String>>,
    /// The optional permissions that the user granted the extension since, which an update keeps while the new
    /// version names them as optional.
    pub granted_permissions: Permissions,
    pub user_scripts_approved: bool,
    /// Whether the user lets the extension run in private windows. An update keeps it, a new install does not.
    pub private_browsing_allowed: bool,
}

impl InstalledExtension {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "packageDigest": self.package_digest,
            "verifiedId": self.verified_id,
            "name": self.name,
            "version": self.version,
            "uuid": self.uuid,
            "enabled": self.enabled,
            "installTime": self.install_time,
            "updateTime": self.update_time,
            "removed": self.removed,
            "firstLoadPending": self.first_load_pending,
            "previousVersion": self.previous_version,
            "approvedHosts": self.approved_hosts,
            "grantedPermissions": permissions::to_json(&self.granted_permissions),
            "userScriptsApproved": self.user_scripts_approved,
            "privateBrowsingAllowed": self.private_browsing_allowed,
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
        // NB: A manifest has no more match patterns than this, so a longer list is not one that an install recorded.
        let hosts = |value: &Value| match value {
            Value::Null => Some(None),
            Value::Array(hosts) if hosts.len() <= MAX_MATCH_PATTERNS => hosts
                .iter()
                .map(|host| host.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .map(Some),
            _ => None,
        };
        Ok(Self {
            name: sanitize_ui_text(&name, MAX_NAME_LENGTH),
            version: Some(version).filter(is_version).unwrap_or_default(),
            enabled: field(object, &id, "enabled", Value::as_bool, true)?,
            install_time: field(object, &id, "installTime", Value::as_u64, 0)?,
            update_time: field(object, &id, "updateTime", Value::as_u64, 0)?,
            removed: field(object, &id, "removed", Value::as_bool, false)?,
            verified_id: field(object, &id, "verifiedId", optional_text, None)?,
            package_digest: field(object, &id, "packageDigest", optional_text, None)?,
            first_load_pending: field(object, &id, "firstLoadPending", Value::as_bool, false)?,
            previous_version: field(object, &id, "previousVersion", optional_text, None)?.filter(is_version),
            approved_hosts: field(object, &id, "approvedHosts", hosts, None)?,
            // NB: Grants that cannot be read are none, rather than the reason that the extension does not load.
            granted_permissions: object
                .get("grantedPermissions")
                .and_then(permissions::from_json)
                .unwrap_or_default(),
            user_scripts_approved: object.get("userScriptsApproved").and_then(Value::as_bool) == Some(true),
            private_browsing_allowed: field(object, &id, "privateBrowsingAllowed", Value::as_bool, false)?,
            id,
            uuid,
        })
    }

    fn backup_file_name(&self) -> String {
        format!("{BACKUP_PREFIX}{}.{}.xpi", self.uuid, self.update_time)
    }

    fn package_file_name(&self) -> String {
        format!("{}.xpi", self.uuid)
    }
}

/// What the user is asked before an extension is installed. All the text is fit to show in the browser's UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallPrompt {
    pub verified_id: Option<String>,
    pub signed: bool,
    pub package_digest: String,
    pub id: String,
    pub name: String,
    pub version: String,
    /// What the extension may do, or for an update, what it may do that the installed version could not.
    pub groups: Vec<PermissionGroup>,
    /// For an update, what the installed version could do too.
    pub kept_groups: Vec<PermissionGroup>,
    /// Whether the extension may read and change the pages of all websites.
    pub all_websites: bool,
    /// The version that is installed now, if this updates an installed extension.
    pub installed_version: Option<String>,
    /// Whether the extension replaces one with the same ID that is loaded from a directory, as for development, whose
    /// data is deleted.
    pub replaces_folder_copy: bool,
    pub is_reapproval: bool,
    /// The host permissions of the extension, which the install records as what the user approved.
    pub hosts: Vec<String>,
    /// The permissions that the extension asks for, and those that it may ask for later, which decide what an update
    /// keeps of the optional permissions that the user granted.
    pub permissions: Permissions,
    pub optional_permissions: Permissions,
    pub manifest_version: u64,
}

/// The text of the install prompt, other than what the extension may do, which the browser's UI lays out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallPromptText {
    pub title: String,
    pub version_line: String,
    /// What comes before the groups of what the extension may do, or what an update adds.
    pub intro: String,
    /// What comes before the groups of what an update keeps, if it keeps anything.
    pub kept_intro: Option<String>,
    pub notice: &'static str,
}

impl InstallPrompt {
    pub fn text(&self) -> InstallPromptText {
        let version = sanitize_ui_text(&self.version, MAX_NAME_LENGTH);
        let (title, version_line, intro) = match &self.installed_version {
            Some(_) if self.is_reapproval => (
                format!("Allow “{}”?", self.name),
                match self.id.strip_suffix(super::manifest::UNDECLARED_ID_SUFFIX) {
                    Some(copy) => format!("Version {version} · Copy {copy}"),
                    None => format!("Version {version}"),
                },
                if self.groups.is_empty() {
                    "No permissions needed."
                } else {
                    "It can:"
                },
            ),
            Some(installed_version) => (
                format!("Update \u{201c}{}\u{201d}?", self.name),
                format!(
                    "Version {} to {version}",
                    sanitize_ui_text(installed_version, MAX_NAME_LENGTH)
                ),
                if self.groups.is_empty() {
                    "No new permissions."
                } else {
                    "New in this version:"
                },
            ),
            None => (
                format!("Add \u{201c}{}\u{201d}?", self.name),
                format!("Version {version}"),
                if self.groups.is_empty() {
                    "No permissions needed."
                } else {
                    "It can:"
                },
            ),
        };
        InstallPromptText {
            title,
            version_line,
            intro: intro.to_owned(),
            kept_intro: (!self.kept_groups.is_empty()).then(|| "Already allowed".to_owned()),
            notice: if self.is_reapproval && !self.signed {
                "This unsigned extension can access its saved data. Ladybird can’t verify who made it."
            } else if self.is_reapproval {
                "Mozilla signed this extension. It can access its saved data."
            } else if self.verified_id.as_ref().is_some_and(|signer| signer != &self.id) {
                "Mozilla signed this extension. This update can access the extension’s saved data."
            } else if self.signed {
                "Mozilla signed this extension."
            } else if self.installed_version.is_some() {
                "This unsigned update will inherit the extension’s permissions and can access its saved data."
            } else {
                "Ladybird can’t verify who made this unsigned extension."
            },
        }
    }
}

/// The most lines of what an extension may do that an install prompt shows, together.
pub const MAX_PROMPT_ENTRIES: usize = 4096;
/// The most bytes of text of what an extension may do that an install prompt shows, together.
pub const MAX_PROMPT_TEXT_LENGTH: usize = 256 * 1024;

/// The prompt for the install of the extension with the manifest, given the extension of the same ID that is installed,
/// if any, and what that one was granted, if it is known. An update that asks for more than the installed version is told
/// apart, and one whose installed version is not known is told in full, as new. An extension that asks for more than a
/// prompt shows is refused, as the user would not see all that they accept.
pub fn install_prompt(
    id: &str,
    display_name: &str,
    manifest: &Manifest,
    installed: Option<&InstalledExtension>,
    installed_grants: Option<&Grants>,
) -> Result<InstallPrompt, String> {
    let groups = describe_permissions(manifest);
    let all_websites = has_all_websites(&groups);
    let (groups, kept_groups) = match (installed, installed_grants) {
        (Some(_), Some(installed_grants)) => describe_update(&Grants::of_manifest(manifest), installed_grants),
        _ => (groups, Vec::new()),
    };
    let lines = || groups.iter().chain(&kept_groups).flat_map(|group| group.lines.iter());
    let text_length: usize = lines().map(String::len).sum();
    if lines().count() > MAX_PROMPT_ENTRIES || text_length > MAX_PROMPT_TEXT_LENGTH {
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
        groups,
        kept_groups,
        all_websites,
        installed_version: installed.map(|installed| installed.version.clone()),
        signed: false,
        verified_id: None,
        package_digest: String::new(),
        replaces_folder_copy: false,
        is_reapproval: false,
        hosts: manifest.permissions.hosts.clone(),
        permissions: manifest.permissions.clone(),
        optional_permissions: manifest.optional_permissions.clone(),
        manifest_version: manifest.manifest_version,
    })
}

// Puts a copy of the package at the other path, but leaves it where it is, so that it can be replaced in one step.
fn keep_aside(package: &Path, aside: &Path) -> std::io::Result<()> {
    // NB: A file left at the other path may be a link to the package itself, which a copy would empty.
    match std::fs::remove_file(aside) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // NB: A link to the same file needs no copy, but not every file system has them.
    if std::fs::hard_link(package, aside).is_ok() {
        return Ok(());
    }
    let metadata = std::fs::symlink_metadata(package)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("The previous package is not a regular file"));
    }
    let bytes = resource_path::read_at_most(package, zip_archive::MAX_ARCHIVE_LENGTH)
        .map_err(|_| std::io::Error::other("Could not read the previous package"))?;
    profile_files::replace_with_temporary_prefix(aside, &bytes, MissingDirectory::Fail, PENDING_PACKAGE_PREFIX)
}

fn put_back(package: &Path, previous_package: Option<&Path>) {
    if let Some(previous) = previous_package {
        std::fs::rename(previous, package).ok();
    } else {
        std::fs::remove_file(package).ok();
    }
}

pub(super) fn approved_package(path: &Path, digest: &str) -> Option<Vec<u8>> {
    let bytes = resource_path::read_at_most(path, zip_archive::MAX_ARCHIVE_LENGTH).ok()?;
    (signature::digest(&bytes).ok()? == digest).then_some(bytes)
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

    /// Reconcile interrupted updates before discarding unanswered prompts. Only the profile owner
    /// does this at startup, before it accepts any installs.
    pub fn delete_pending_packages(&self) {
        let Some(directory) = &self.directory else {
            return;
        };
        let Ok(packages) = std::fs::read_dir(directory.join(PACKAGES_DIRECTORY_NAME)) else {
            return;
        };
        for package in packages.flatten() {
            let name = package.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Some((uuid, _)) = name.strip_prefix(BACKUP_PREFIX).and_then(|name| name.split_once('.')) {
                // The list rename may have survived a process crash without a directory
                // sync. Make that approval durable before retiring its recovery copy.
                if profile_files::sync_directory(directory).is_err() || !self.recover_update(uuid, &package.path()) {
                    continue;
                }
            } else if !name.starts_with(PENDING_PACKAGE_PREFIX) {
                continue;
            }
            std::fs::remove_file(package.path()).ok();
        }
    }

    // A crash between replacing the package and committing the list leaves the old digest
    // in the list. Keep the backup until the approved package is in place.
    fn recover_update(&self, uuid: &str, backup: &Path) -> bool {
        let Some(entry) = self.entries().iter().find(|entry| entry.uuid == uuid) else {
            return false;
        };
        let Some(path) = self.package_path(entry) else {
            return false;
        };
        let Some(directory) = path.parent() else {
            return false;
        };
        let previous = match &entry.package_digest {
            Some(digest) if approved_package(&path, digest).is_some() => {
                return profile_files::sync_directory(directory).is_ok();
            }
            Some(digest) => approved_package(backup, digest),
            // The first approval never committed. Restore the original unapproved bytes.
            // The list still has no digest, so this cannot grant permission to run.
            None if backup == path.with_file_name(entry.backup_file_name()) => {
                resource_path::read_at_most(backup, zip_archive::MAX_ARCHIVE_LENGTH).ok()
            }
            // An older writer updated the legacy entry since this backup was made.
            None => return false,
        };
        let Some(bytes) = previous else {
            return false;
        };
        profile_files::replace_with_temporary_prefix(&path, &bytes, MissingDirectory::Fail, PENDING_PACKAGE_PREFIX)
            .is_ok()
            && profile_files::sync_directory(directory).is_ok()
    }

    // Wait for a concurrent package replacement to commit or roll back before
    // retrying a load against the list that belongs to it.
    pub(super) fn reread_after_update(&mut self, warnings: &mut Vec<String>) -> Result<(), String> {
        let directory = self.directory()?;
        let path = Self::list_path(directory);
        let _lock = profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Fail)?;
        let entries = Self::read(directory, warnings, &mut Vec::new())?;
        self.entries = Ok(entries);
        Ok(())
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
        // Old writers drop signer and digest fields when changing even one entry. Use a
        // distinct list key so they refuse to edit a profile once it records approvals.
        // Only a successful list write commits the new format.
        let Some(Value::Array(values)) = object.get("extensionsV2").or_else(|| object.get("extensions")) else {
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

    /// The UUIDs of all the entries of the list as the file holds it now, also of disabled and removed extensions. A
    /// list that cannot be read, or has an entry that is skipped or dropped, is an error, as the UUID of that entry is
    /// not known.
    pub fn uuids_of_all_entries(&self) -> Result<Vec<String>, String> {
        let Some(directory) = &self.directory else {
            return Ok(Vec::new());
        };
        let mut warnings = Vec::new();
        let entries = Self::read(directory, &mut warnings, &mut Vec::new())?;
        if let Some(warning) = warnings.into_iter().next() {
            return Err(warning);
        }
        Ok(entries.into_iter().map(|entry| entry.uuid).collect())
    }

    // A migrated extension keeps its generated ID for storage but also owns the ID from
    // its signing certificate. Neither ID may belong to a different installation.
    pub(super) fn identity_conflicts(entries: &[InstalledExtension], id: &str, verified_id: Option<&str>) -> bool {
        entries.iter().any(|entry| {
            // Even a pending removal still owns its storage until cleanup completes.
            if entry.id == id {
                return entry.verified_id.is_some() && entry.verified_id.as_deref() != verified_id;
            }
            entry.verified_id.as_deref() == Some(id)
                || verified_id.is_some_and(|signer| entry.id == signer || entry.verified_id.as_deref() == Some(signer))
        })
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
                "extensionsV2".to_owned(),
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
    /// path of the copy, which is checked again on acceptance, so that a change to the picked file meanwhile changes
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

    /// Installs the verified package bytes. An update keeps the extension's UUID and replaces
    /// the package at its existing path.
    pub fn install(
        &mut self,
        package: &[u8],
        prompt: &InstallPrompt,
        now: u64,
    ) -> Result<(InstalledExtension, PathBuf), String> {
        let directory = self.directory()?.to_owned();
        let packages = directory.join(PACKAGES_DIRECTORY_NAME);
        // NB: A copy of the package that is installed already is kept aside until the list names the new one, so that a
        //     list that fails to be written still names the package that is in place. The new package replaces the
        //     installed one in one step, so a package is at its path wherever the browser stops.
        let change = |entries: &mut Vec<InstalledExtension>| {
            // NB: Another prompt may have installed the extension since this one was made, so what the user accepted
            //     must still be what is installed: nothing for an install, and the version it showed for an update.
            let installed = entries.iter().find(|entry| entry.id == prompt.id && !entry.removed);
            if installed.map(|entry| &entry.version) != prompt.installed_version.as_ref()
                || (prompt.is_reapproval && installed.is_none_or(|entry| !entry.enabled))
                || Self::identity_conflicts(entries, &prompt.id, prompt.verified_id.as_deref())
            {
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
                        verified_id: None,
                        package_digest: None,
                        first_load_pending: true,
                        previous_version: None,
                        approved_hosts: None,
                        granted_permissions: Permissions::default(),
                        user_scripts_approved: false,
                        private_browsing_allowed: false,
                    });
                    entries.last_mut().expect("an entry was just added")
                }
            };
            if entry.removed {
                // NB: The user removed the extension, so installing it again is a new install, as the prompt said,
                //     even if a removal that is not done yet leaves it its data.
                entry.install_time = now;
                entry.first_load_pending = true;
                entry.previous_version = None;
                entry.granted_permissions = Permissions::default();
                entry.private_browsing_allowed = false;
            } else {
                // Picking the same legacy XPI from disk also renews approval.
                let approval_only = entry.version == prompt.version
                    && (prompt.is_reapproval
                        || (entry.package_digest.is_none()
                            && resource_path::matches_contents(&packages.join(entry.package_file_name()), package)));
                if !approval_only && !entry.first_load_pending && entry.previous_version.is_none() {
                    // NB: An update that has not loaded yet is still an update of the version that ran before it.
                    entry.previous_version = Some(entry.version.clone());
                }
                // NB: The update keeps only the grants that it still names as optional, also if it does not load now,
                //     as for a disabled extension.
                entry.granted_permissions = if prompt.is_reapproval || entry.package_digest.is_none() {
                    // Review shows only required permissions. Ask again for optional access.
                    Permissions::default()
                } else {
                    permissions::grantable(
                        &entry.granted_permissions,
                        &prompt.optional_permissions,
                        &prompt.permissions,
                    )
                };
            }
            entry.user_scripts_approved &= prompt.manifest_version == 3 && entry.granted_permissions.has("userScripts");
            // NB: An update keeps the extension disabled if the user disabled it, as other browsers do. Installing the
            //     version that is installed again, or one that was removed, is how the user asks for it back.
            if entry.removed || entry.version == prompt.version {
                entry.enabled = true;
            }
            let aside = packages.join(entry.backup_file_name());
            let previous_digest = entry.package_digest.take();
            entry.verified_id = prompt.verified_id.clone();
            entry.package_digest = Some(prompt.package_digest.clone());
            entry.name = prompt.name.clone();
            entry.version = prompt.version.clone();
            entry.approved_hosts = Some(prompt.hosts.clone());
            entry.update_time = now;
            entry.removed = false;
            let path = packages.join(entry.package_file_name());
            // Startup may have retained the only good copy after a failed recovery.
            // Never replace it with an unapproved or missing active package.
            let retained = aside.is_file()
                && previous_digest.as_ref().is_none_or(|digest| {
                    approved_package(&path, digest).is_none() && approved_package(&aside, digest).is_some()
                });
            let previous_package = if retained {
                Some(aside)
            } else {
                // Two operations may share a timestamp. Before reusing a backup name,
                // make sure the list cannot roll back to the approval that needs it.
                if aside.try_exists().map_err(|error| error.to_string())? {
                    profile_files::sync_directory(&directory)
                        .map_err(|error| format!("Could not save the installed list: {error}"))?;
                }
                match keep_aside(&path, &aside) {
                    Ok(()) => Some(aside),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(format!("Could not install the extension: {error}")),
                }
            };
            // Make the recovery copy durable before replacing the package.
            if previous_package.is_some() {
                profile_files::sync_directory(&packages)
                    .map_err(|error| format!("Could not save the previous extension: {error}"))?;
            }
            if let Err(error) = profile_files::replace_with_temporary_prefix(
                &path,
                package,
                MissingDirectory::Create,
                PENDING_PACKAGE_PREFIX,
            ) {
                if !retained && let Some(previous_package) = previous_package {
                    std::fs::remove_file(previous_package).ok();
                }
                return Err(format!("Could not install the extension: {error}"));
            }
            // NB: The list may only name the package once its new name is on the disk.
            if let Err(error) = profile_files::sync_directory(&packages) {
                put_back(&path, previous_package.as_deref());
                return Err(format!("Could not install the extension: {error}"));
            }
            Ok((entry.clone(), path, previous_package))
        };
        // NB: This is done under the lock of the list too, so that no other process changes the packages meanwhile.
        let finish = |(_, path, previous_package): &(InstalledExtension, PathBuf, Option<PathBuf>),
                      is_written: bool| {
            if !is_written {
                put_back(path, previous_package.as_deref());
            } else if let Some(previous_package) = previous_package
                && profile_files::sync_directory(&directory).is_ok()
            {
                // Keep the recovery copy until the list's new directory entry is durable.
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

    /// Enables the extension, unless it is blocked, which is asked of its entry as the file holds it, and of the path of
    /// its package. Returns whether it was enabled.
    pub fn enable_unless(
        &mut self,
        id: &str,
        is_blocked: impl Fn(&InstalledExtension, &Path) -> bool,
    ) -> Result<bool, String> {
        let packages = self.directory()?.join(PACKAGES_DIRECTORY_NAME);
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id && !entry.removed)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            if is_blocked(entry, &packages.join(entry.package_file_name())) {
                return Ok(false);
            }
            entry.enabled = true;
            Ok(true)
        })
    }

    /// Disables the enabled extensions that are blocked, which is asked as enable_unless() does.
    pub fn disable_if(&mut self, is_blocked: impl Fn(&InstalledExtension, &Path) -> bool) -> Result<(), String> {
        let packages = self.directory()?.join(PACKAGES_DIRECTORY_NAME);
        self.update(|entries| {
            for entry in entries.iter_mut().filter(|entry| entry.enabled && !entry.removed) {
                entry.enabled = !is_blocked(entry, &packages.join(entry.package_file_name()));
            }
            Ok(())
        })
    }

    /// Grants the installed extension userScripts, or takes it away, and leaves its other grants as they are.
    pub fn set_user_scripts_allowed(&mut self, id: &str, allowed: bool) -> Result<(), String> {
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id && !entry.removed)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            let granted = &mut entry.granted_permissions.api;
            granted.retain(|name| name != "userScripts");
            if allowed {
                if granted.len() >= permissions::MAX_GRANTED {
                    return Err("The extension has too many permissions".to_owned());
                }
                granted.push("userScripts".to_owned());
            }
            entry.user_scripts_approved = allowed;
            Ok(())
        })
    }

    /// Keeps the optional permissions that the user granted the installed extension.
    pub fn set_granted_permissions(
        &mut self,
        id: &str,
        granted: &Permissions,
        manifest_version: u64,
        user_scripts_change: Option<bool>,
    ) -> Result<(), String> {
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id && !entry.removed)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            // Another browser of the profile may have revoked userScripts since this one read its grants.
            let approved = user_scripts_change
                .unwrap_or_else(|| entry.user_scripts_approved && entry.granted_permissions.has("userScripts"));
            entry.granted_permissions = granted.clone();
            entry.user_scripts_approved = manifest_version == 3 && approved;
            if manifest_version == 3 {
                if !approved {
                    entry.granted_permissions.api.retain(|name| name != "userScripts");
                } else if !granted.has("userScripts") {
                    if granted.api.len() >= permissions::MAX_GRANTED {
                        return Err("The extension has too many permissions".to_owned());
                    }
                    entry.granted_permissions.api.push("userScripts".to_owned());
                }
            }
            Ok(())
        })
    }

    /// Keeps whether the user lets the installed extension run in private windows.
    pub fn set_private_browsing_allowed(&mut self, id: &str, allowed: bool) -> Result<(), String> {
        self.update(|entries| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id && !entry.removed)
                .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
            entry.private_browsing_allowed = allowed;
            Ok(())
        })
    }

    /// Notes that the installed extension was told that it was installed or updated.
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
            let prefix = format!("{BACKUP_PREFIX}{uuid}.");
            let files = match std::fs::read_dir(&packages) {
                Ok(files) => Some(files),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("Could not list packages of {id}: {error}")),
            };
            for file in files.into_iter().flatten() {
                let file = file.map_err(|error| error.to_string())?;
                if file.file_name().to_string_lossy().starts_with(&prefix) {
                    std::fs::remove_file(file.path())
                        .map_err(|error| format!("Could not remove backup of {id}: {error}"))?;
                }
            }
            if let Err(error) = std::fs::remove_file(packages.join(entries[index].package_file_name()))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("Could not delete the package of {id}: {error}"));
            }
            entries.remove(index);
            Ok(())
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::permission_text::covers_all_websites;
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
            groups: Vec::new(),
            kept_groups: Vec::new(),
            all_websites: false,
            installed_version: None,
            signed: false,
            verified_id: None,
            package_digest: String::new(),
            replaces_folder_copy: false,
            is_reapproval: false,
            hosts: vec!["https://example.com/*".to_owned()],
            permissions: Permissions::default(),
            optional_permissions: Permissions::default(),
            manifest_version: 2,
        }
    }

    fn lines_of(groups: &[PermissionGroup]) -> Vec<&str> {
        groups
            .iter()
            .flat_map(|group| group.lines.iter().map(String::as_str))
            .collect()
    }

    #[test]
    fn the_prompt_tells_what_the_extension_may_do_and_what_an_update_adds() {
        let manifest = manifest_of(
            r#"{ "manifest_version": 2, "name": "T", "version": "1.2",
                 "permissions": ["storage", "tabs", "storage", "https://a.example/*", "*://*/*"],
                 "content_scripts": [{ "matches": ["https://b.example/*", "https://a.example/*"], "js": ["a.js"] }] }"#,
        );
        let prompt = install_prompt("t@example.com", "T", &manifest, None, None).unwrap();
        assert_eq!(prompt.version, "1.2");
        assert_eq!(
            lines_of(&prompt.groups),
            [
                "Read and change every website you visit, including what you type",
                "See your open tabs",
                "Save its own data"
            ]
        );
        assert!(prompt.kept_groups.is_empty());
        assert!(prompt.all_websites);
        assert_eq!(prompt.installed_version, None);

        let installed = InstalledExtension {
            id: "t@example.com".to_owned(),
            name: "T".to_owned(),
            version: "1".to_owned(),
            uuid: generate_uuid(),
            enabled: true,
            install_time: 1,
            update_time: 1,
            removed: false,
            verified_id: None,
            package_digest: None,
            first_load_pending: false,
            previous_version: None,
            approved_hosts: None,
            granted_permissions: Permissions::default(),
            user_scripts_approved: false,
            private_browsing_allowed: false,
        };
        let installed_grants = Grants::of_manifest(&manifest_of(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["storage"] }"#,
        ));
        let manifest = manifest_of(
            r#"{ "manifest_version": 3, "name": "T", "version": "2", "permissions": ["storage"],
                 "host_permissions": ["*://c.example/*"] }"#,
        );
        let prompt = install_prompt(
            "t@example.com",
            "T",
            &manifest,
            Some(&installed),
            Some(&installed_grants),
        )
        .unwrap();
        assert_eq!(lines_of(&prompt.groups), ["Read and change c.example"]);
        assert_eq!(lines_of(&prompt.kept_groups), ["Save its own data"]);
        assert!(!prompt.all_websites);
        assert_eq!(prompt.installed_version.as_deref(), Some("1"));

        // An update whose installed version is not known is told in full.
        let prompt = install_prompt("t@example.com", "T", &manifest, Some(&installed), None).unwrap();
        assert_eq!(lines_of(&prompt.groups).len(), 2);
        assert!(prompt.kept_groups.is_empty());
    }

    #[test]
    fn all_websites_is_any_pattern_for_every_host() {
        for pattern in ["<all_urls>", "*://*/*", "*://*:*/*", "https://*/*", "http://*/*"] {
            assert!(covers_all_websites(pattern, true), "{pattern}");
            assert!(covers_all_websites(pattern, false), "{pattern}");
        }
        for pattern in [
            "https://*.example/*",
            "file:///*",
            "https://example.com/*",
            "https://*:8080/*",
            "*",
        ] {
            assert!(!covers_all_websites(pattern, true), "{pattern}");
            assert!(!covers_all_websites(pattern, false), "{pattern}");
        }
        // NB: A host permission grants every page of a host, so only a content script is limited by the path.
        assert!(covers_all_websites("https://*/docs/*", true));
        assert!(!covers_all_websites("https://*/docs/*", false));

        let manifest = manifest_of(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "content_scripts": [{ "matches": ["https://*/docs/*"], "js": ["a.js"] }] }"#,
        );
        let prompt = install_prompt("t@example.com", "T", &manifest, None, None).unwrap();
        assert!(!prompt.all_websites);
        assert_eq!(
            lines_of(&prompt.groups),
            ["Read and change some pages on every website"]
        );
    }

    #[test]
    fn the_prompt_tells_a_site_once_whatever_the_paths_of_its_patterns() {
        let long_path = "a".repeat(1100);
        let first = format!("https://example.com/{long_path}1");
        let second = format!("https://example.com/{long_path}2");
        let permissions: Vec<String> = (0..50_000).map(|index| format!("permission{}", index % 3)).collect();
        let manifest = manifest_of(&format!(
            r#"{{ "manifest_version": 3, "name": "T", "version": "1", "permissions": {},
                 "host_permissions": ["{first}", "{second}", "{first}"] }}"#,
            serde_json::to_string(&permissions).unwrap()
        ));
        let prompt = install_prompt("t@example.com", "T", &manifest, None, None).unwrap();
        let lines = lines_of(&prompt.groups);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "Read and change example.com");
    }

    #[test]
    fn an_extension_that_asks_for_more_than_the_prompt_shows_is_refused() {
        let prompt_of = |permissions: Vec<String>| {
            let manifest = manifest_of(&format!(
                r#"{{ "manifest_version": 3, "name": "T", "version": "1", "permissions": {} }}"#,
                serde_json::to_string(&permissions).unwrap()
            ));
            install_prompt("t@example.com", "T", &manifest, None, None)
        };
        let many = |count: usize| (0..count).map(|index| format!("permission{index}")).collect();
        assert!(prompt_of(many(MAX_PROMPT_ENTRIES)).is_ok());
        assert!(prompt_of(many(MAX_PROMPT_ENTRIES + 1)).is_err());
        // NB: So many permissions are refused at once, not after work that grows with the square of their number.
        assert!(prompt_of(many(200_000)).is_err());

        // Escapes make the text longer than the manifest has it.
        let invisible = "\u{200B}".repeat(MAX_PROMPT_TEXT_LENGTH / 8);
        assert!(prompt_of(vec![invisible.clone()]).is_ok());
        assert!(prompt_of(vec![invisible.clone() + "\u{200B}"]).is_err());
    }

    #[test]
    fn the_prompt_lists_every_site_the_broadest_first() {
        let mut hosts: Vec<String> = (0..20)
            .map(|index| format!("https://site{index:02}.example/*"))
            .collect();
        hosts.push("https://*.bank.example.com/*".to_owned());
        hosts.push("ws://*/*".to_owned());
        hosts.push("*://*.example/*".to_owned());
        let manifest = manifest_of(&format!(
            r#"{{ "manifest_version": 3, "name": "T", "version": "1", "host_permissions": {} }}"#,
            serde_json::to_string(&hosts).unwrap()
        ));
        let prompt = install_prompt("t@example.com", "T", &manifest, None, None).unwrap();
        assert!(!prompt.all_websites);
        let lines = lines_of(&prompt.groups);
        assert_eq!(lines.len(), hosts.len());
        assert_eq!(
            lines[..4],
            [
                "Read and change some pages on every website",
                "Read and change all example sites",
                "Read and change all bank.example.com sites",
                "Read and change site00.example",
            ]
        );
    }

    #[test]
    fn an_install_is_kept_and_an_update_keeps_its_uuid() {
        let profile = TemporaryDirectory::new("installed");
        let (mut installed, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert!(warnings.is_empty());

        let (entry, path) = installed
            .install(b"version 1", &prompt("t@example.com", "1"), 10)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert_eq!(path, installed.package_path(&entry).unwrap());
        installed.set_enabled("t@example.com", false).unwrap();
        let granted = |names: &[&str]| Permissions {
            api: names.iter().map(|name| (*name).to_owned()).collect(),
            ..Permissions::default()
        };
        installed
            .set_granted_permissions("t@example.com", &granted(&["cookies", "tabs"]), 2, None)
            .unwrap();
        installed.set_private_browsing_allowed("t@example.com", true).unwrap();

        let (updated, updated_path) = installed
            .install(
                b"version 2",
                &InstallPrompt {
                    optional_permissions: granted(&["tabs"]),
                    ..update_prompt("t@example.com", "2", "1")
                },
                20,
            )
            .unwrap();
        assert_eq!(updated.granted_permissions, granted(&["tabs"]));
        assert!(updated.private_browsing_allowed);
        assert_eq!(updated.uuid, entry.uuid);
        assert_eq!(updated_path, path);
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert_eq!((updated.install_time, updated.update_time), (10, 20));
        assert!(!updated.enabled);
        assert_eq!(updated.approved_hosts, Some(vec!["https://example.com/*".to_owned()]));

        let (reopened, warnings) = InstalledExtensions::open(Some(&profile.path));
        assert!(warnings.is_empty());
        assert_eq!(reopened.entries(), [updated]);
    }

    #[test]
    fn an_install_from_before_approved_hosts_were_recorded_has_none() {
        let entry = json!({ "id": "t@example.com", "uuid": generate_uuid() });
        assert_eq!(InstalledExtension::from_json(&entry).unwrap().approved_hosts, None);
        let entry = json!({ "id": "t@example.com", "uuid": generate_uuid(), "approvedHosts": [1] });
        assert!(InstalledExtension::from_json(&entry).is_err());
    }

    #[test]
    fn granted_permissions_that_cannot_be_read_are_none() {
        let entry = json!({ "id": "t@example.com", "uuid": generate_uuid() });
        assert_eq!(
            InstalledExtension::from_json(&entry).unwrap().granted_permissions,
            Permissions::default()
        );
        let mut extension = InstalledExtension::from_json(&entry).unwrap();
        extension.granted_permissions = Permissions {
            api: vec!["cookies".to_owned()],
            hosts: vec!["https://a.example/*".to_owned()],
            data_collection: vec!["searchTerms".to_owned()],
        };
        assert_eq!(InstalledExtension::from_json(&extension.to_json()).unwrap(), extension);
        for damaged in [
            json!(1),
            json!({ "permissions": [1], "origins": [] }),
            json!({ "permissions": [] }),
        ] {
            let entry = json!({ "id": "t@example.com", "uuid": generate_uuid(), "grantedPermissions": damaged });
            assert_eq!(
                InstalledExtension::from_json(&entry).unwrap().granted_permissions,
                Permissions::default()
            );
        }
    }

    #[test]
    fn an_unanswered_install_leaves_nothing_behind() {
        let profile = TemporaryDirectory::new("installed");
        let (installed, _) = InstalledExtensions::open(Some(&profile.path));
        let staged = installed.stage_package(b"package").unwrap();
        assert!(staged.exists());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(staged.exists());
        let interrupted = staged.with_file_name(format!("{PENDING_PACKAGE_PREFIX}{}.xpi.tmp-1-2", generate_uuid()));
        std::fs::write(&interrupted, b"partial").unwrap();
        reopened.delete_pending_packages();
        assert!(!interrupted.exists());
        assert!(!staged.exists());
        assert!(reopened.entries().is_empty());
        assert!(!profile.path.join(LIST_FILE_NAME).exists());
    }

    #[test]
    fn an_update_whose_list_is_not_written_keeps_the_installed_package() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let (_, path) = installed
            .install(b"version 1", &prompt("t@example.com", "1"), 1)
            .unwrap();

        installed.fail_list_writes = true;
        let update = installed.install(b"version 2", &update_prompt("t@example.com", "2", "1"), 2);
        let fresh = installed.install(b"fresh", &prompt("fresh@example.com", "1"), 2);
        installed.fail_list_writes = false;
        assert!(update.unwrap_err().starts_with("Could not write"));
        assert!(fresh.unwrap_err().starts_with("Could not write"));

        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        let packages = profile.path.join(PACKAGES_DIRECTORY_NAME);
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 1);
        assert_eq!(installed.entries().len(), 1);
        assert_eq!(installed.entries()[0].version, "1");
    }

    #[test]
    fn a_failed_repair_keeps_the_approved_copy_and_removal_cleans_up_its_backup() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let mut initial = prompt("t@example.com", "1");
        initial.package_digest = signature::digest(b"approved").unwrap();
        let (entry, path) = installed.install(b"approved", &initial, 1).unwrap();
        let backup = path.with_file_name(entry.backup_file_name());
        std::fs::rename(&path, &backup).unwrap();
        std::fs::write(&path, b"interrupted").unwrap();
        installed.fail_list_writes = true;
        assert!(
            installed
                .install(b"repair", &update_prompt(&entry.id, "2", "1"), 2)
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"approved");
        installed.fail_list_writes = false;
        std::fs::create_dir(&backup).unwrap();
        assert!(installed.remove(&entry.id, None, || Ok(())).is_err());
        assert!(installed.entries()[0].removed);
        std::fs::remove_dir(&backup).unwrap();
        std::fs::write(&backup, b"old").unwrap();
        installed.remove(&entry.id, Some(&entry.uuid), || Ok(())).unwrap();
        assert!(!backup.exists());
        assert!(!path.exists());
    }

    #[test]
    fn a_failed_change_preserves_the_legacy_list_and_a_newer_legacy_package() {
        let profile = TemporaryDirectory::new("profile");
        let uuid = generate_uuid();
        let list = json!({"extensions":[{"id":"a@example.com","uuid":uuid,"updateTime":2,"version":"1"}]}).to_string();
        profile.write(LIST_FILE_NAME, &list);
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let path = installed.package_path(&installed.entries()[0]).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"later update").unwrap();
        std::fs::write(path.with_file_name(format!("{BACKUP_PREFIX}{uuid}.1.xpi")), b"older").unwrap();
        installed.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"later update");
        installed.fail_list_writes = true;
        assert!(
            installed
                .install(b"new", &update_prompt("a@example.com", "2", "1"), 3)
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(profile.path.join(LIST_FILE_NAME)).unwrap(),
            list
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"later update");
    }

    #[test]
    fn approving_the_current_version_is_not_an_update() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let (entry, _) = installed.install(b"old", &prompt("t@example.com", "1"), 1).unwrap();
        installed.did_first_load(&entry.id).unwrap();
        let mut approval = update_prompt(&entry.id, "1", "1");
        approval.is_reapproval = true;
        let (approved, _) = installed.install(b"old", &approval, 2).unwrap();
        assert!(!approved.first_load_pending);
        assert!(approved.previous_version.is_none());
    }

    #[test]
    fn an_interrupted_first_approval_restores_the_unapproved_package() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let (entry, path) = installed.install(b"old", &prompt("t@example.com", "1"), 1).unwrap();
        installed
            .update(|entries| {
                entries[0].package_digest = None;
                Ok(())
            })
            .unwrap();
        let backup = path.with_file_name(entry.backup_file_name());
        keep_aside(&path, &backup).unwrap();
        profile_files::replace(&path, b"replacement", MissingDirectory::Fail).unwrap();
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert!(reopened.entries()[0].package_digest.is_none());
        assert!(!backup.exists());
    }

    #[test]
    fn an_update_that_stops_midway_leaves_the_installed_package_in_place() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let mut initial = prompt("t@example.com", "1");
        initial.package_digest = signature::digest(b"version 1").unwrap();
        let (entry, path) = installed.install(b"version 1", &initial, 1).unwrap();
        let aside = profile
            .path
            .join(PACKAGES_DIRECTORY_NAME)
            .join(entry.backup_file_name());

        // The browser stops right after an update keeps the installed package aside, twice, and starts again.
        for _ in 0..2 {
            keep_aside(&path, &aside).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        }
        let (mut reopened, _) = InstalledExtensions::open(Some(&profile.path));
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert!(!aside.exists());

        // The new bytes reached disk but the list still approves version 1.
        std::fs::write(&aside, b"version 1").unwrap();
        std::fs::write(&path, b"version 2").unwrap();
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert!(!aside.exists());

        // A backup that does not match the approval cannot repair a missing package.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&aside, b"unapproved").unwrap();
        reopened.delete_pending_packages();
        assert!(!path.exists());
        std::fs::write(&aside, b"version 1").unwrap();
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");

        // A stale backup must never replace a package that matches the committed list.
        std::fs::write(&aside, b"older").unwrap();
        reopened.delete_pending_packages();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 1");
        assert!(!aside.exists());

        reopened
            .install(b"version 2", &update_prompt("t@example.com", "2", "1"), 2)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert!(!aside.exists());
    }

    #[test]
    fn an_answer_installs_only_what_its_prompt_showed() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        // Both prompts say "Add", and the second is accepted first.
        let (_, path) = installed
            .install(b"version 2", &prompt("t@example.com", "2"), 1)
            .unwrap();
        let error = installed
            .install(b"version 1", &prompt("t@example.com", "1"), 2)
            .unwrap_err();
        assert!(error.contains("meanwhile"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"version 2");
        assert_eq!(installed.entries()[0].version, "2");

        // An update that showed another installed version than the one there now is refused too.
        assert!(
            installed
                .install(b"version 3", &update_prompt("t@example.com", "3", "1"), 3)
                .is_err()
        );
        installed
            .install(b"version 3", &update_prompt("t@example.com", "3", "2"), 3)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"version 3");
    }

    #[test]
    fn a_failed_change_leaves_the_list_as_it_was() {
        let profile = TemporaryDirectory::new("profile");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        std::fs::write(profile.path.join(PACKAGES_DIRECTORY_NAME), "not a directory").unwrap();
        assert!(installed.install(b"package", &prompt("t@example.com", "1"), 1).is_err());
        assert!(installed.entries().is_empty());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(reopened.entries().is_empty());
    }

    #[test]
    fn a_removed_extension_loses_its_package_unless_what_was_kept_stays() {
        let profile = TemporaryDirectory::new("installed");
        let (mut installed, _) = InstalledExtensions::open(Some(&profile.path));
        let (_, path) = installed.install(b"package", &prompt("t@example.com", "1"), 1).unwrap();
        installed.set_private_browsing_allowed("t@example.com", true).unwrap();

        installed.mark_removed("t@example.com").unwrap();
        let entry = &installed.entries()[0];
        assert!(entry.removed && !entry.enabled);
        assert!(installed.set_enabled("t@example.com", true).is_err());
        assert!(installed.set_private_browsing_allowed("t@example.com", true).is_err());
        // NB: Installing it again is a new install, which may not run in private windows until the user allows it.
        let (reinstalled, _) = installed.install(b"package", &prompt("t@example.com", "1"), 2).unwrap();
        assert!(!reinstalled.private_browsing_allowed);
        assert_eq!(reinstalled.install_time, 2);
        installed.mark_removed("t@example.com").unwrap();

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
        let (entry, path) = installed.install(b"package", &prompt("t@example.com", "1"), 1).unwrap();
        assert!(
            installed
                .remove("t@example.com", None, || Err("busy".to_owned()))
                .is_err()
        );
        assert!(path.exists());
        let (reopened, _) = InstalledExtensions::open(Some(&profile.path));
        assert!(reopened.entries()[0].removed);

        // An extension that was installed again meanwhile is not removed by a removal that was asked for before.
        installed.install(b"package", &prompt("t@example.com", "2"), 2).unwrap();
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
        assert!(list.get("extensions").is_none());
        let extensions = list["extensionsV2"].as_array().unwrap();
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
