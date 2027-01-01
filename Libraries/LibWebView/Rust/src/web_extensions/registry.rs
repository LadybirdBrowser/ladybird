/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The extensions that are loaded, each from an unpacked directory or from a packed one.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use liburl_rust::url::{ExtensionFlavor, is_double_dot_path_segment, is_single_dot_path_segment};
use liburl_rust::{BasicParseOptions, basic_parse};
use serde_json::{Map, Value};

use super::browser_settings;
use super::extension_files::{ExtensionFiles, FileReader, OpenError, ResolvedFile};
use super::extension_uuids::{ExtensionUuids, UuidError, generate_uuid, is_valid_uuid};
use super::installed::{self, InstallPrompt, InstalledExtension, InstalledExtensions};
use super::manifest::{self, Background, ContentScriptEntry, Manifest, ManifestError, ManifestErrorKind, Permissions};
use super::messages::{LocalizedMessages, MessageCatalog, locale_fallback_chain};
use super::permission_text::{Grants, PermissionGroup, describe_grants};
use super::permissions;
use super::registered_content_scripts::{self, UserScripts};
use super::resource_path::{self, ResourcePathError};
use super::signature;
use super::storage;
use super::toolbar_pins::ToolbarPins;
use super::ui_text;
use super::web_accessible_resources::{Requester, WebAccessibleResources};
use super::zip_archive::{self, ArchiveError};

/// The path of the page that an extension whose background is a list of scripts gets, which loads those scripts.
pub const GENERATED_BACKGROUND_PAGE_PATH: &str = "/_generated_background_page.html";

/// Why an extension could not be loaded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadError {
    InvalidSignature,
    ReplacementBlocked(String),
    Unsigned,
    NeedsApproval {
        signer: Option<String>,
    },
    NotFound(String),
    InvalidArchive(ArchiveError),
    NoManifest,
    CorruptFile(String),
    InvalidManifest(ManifestError),
    InvalidLocale {
        path: String,
        message: String,
    },
    MissingFile {
        key: String,
        path: String,
    },
    FileTooLarge {
        key: String,
        path: String,
    },
    ContentScriptsTooLarge {
        key: String,
        path: String,
    },
    AlreadyLoaded(String),
    Uuid(String),
    IdNotInstalled {
        installed_id: String,
        id: String,
    },
    IdChanged {
        previous_id: String,
        id: String,
    },
    IdOfAnotherDirectory {
        id: String,
        bound_directory: String,
        directory: String,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReplacementBlocked(reason) => formatter.write_str(reason),
            Self::InvalidSignature => {
                formatter.write_str("The extension signature is invalid or the package has changed")
            }
            Self::NeedsApproval { .. } => formatter.write_str("Review this extension before it can run"),
            Self::Unsigned => formatter.write_str("To load an unsigned package, enable unsigned extensions in Advanced settings and install it from about:extensions"),
            Self::NotFound(path) => write!(formatter, "{path} is neither a directory nor a packed extension"),
            Self::InvalidArchive(error) => write!(formatter, "Invalid packed extension: {error}"),
            Self::NoManifest => formatter.write_str("The extension has no manifest.json"),
            Self::CorruptFile(path) => write!(formatter, "The data of the file \"{path}\" is corrupt"),
            Self::InvalidManifest(error) => write!(formatter, "Invalid manifest.json: {error}"),
            Self::InvalidLocale { path, message } => write!(formatter, "Invalid {path}: {message}"),
            Self::MissingFile { key, path } => write!(formatter, "{key}: The file \"{path}\" does not exist"),
            Self::FileTooLarge { key, path } => write!(
                formatter,
                "{key}: The file \"{path}\" is larger than {} MiB",
                resource_path::MAX_RESOURCE_LENGTH / (1024 * 1024)
            ),
            Self::ContentScriptsTooLarge { key, path } => write!(
                formatter,
                "{key}: With \"{path}\", the content scripts take more than {} MiB, a file counting once per listing",
                MAX_CONTENT_SCRIPT_BYTES / (1024 * 1024)
            ),
            Self::AlreadyLoaded(id) => write!(formatter, "An extension with the ID {id} is loaded already"),
            Self::Uuid(message) => formatter.write_str(message),
            Self::IdNotInstalled { installed_id, id } => write!(
                formatter,
                "The package of the extension {installed_id} is now one of {id}"
            ),
            Self::IdChanged { previous_id, id } => write!(
                formatter,
                "The extension with the ID {previous_id} now declares the ID {id}"
            ),
            Self::IdOfAnotherDirectory {
                id,
                bound_directory,
                directory,
            } => write!(
                formatter,
                "The ID {id} belongs to the extension that was first loaded from {bound_directory}, so the one in \
                 {directory} may not use it. If the extension moved there, start the browser once with \
                 --forget-extension={id}, which deletes the data and the permissions of the extension with that ID, \
                 and then loads it as a new one"
            ),
        }
    }
}

impl LoadError {
    /// What the user is told of the error: one short sentence without paths or IDs, as the browser shows it in a
    /// dialog. Display gives the details, for the terminal.
    pub fn user_message(&self) -> &'static str {
        match self {
            Self::ReplacementBlocked(_) => "Review this extension to retry replacing the folder copy.",
            Self::InvalidSignature => "The signature is invalid or the extension has changed.",
            Self::NeedsApproval { .. } => "Review this extension before it can run.",
            Self::Unsigned => "Turn on “Allow unsigned extensions” in Advanced settings to use this extension.",
            Self::NotFound(_) => "The file is missing.",
            Self::InvalidArchive(_) | Self::NoManifest => "This file isn\u{2019}t an extension.",
            Self::InvalidManifest(error) => match error.kind {
                ManifestErrorKind::Invalid => "The extension is damaged.",
                ManifestErrorKind::Unsupported => "Ladybird doesn\u{2019}t support this kind of extension.",
                ManifestErrorKind::TooLarge => "The extension is too large.",
            },
            Self::CorruptFile(_) | Self::InvalidLocale { .. } => "The extension is damaged.",
            Self::MissingFile { .. } => "The extension is incomplete.",
            Self::FileTooLarge { .. } => "A file in the extension is too large.",
            Self::ContentScriptsTooLarge { .. } => "The extension is too large.",
            Self::AlreadyLoaded(_) => "The extension is already running.",
            Self::Uuid(_) => "Couldn\u{2019}t save the extension.",
            Self::IdNotInstalled { .. } | Self::IdChanged { .. } => "The extension changed after it was added.",
            Self::IdOfAnotherDirectory { .. } => "Another copy of this extension is in use.",
        }
    }
}

/// Why an extension could not be installed, or an installed one could not load.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallError {
    NotOwner,
    NotAFile,
    MultipleCopies,
    ReviewExisting,
    Unreadable(String),
    TooLarge,
    Load(LoadError),
    TooMuchToShow(String),
    NotInstalled(String),
    Profile(String),
    Changed(String),
}

impl From<String> for InstallError {
    fn from(message: String) -> Self {
        Self::Profile(message)
    }
}

impl From<LoadError> for InstallError {
    fn from(error: LoadError) -> Self {
        Self::Load(error)
    }
}

impl fmt::Display for InstallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOwner => formatter.write_str(
                "Extensions can be installed only in the browser that owns this profile, not in one that runs next to it",
            ),
            Self::MultipleCopies | Self::ReviewExisting => formatter.write_str(self.user_message()),
            Self::NotAFile => formatter.write_str("Only a packed extension, such as an .xpi file, can be installed"),
            Self::Unreadable(path) => write!(formatter, "Could not read {path}"),
            Self::TooLarge => write!(
                formatter,
                "The file is larger than {} MiB",
                zip_archive::MAX_ARCHIVE_LENGTH / (1024 * 1024)
            ),
            Self::Load(error) => error.fmt(formatter),
            Self::TooMuchToShow(message) | Self::Profile(message) | Self::Changed(message) => {
                formatter.write_str(message)
            }
            Self::NotInstalled(id) => write!(formatter, "No enabled extension with the ID {id} is installed"),
        }
    }
}

impl InstallError {
    /// What the user is told of the error, as LoadError::user_message() gives it.
    pub fn user_message(&self) -> &'static str {
        match self {
            Self::NotOwner => "Another copy of Ladybird is using this profile.",
            Self::ReviewExisting => "Review or remove the existing copy in about:extensions first.",
            Self::MultipleCopies => "This package conflicts with an installed extension.",
            Self::NotAFile => "Choose a file, not a folder.",
            Self::Unreadable(_) => "Couldn\u{2019}t read the file.",
            Self::TooLarge => "The file is too large.",
            Self::Load(error) => error.user_message(),
            Self::TooMuchToShow(_) => "The extension requests too many permissions.",
            Self::NotInstalled(_) => "The extension isn\u{2019}t installed.",
            Self::Profile(_) => "Couldn\u{2019}t save the extension.",
            Self::Changed(_) => "Something changed. Try again.",
        }
    }
}

/// Which files of an extension a request may load.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceAccess {
    /// Every file, for the extension's own pages, and for what the user asks for.
    All,
    /// Only the files that web_accessible_resources names, for anyone else.
    WebAccessibleOnly,
}

/// A file of an extension, with the path whose extension says what type of file it is.
#[derive(Debug)]
pub struct Resource {
    pub contents: Vec<u8>,
    pub relative_path: String,
}

/// Where the contents of a resource are: in a file of the extension, or made by the browser.
pub enum ResourceSource {
    File(FileReader),
    Contents(Vec<u8>),
}

/// A resource that locate_resource() found, with its path relative to the extension's directory.
pub struct LocatedResource {
    pub source: ResourceSource,
    pub relative_path: String,
}

/// A script or style sheet of a content script, read when the extension loads.
#[derive(Clone, Debug)]
pub struct ContentScriptFile {
    /// The path of the file, relative to the extension's directory.
    pub path: String,
    pub contents: String,
}

/// An entry of content_scripts, with its files read.
#[derive(Clone, Debug)]
pub struct ContentScript {
    pub entry: ContentScriptEntry,
    pub js: Vec<ContentScriptFile>,
    pub css: Vec<ContentScriptFile>,
}

#[derive(Debug)]
pub struct Extension {
    pub id: String,
    pub uuid: String,
    /// The kind of the extension, which decides the scheme of its URLs.
    pub flavor: ExtensionFlavor,
    /// The canonical path of the extension's directory, or of the file of a packed extension.
    pub root: PathBuf,
    files: ExtensionFiles,
    pub(super) signed: bool,
    pub manifest: Manifest,
    /// The manifest for runtime.getManifest(), with its messages filled in and its URLs resolved.
    pub manifest_json: Map<String, Value>,
    pub messages: Arc<LocalizedMessages>,
    pub content_scripts: Vec<ContentScript>,
    /// The file of user_scripts.api_script, read with the files of the content scripts.
    pub user_script_api_script: Option<ContentScriptFile>,
    web_accessible_resources: WebAccessibleResources,
    display_name: String,
    /// Whether the profile had no UUID for the extension before it loaded, as for an extension that was just installed,
    /// or one whose UUID is pinned.
    pub is_new_to_profile: bool,
    /// The version that ran before, if the version of the extension changed since it was last told of its install or
    /// update.
    pub previous_version: Option<String>,
    /// The optional permissions that the user granted the extension, which `manifest.permissions` has too.
    pub granted_optional_permissions: Permissions,
    /// Whether the extension runs in private windows, which the user decides. It stays the same while it is loaded.
    pub private_browsing_allowed: bool,
}

// Where an extension loaded from, and the ID that it was given, if any, so that it can load again from there.
#[derive(Clone, Debug)]
enum LoadSource {
    Directory { path: PathBuf, given_id: Option<String> },
    Installed,
}

/// Where the ID of an extension whose manifest declares none comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UndeclaredId<'a> {
    /// The path that the extension is loaded from, as for an extension that is loaded for development, so that the ID
    /// stays the same for as long as it is loaded from the same place.
    FromPath,
    /// A fallback for a staged package with neither a declared ID nor a signer.
    Staged(&'a str),
    /// An explicit ID for an independent test copy.
    Given(&'a str),
    /// The ID of an installed extension, which the browser gave it or its manifest declared. A package that declares
    /// another one is refused before anything is bound for that ID.
    Installed {
        id: &'a str,
        verified_id: Option<&'a str>,
        digest: Option<&'a str>,
        allow_unsigned: bool,
    },
}

// A 64-bit FNV-1a hash, which IDs are made from, as it stays the same across versions of the browser.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

// An ID for an extension whose manifest has none, which stays the same for as long as it is loaded from the same
// directory. It is a 64-bit FNV-1a hash of the directory's path.
fn id_for_directory(root: &Path) -> String {
    format!(
        "{:016x}{}",
        fnv1a_64(root.as_os_str().as_encoded_bytes()),
        manifest::UNDECLARED_ID_SUFFIX
    )
}

/// A random ID for an install with neither a declared ID nor a verified signer. Reinstalling
/// such a package creates a separate copy with its own storage.
pub fn new_undeclared_id() -> String {
    format!("{}{}", generate_uuid().replace('-', ""), manifest::UNDECLARED_ID_SUFFIX)
}

// Makes a path that the manifest names into the path of an extension URL, as a URL relative to the extension's root
// resolves it, but with empty segments dropped too. Nothing for a path that leaves the root.
// NB: A file name may have "#" and "?", which in a URL would end its path, so they are percent-encoded. Escapes that the
//     manifest has stay as they are, as they name the same file.
pub(crate) fn url_path_of(manifest_path: &str) -> Option<String> {
    let mut segments = Vec::new();
    for segment in manifest_path.split('/') {
        if segment.is_empty() || is_single_dot_path_segment(segment.as_bytes()) {
            continue;
        }
        if is_double_dot_path_segment(segment.as_bytes()) {
            segments.pop()?;
        } else {
            segments.push(segment.replace('#', "%23").replace('?', "%3F"));
        }
    }
    Some(format!("/{}", segments.join("/")))
}

/// The most bytes of the files of its content scripts that the browser keeps for an extension.
pub const MAX_CONTENT_SCRIPT_BYTES: u64 = 256 * 1024 * 1024;

/// How many origins without an extension one start deletes the site data of, so that the start stays short. The rest
/// are found again at the next start.
const MAX_ORPHANED_ORIGINS_PER_START: usize = 256;

fn resolve_file(files: &ExtensionFiles, manifest_path: &str, key: &str) -> Result<ResolvedFile, LoadError> {
    let missing = || LoadError::MissingFile {
        key: key.to_owned(),
        path: manifest_path.to_owned(),
    };
    let url_path = url_path_of(manifest_path).ok_or_else(missing)?;
    files.resolve(&url_path).map_err(|_| missing())
}

fn read_text(resource: &ResolvedFile, manifest_path: &str, key: &str) -> Result<String, LoadError> {
    let contents = resource
        .reader
        .read_at_most(resource_path::MAX_RESOURCE_LENGTH)
        .map_err(|error| match error {
            resource_path::ResourcePathError::TooLarge => LoadError::FileTooLarge {
                key: key.to_owned(),
                path: manifest_path.to_owned(),
            },
            resource_path::ResourcePathError::Corrupt => LoadError::CorruptFile(manifest_path.to_owned()),
            _ => LoadError::MissingFile {
                key: key.to_owned(),
                path: manifest_path.to_owned(),
            },
        })?;
    Ok(String::from_utf8_lossy(&contents).into_owned())
}

fn load_messages(
    files: &ExtensionFiles,
    default_locale: Option<&str>,
    ui_locale: &str,
    uuid: &str,
) -> Result<LocalizedMessages, LoadError> {
    let has_locales = files.has_directory("_locales");
    let Some(default_locale) = default_locale else {
        if has_locales {
            return Err(LoadError::InvalidManifest(ManifestError::new(
                "default_locale",
                "Required, as the extension has a _locales directory",
            )));
        }
        return Ok(LocalizedMessages::new(Vec::new(), ui_locale, uuid));
    };
    if !has_locales {
        return Err(LoadError::InvalidManifest(ManifestError::new(
            "default_locale",
            "Given, but the extension has no _locales directory",
        )));
    }

    // NB: The names of locales do not tell case apart, so neither do the names of their directories, also on a file
    //     system that does. The default locale's directory is spelled as the manifest spells it.
    let directories = files.directory_entries("_locales");
    let mut catalogs = Vec::new();
    for locale in locale_fallback_chain(ui_locale, default_locale) {
        let is_default_locale = locale.eq_ignore_ascii_case(&default_locale.replace('_', "-"));
        let wanted = if is_default_locale {
            default_locale.to_owned()
        } else {
            locale.replace('-', "_")
        };
        let directory = directories
            .iter()
            .find(|name| **name == wanted)
            .or_else(|| {
                // NB: Nor do they tell "-" and "_" apart, as in a default_locale of "en-US" for _locales/en_US.
                directories
                    .iter()
                    .find(|name| name.replace('-', "_").eq_ignore_ascii_case(&wanted.replace('-', "_")))
            })
            .unwrap_or(&wanted);
        let path = format!("_locales/{directory}/messages.json");
        let text = match files
            .resolve(&format!("/{path}"))
            .and_then(|resource| resource.reader.read_at_most(resource_path::MAX_RESOURCE_LENGTH))
        {
            Ok(contents) => String::from_utf8_lossy(&contents).into_owned(),
            Err(_) if !is_default_locale => continue,
            Err(_) => {
                return Err(LoadError::InvalidLocale {
                    path,
                    message: "The messages of the default locale are missing".to_owned(),
                });
            }
        };
        let catalog = MessageCatalog::parse(text.strip_prefix('\u{feff}').unwrap_or(&text))
            .map_err(|message| LoadError::InvalidLocale { path, message })?;
        catalogs.push((locale, catalog));
    }
    Ok(LocalizedMessages::new(catalogs, ui_locale, uuid))
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LoadAttempt {
    First,
    Last,
}

// Opening a package establishes its identity before choosing a UUID. Keep the same immutable
// archive for the permission prompt so that verification and localization see the same files.
struct ExtensionInput {
    root: PathBuf,
    files: ExtensionFiles,
    object: Map<String, Value>,
    signer: Option<String>,
    id: String,
}

impl ExtensionInput {
    fn open(directory: &Path, undeclared_id: UndeclaredId) -> Result<Self, LoadError> {
        let known_id = match undeclared_id {
            UndeclaredId::Installed { id, verified_id, .. } => Some(verified_id.unwrap_or(id)),
            _ => None,
        };
        Self::open_matching(directory, undeclared_id, known_id.into_iter())
    }

    fn open_matching<'a>(
        directory: &Path,
        undeclared_id: UndeclaredId,
        known_ids: impl Iterator<Item = &'a str>,
    ) -> Result<Self, LoadError> {
        let not_found = || LoadError::NotFound(directory.display().to_string());
        let root = std::fs::canonicalize(directory).map_err(|_| not_found())?;
        let files = ExtensionFiles::open(&root).map_err(|error| match error {
            OpenError::NotFound => not_found(),
            OpenError::InvalidArchive(error) => LoadError::InvalidArchive(error),
        })?;

        let manifest_text = files
            .resolve("/manifest.json")
            .and_then(|resource| resource.reader.read_at_most(resource_path::MAX_RESOURCE_LENGTH))
            .map_err(|error| match error {
                ResourcePathError::Corrupt => LoadError::CorruptFile("manifest.json".to_owned()),
                _ => LoadError::NoManifest,
            })?;
        let manifest_text = String::from_utf8(manifest_text)
            .map_err(|_| LoadError::InvalidManifest(ManifestError::new("", "The manifest is not UTF-8")))?;
        let object = manifest::parse_json(&manifest_text).map_err(LoadError::InvalidManifest)?;

        // The ID is needed before the messages are, as @@extension_id names the UUID that the ID has.
        // NB: This is the ID that the UUID is stored under, so it is checked here, before anything is stored for it.
        let declared_id = manifest::declared_id(&object).map_err(LoadError::InvalidManifest)?;
        let signer = match &files {
            ExtensionFiles::Archive(archive) => signature::verify(archive, declared_id.as_deref(), known_ids)?,
            ExtensionFiles::Directory(_) => None,
        };
        let signed = signer.is_some();
        let id = match undeclared_id {
            // An unsigned archive needs an install prompt, even when the user has opted in.
            UndeclaredId::FromPath if !signed && matches!(files, ExtensionFiles::Archive(_)) => {
                return Err(LoadError::Unsigned);
            }
            UndeclaredId::FromPath => declared_id
                .or_else(|| signer.clone())
                .unwrap_or_else(|| id_for_directory(&root)),
            UndeclaredId::Given(id) => declared_id.unwrap_or_else(|| id.to_owned()),
            UndeclaredId::Staged(id) => declared_id.or_else(|| signer.clone()).unwrap_or_else(|| id.to_owned()),
            UndeclaredId::Installed {
                id,
                verified_id,
                digest,
                allow_unsigned,
            } => {
                let ExtensionFiles::Archive(archive) = &files else {
                    return Err(LoadError::InvalidSignature);
                };
                let unsigned_blocked = !signed && !allow_unsigned;
                // A legacy ID generated before verification has no manifest ID to compare.
                // Its first approval will bind the signer while preserving its storage ID.
                if declared_id.is_none() && !signed && !id.ends_with(manifest::UNDECLARED_ID_SUFFIX) {
                    return Err(LoadError::InvalidSignature);
                }
                let legacy_generated =
                    digest.is_none() && declared_id.is_none() && id.ends_with(manifest::UNDECLARED_ID_SUFFIX);
                if let Some(expected) = verified_id {
                    if (expected != id && !id.ends_with(manifest::UNDECLARED_ID_SUFFIX))
                        || signer.as_deref() != Some(expected)
                    {
                        return Err(LoadError::InvalidSignature);
                    }
                } else if !legacy_generated
                    && let Some(actual) = declared_id.or_else(|| signer.clone())
                    && actual != id
                {
                    return Err(LoadError::IdNotInstalled {
                        installed_id: id.to_owned(),
                        id: actual,
                    });
                }
                // A signature identifies the extension, but only an install prompt approves the
                // permissions of this particular release. Older profiles have no such digest.
                if let Some(digest) = digest {
                    if signature::digest(archive.bytes())? != digest {
                        return Err(LoadError::InvalidSignature);
                    }
                    if unsigned_blocked {
                        return Err(LoadError::Unsigned);
                    }
                }
                id.to_owned()
            }
        };
        Ok(Self {
            root,
            files,
            object,
            signer,
            id,
        })
    }
}

impl Extension {
    /// Loads the extension in the directory or in the packed file, which gets its UUID from the UUIDs given. The
    /// messages of the extension are those of the user's locale, such as "en-US", as far as the extension has them. With
    /// an expected ID, as for an extension that loads again, an extension with another ID is refused.
    pub fn load(
        directory: &Path,
        uuids: &mut ExtensionUuids,
        ui_locale: &str,
        undeclared_id: UndeclaredId,
        expected_id: Option<&str>,
    ) -> Result<Self, LoadError> {
        Self::load_attempt(
            ExtensionInput::open(directory, undeclared_id)?,
            uuids,
            ui_locale,
            undeclared_id,
            expected_id,
            LoadAttempt::First,
        )
    }

    fn load_attempt(
        input: ExtensionInput,
        uuids: &mut ExtensionUuids,
        ui_locale: &str,
        undeclared_id: UndeclaredId,
        expected_id: Option<&str>,
        attempt: LoadAttempt,
    ) -> Result<Self, LoadError> {
        let ExtensionInput {
            root,
            files,
            object,
            signer,
            id,
        } = input;
        let signed = signer.is_some();
        let default_locale = manifest::default_locale(&object).map_err(LoadError::InvalidManifest)?;
        if let Some(expected_id) = expected_id
            && id != expected_id
        {
            return Err(LoadError::IdChanged {
                previous_id: expected_id.to_owned(),
                id,
            });
        }
        // NB: The UUID is only kept once the extension has loaded, so that one that fails to load binds nothing.
        let uuid_error = |error| match error {
            UuidError::BoundToAnotherDirectory(bound_directory) => LoadError::IdOfAnotherDirectory {
                id: id.clone(),
                bound_directory,
                directory: root.display().to_string(),
            },
            UuidError::BoundMeanwhile(message) | UuidError::Write(message) => LoadError::Uuid(message),
        };
        let uuid = match uuids.lookup(&id, &root) {
            // Validate legacy packages with a temporary UUID if another copy owns the ID.
            // Review checks the binding again and asks before replacing that copy.
            Err(UuidError::BoundToAnotherDirectory(_))
                if matches!(undeclared_id, UndeclaredId::Installed { digest: None, .. }) =>
            {
                generate_uuid()
            }
            result => result.map_err(uuid_error)?,
        };

        let messages = Arc::new(load_messages(&files, default_locale.as_deref(), ui_locale, &uuid)?);
        let mut value = Value::Object(object);
        manifest::localize(&mut value, &|text| messages.localize(text)).map_err(LoadError::InvalidManifest)?;
        let Value::Object(object) = value else {
            unreachable!("localizing keeps the object");
        };
        let manifest = Manifest::from_json(&object).map_err(LoadError::InvalidManifest)?;
        let manifest_json = object;

        // NB: The files of the content scripts are kept for as long as the extension is loaded, so their total length
        //     is checked before any of them is read, and again as they are read, since a file can grow.
        let mut content_script_files = Vec::new();
        let mut total_length = 0u64;
        for (index, entry) in manifest.content_scripts.iter().enumerate() {
            for (kind, paths) in [("js", &entry.js), ("css", &entry.css)] {
                for (file_index, path) in paths.iter().enumerate() {
                    let key = format!("content_scripts[{index}].{kind}[{file_index}]");
                    let resource = resolve_file(&files, path, &key)?.localized(&messages);
                    let length = resource.reader.length();
                    total_length = total_length.saturating_add(length);
                    if total_length > MAX_CONTENT_SCRIPT_BYTES {
                        return Err(LoadError::ContentScriptsTooLarge {
                            key,
                            path: path.clone(),
                        });
                    }
                    content_script_files.push((Some(index), kind, key, path, resource));
                }
            }
        }
        // NB: The API script of the user scripts goes into documents as content scripts do, so it counts with them.
        let api_script_key = "user_scripts.api_script";
        if let Some(path) = manifest
            .user_scripts
            .as_ref()
            .and_then(|user_scripts| user_scripts.api_script.as_ref())
        {
            let resource = resolve_file(&files, path, api_script_key)?;
            total_length = total_length.saturating_add(resource.reader.length());
            if total_length > MAX_CONTENT_SCRIPT_BYTES {
                return Err(LoadError::ContentScriptsTooLarge {
                    key: api_script_key.to_owned(),
                    path: path.clone(),
                });
            }
            content_script_files.push((None, "js", api_script_key.to_owned(), path, resource));
        }
        let mut content_scripts: Vec<ContentScript> = manifest
            .content_scripts
            .iter()
            .map(|entry| ContentScript {
                entry: entry.clone(),
                js: Vec::new(),
                css: Vec::new(),
            })
            .collect();
        let mut user_script_api_script = None;
        let mut total_length = 0u64;
        for (index, kind, key, path, resource) in content_script_files {
            let contents = read_text(&resource, path, &key)?;
            total_length = total_length.saturating_add(contents.len() as u64);
            if total_length > MAX_CONTENT_SCRIPT_BYTES {
                return Err(LoadError::ContentScriptsTooLarge {
                    key,
                    path: path.clone(),
                });
            }
            // NB: The file was found, so its path does not leave the extension's directory.
            let file = ContentScriptFile {
                path: url_path_of(path).unwrap_or_default().trim_start_matches('/').to_owned(),
                contents,
            };
            let Some(index) = index else {
                user_script_api_script = Some(file);
                continue;
            };
            let script = &mut content_scripts[index];
            if kind == "js" {
                script.js.push(file);
            } else {
                script.css.push(file);
            }
        }

        // The files of the background are loaded when the background page is, but a missing one is reported now.
        match &manifest.background {
            Some(Background::Page { page, .. }) => {
                let (path, _) = resource_path::split_page_path(page);
                read_text(&resolve_file(&files, path, "background.page")?, path, "background.page")?;
            }
            Some(Background::Scripts { scripts, .. }) => {
                for (index, script) in scripts.iter().enumerate() {
                    let key = format!("background.scripts[{index}]");
                    read_text(&resolve_file(&files, script, &key)?, script, &key)?;
                }
            }
            None => {}
        }

        // A legacy package must pass the same file checks as a new install before
        // offering Review. Never bind its UUID or start it without approval.
        if let UndeclaredId::Installed {
            digest: None,
            allow_unsigned,
            ..
        } = undeclared_id
        {
            return Err(if !signed && !allow_unsigned {
                LoadError::Unsigned
            } else {
                LoadError::NeedsApproval { signer }
            });
        }

        let web_accessible_resources = WebAccessibleResources::new(&manifest.web_accessible_resources);
        match uuids.bind(&id, &root, &uuid) {
            Ok(()) => {}
            // NB: Another process of the profile loaded the extension from this directory meanwhile, and the UUID it
            //     bound is the one the messages have to name, so the extension loads once more with that one.
            Err(UuidError::BoundMeanwhile(_)) if attempt == LoadAttempt::First => {
                return Self::load_attempt(
                    ExtensionInput::open(&root, undeclared_id)?,
                    uuids,
                    ui_locale,
                    undeclared_id,
                    expected_id,
                    LoadAttempt::Last,
                );
            }
            Err(error) => return Err(uuid_error(error)),
        }
        let is_new_to_profile = uuids.is_install_event_pending(&id);
        // NB: An extension that is yet to be told of its install is not told of an update.
        let previous_version = uuids
            .version_before(&id, &manifest.version)
            .filter(|_| !is_new_to_profile);
        let mut display_name = ui_text::sanitize_ui_text(&manifest.name, ui_text::MAX_NAME_LENGTH);
        // NB: A name that shows nothing would leave the user nothing to tell the extension by.
        if display_name.is_empty() {
            display_name = id.clone();
        }
        let mut extension = Self {
            id,
            uuid,
            // NB: The browser loads only extensions in the format of Firefox.
            flavor: ExtensionFlavor::Firefox,
            root,
            signed,
            files,
            manifest,
            manifest_json,
            messages,
            content_scripts,
            user_script_api_script,
            web_accessible_resources,
            display_name,
            is_new_to_profile,
            previous_version,
            granted_optional_permissions: Permissions::default(),
            private_browsing_allowed: false,
        };
        extension.resolve_manifest_urls();
        Ok(extension)
    }

    // Firefox gives runtime.getManifest() the URLs of the files the browser loads. Keep the original paths in
    // the parsed Manifest, which the browser uses to find those files in the package.
    fn resolve_manifest_urls(&mut self) {
        let Some(base) = super::parse_url(&self.base_url()) else {
            return;
        };
        let resolve = |path: &str| {
            basic_parse(path, BasicParseOptions::new().base_url(base.as_url_ref()))
                .filter(|url| url.as_str().starts_with(base.as_str()))
                .map(|url| Value::String(url.as_str().to_owned()))
        };
        // The script loader treats a question mark or hash as part of the filename. Pages opened by the
        // browser, such as popups, can instead have a query and a fragment.
        let resolve_file = |file: &mut Value| {
            if let Some(url) = file.as_str().and_then(url_path_of).and_then(|path| resolve(&path)) {
                *file = url;
            }
        };
        let resolve_files = |entry: &mut Value, key: &str| {
            if let Some(files) = entry.get_mut(key).and_then(Value::as_array_mut) {
                files.iter_mut().for_each(resolve_file);
            }
        };
        let background_path = self.background_page_url_path();
        if let Some(background) = self.manifest_json.get_mut("background") {
            if let Some(page) = background.get_mut("page")
                && let Some(url) = background_path.as_deref().and_then(resolve)
            {
                *page = url;
            }
            resolve_files(background, "scripts");
        }
        if let Some(entries) = self
            .manifest_json
            .get_mut("content_scripts")
            .and_then(Value::as_array_mut)
        {
            for entry in entries {
                resolve_files(entry, "js");
                resolve_files(entry, "css");
            }
        }
        if let Some(script) = self
            .manifest_json
            .get_mut("user_scripts")
            .and_then(|entry| entry.get_mut("api_script"))
        {
            resolve_file(script);
        }
        let resolve_url = |value: &mut Value| {
            if let Some(url) = value.as_str().and_then(resolve) {
                *value = url;
            }
        };
        let resolve_icon = |icon: &mut Value| {
            if let Some(sizes) = icon.as_object_mut() {
                sizes.values_mut().for_each(resolve_url);
            } else {
                resolve_url(icon);
            }
        };
        if let Some(icons) = self.manifest_json.get_mut("icons") {
            resolve_icon(icons);
        }
        for key in ["action", "browser_action", "page_action", "sidebar_action"] {
            if let Some(icon) = self
                .manifest_json
                .get_mut(key)
                .and_then(|action| action.get_mut("default_icon"))
            {
                resolve_icon(icon);
            }
        }
        if let Some(page) = self.manifest_json.get_mut("options_page") {
            resolve_url(page);
        }
        for (key, member) in [
            ("action", "default_popup"),
            ("browser_action", "default_popup"),
            ("page_action", "default_popup"),
            ("sidebar_action", "default_panel"),
            ("options_ui", "page"),
            ("chrome_url_overrides", "newtab"),
        ] {
            if let Some(page) = self.manifest_json.get_mut(key).and_then(|entry| entry.get_mut(member)) {
                resolve_url(page);
            }
        }
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// The URL that the URLs of the extension's files are relative to, as <scheme>://<UUID>/, with the scheme of the
    /// extension's flavor.
    pub fn base_url(&self) -> String {
        format!("{}://{}/", self.flavor.scheme(), self.uuid)
    }

    /// The name as the browser shows it in its own UI. See ui_text.rs.
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// The path of the extension URL that the background page has, if the extension has one.
    pub fn background_page_url_path(&self) -> Option<String> {
        match self.manifest.background.as_ref()? {
            Background::Page { page, .. } => {
                let (path, suffix) = resource_path::split_page_path(page);
                let mut url = url_path_of(path)?;
                url.push_str(suffix);
                Some(url)
            }
            Background::Scripts { .. } => Some(GENERATED_BACKGROUND_PAGE_PATH.to_owned()),
        }
    }

    /// The page that loads the background scripts in order, for an extension whose background is a list of them.
    pub fn generated_background_page(&self) -> Option<String> {
        let Some(Background::Scripts { scripts, is_module, .. }) = &self.manifest.background else {
            return None;
        };
        let mut page = String::from("<!DOCTYPE html>\n<html>\n<head><meta charset=\"utf-8\"></head>\n<body>\n");
        // NB: Each script was read when the extension loaded, so each has a path.
        for path in scripts.iter().filter_map(|script| url_path_of(script)) {
            let source = html_escape_attribute(&path);
            if *is_module {
                page.push_str(&format!("<script type=\"module\" src=\"{source}\"></script>\n"));
            } else {
                page.push_str(&format!("<script src=\"{source}\"></script>\n"));
            }
        }
        page.push_str("</body>\n</html>\n");
        Some(page)
    }

    /// Whether the requester may load the file with the path, relative to the extension's directory, as one that is
    /// web-accessible.
    pub fn is_web_accessible(&self, relative_path: &str, requester: &Requester) -> bool {
        self.web_accessible_resources.allows(relative_path, requester)
    }

    /// Reads the file that the path of an extension URL names, if the access allows it. A file that the access does
    /// not allow is not found, just as a missing one is, so that a page cannot tell one from the other.
    pub fn read_resource(&self, url_path: &str, access: ResourceAccess) -> Result<Resource, ResourcePathError> {
        let located = self.locate_resource(url_path, access)?;
        let contents = match located.source {
            ResourceSource::File(reader) => reader.read_at_most(resource_path::MAX_RESOURCE_LENGTH)?,
            ResourceSource::Contents(contents) => contents,
        };
        Ok(Resource {
            contents,
            relative_path: located.relative_path,
        })
    }

    /// Finds what read_resource() reads, without reading a file, for a requester that the browser does not know.
    pub fn locate_resource(
        &self,
        url_path: &str,
        access: ResourceAccess,
    ) -> Result<LocatedResource, ResourcePathError> {
        self.locate_resource_for(url_path, access, &Requester::default())
    }

    /// Finds the file that the path of an extension URL names, if the access allows it for the requester.
    pub fn locate_resource_for(
        &self,
        mut url_path: &str,
        access: ResourceAccess,
        requester: &Requester,
    ) -> Result<LocatedResource, ResourcePathError> {
        // Some extensions append "/file" to runtime.getURL(""), which already ends in "/".
        // For the extension's own requests, Firefox looks up the file from the package root
        // regardless of the number of leading slashes. Keep the rest of the path as given.
        if access == ResourceAccess::All && url_path.starts_with("//") {
            while url_path.starts_with("//") {
                url_path = &url_path[1..];
            }
            // Only the canonical URL of the generated page holds back inserted scripts and
            // extension events until parsing finishes. It isn't a file in the package.
            if url_path == GENERATED_BACKGROUND_PAGE_PATH {
                return Err(ResourcePathError::NotFound);
            }
        }

        // NB: The path is reserved for the generated page, which renderers treat in a way of its own, so a file of the
        //     package never takes its place.
        if url_path == GENERATED_BACKGROUND_PAGE_PATH {
            let Some(page) = self
                .generated_background_page()
                .filter(|_| access == ResourceAccess::All)
            else {
                return Err(ResourcePathError::NotFound);
            };
            return Ok(LocatedResource {
                source: ResourceSource::Contents(page.into_bytes()),
                relative_path: GENERATED_BACKGROUND_PAGE_PATH[1..].to_owned(),
            });
        }

        if access == ResourceAccess::WebAccessibleOnly {
            // The path that was asked for must be web-accessible, and so must the file on disk. On a file system that
            // ignores case, they can differ in case.
            let segments = resource_path::decode_url_path(url_path)?;
            if !self.is_web_accessible(&segments.join("/"), requester) {
                return Err(ResourcePathError::NotFound);
            }
        }
        let resource = self.files.resolve(url_path)?.localized(&self.messages);
        if access == ResourceAccess::WebAccessibleOnly && !self.is_web_accessible(&resource.relative_path, requester) {
            return Err(ResourcePathError::NotFound);
        }
        Ok(LocatedResource {
            source: ResourceSource::File(resource.reader),
            relative_path: resource.relative_path,
        })
    }
}

fn html_escape_attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

/// What the registry keeps of an extension that runs from its installed package.
#[derive(Clone, Copy, Debug)]
struct LoadedInstalled {
    /// The update time of the package that runs.
    update_time: u64,
    signed: bool,
}

/// The extensions that are loaded, the UUIDs of the profile's extensions, and those that the user installed.
#[derive(Debug)]
pub struct ExtensionRegistry {
    pub commands: super::commands::Commands,
    allow_unsigned: bool,
    // NB: If the file of UUIDs cannot be read, no extension loads, so that nothing is written over what it holds.
    uuids: Result<ExtensionUuids, String>,
    loaded_versions: HashMap<String, String>,
    /// The UUIDs that the extensions loaded with, by ID, which keep_browser_settings() keeps their values under.
    loaded_uuids: HashMap<String, String>,
    /// The installed extensions that are loaded from their package in the profile, as opposed to an extension that is
    /// developed with the same ID, by ID.
    loaded_installed: HashMap<String, LoadedInstalled>,
    installed_load_errors: HashMap<String, LoadError>,
    /// Where each extension that loaded was loaded from, by ID, so that it can load again from there.
    load_sources: HashMap<String, LoadSource>,
    new_tab_pages: Vec<(String, Option<String>)>,
    ui_locale: String,
    /// The directory with the storage of each extension, by UUID, next to the file of UUIDs.
    storage_root: Option<PathBuf>,
    /// The extensions that the user installed, which are listed next to the file of UUIDs.
    installed: InstalledExtensions,
    installed_warnings: Vec<String>,
    /// The installs that wait for the user's answer, by request ID.
    pending_installs: HashMap<u64, PendingInstall>,
    next_install_request: u64,
    /// Whether this browser owns the profile, which prepare_installed_for_start() is told. Until then, it does not.
    ownership: ProfileOwnership,
    /// Which extensions the user took off the toolbar, which are listed next to the file of UUIDs.
    toolbar_pins: ToolbarPins,
    /// What each installed extension was granted, by ID, with the package that it was read from, so that its package
    /// is not read again each time that it is shown. An entry goes as this registry installs or removes its ID.
    installed_grants: RefCell<HashMap<String, InstalledGrants>>,
    /// How many times this registry installed or removed each ID, so that a prompt made before goes stale.
    install_generations: HashMap<String, u64>,
    /// The origins of the UUIDs that were forgotten, whose site data the browser is still to delete.
    forgotten_origins: Vec<String>,
    /// The optional permissions that the user granted extensions that are not installed, by ID, which are kept for as
    /// long as the browser runs.
    session_grants: HashMap<String, (Permissions, u64)>,
    /// The extensions that are not installed that may run in private windows, by ID, for as long as the browser runs.
    session_private_browsing: HashSet<String>,
    /// The loaded extensions whose manifest keeps them out of private windows, by ID.
    private_browsing_refused: HashSet<String>,
}

#[derive(Clone, Debug)]
struct InstalledGrants {
    uuid: String,
    version: String,
    update_time: u64,
    grants: Grants,
    incognito_not_allowed: bool,
    optional_user_scripts: bool,
}

#[derive(Debug)]
struct PendingInstall {
    staged_package: PathBuf,
    prompt: InstallPrompt,
    /// The UUID that the extension has once installed, which is bound only once the user accepts.
    uuid: String,
    /// What the prompt was made for, which must still hold when the user accepts.
    state: InstallState,
    /// Whether the copy loaded from a folder that the install replaces was unloaded for it already.
    unloaded_folder_copy: bool,
}

/// What an install changes: the installed version of the extension, the binding of its ID, and whether a copy of it
/// loaded from a folder runs.
#[derive(Clone, Debug, Eq, PartialEq)]
struct InstallState {
    installed_version: Option<String>,
    /// When the installed package was installed, as another package of the same version can replace it.
    installed_update_time: Option<u64>,
    /// How many times this registry installed or removed the ID, as the update time of a package that another one
    /// replaces can repeat.
    install_generation: u64,
    binding: Option<(String, Option<Vec<u8>>)>,
    runs_folder_copy: bool,
}

/// Whether a browser owns its profile, as the one browser of the profile that runs with a UI does, rather than running
/// next to that one, as a headless browser may.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileOwnership {
    Owner,
    NotOwner,
}

/// What happened to an extension that the user installed, enabled or removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstalledChange {
    /// The change is done, but takes effect once the browser starts again, as the extension is loaded.
    AtNextStart,
    /// The extension may load now, which load_installed() does.
    LoadNow,
    /// The extension is loaded, and stops now, which the browser does by unloading it.
    UnloadNow,
    /// The extension is loaded, and a new version of it runs now, which the browser does by unloading it and then
    /// loading it with load_installed().
    ReloadNow,
    /// The package is installed, but the folder binding could not be transferred.
    ReplacementBlocked,
    /// The change is done.
    Done,
}

/// An installed extension, and whether it is loaded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledExtensionState {
    pub extension: InstalledExtension,
    /// Whether the extension is loaded from its package, rather than not at all, or only as an extension that is
    /// developed with the same ID.
    pub is_loaded: bool,
    /// Whether the package that is loaded is older than the one that is installed, which loads at the next start.
    pub is_update_pending: bool,
    /// Whether the extension is marked removed and waits for the browser that owns the profile to remove it at its next
    /// start, as opposed to a removal that failed, which the user may try again.
    pub is_removal_pending: bool,
}

// Whether the installed extension, whose package is at the path, is unsigned.
fn is_package_unsigned(entry: &InstalledExtension, path: &Path) -> bool {
    if entry.package_digest.is_some() {
        return entry.verified_id.is_none();
    }
    // NB: The list does not tell whether a package from before verification is signed, so the package does.
    ExtensionInput::open_matching(
        path,
        UndeclaredId::Staged(&entry.id),
        std::iter::once(entry.id.as_str()),
    )
    .is_ok_and(|input| input.signer.is_none())
}

// The canonical path of a file, which is the path that its UUID is bound to, even if the file itself is missing, or
// the directories it is in, below one that is there.
fn canonical_path_of_file(path: &Path) -> Result<PathBuf, String> {
    let mut missing_names = Vec::new();
    let mut ancestor = path;
    while let (Some(directory), Some(name)) = (ancestor.parent(), ancestor.file_name()) {
        missing_names.push(name);
        if let Ok(canonical_directory) = std::fs::canonicalize(directory) {
            return Ok(missing_names
                .into_iter()
                .rev()
                .fold(canonical_directory, |path, name| path.join(name)));
        }
        ancestor = directory;
    }
    Err(format!("Could not find {}", path.display()))
}

/// Which binding of an ID forget_with() forgets.
enum ForgetBinding<'a> {
    Any,
    BoundTo(&'a Path),
    /// The UUID and the directory that ExtensionUuids::binding() gave.
    Is(&'a str, Option<&'a [u8]>),
}

// Forgets the UUID of the ID and deletes the storage it had, but only if the binding of the ID is the one given.
fn forget_with(
    uuids: &mut Result<ExtensionUuids, String>,
    storage_root: Option<&PathBuf>,
    id: &str,
    binding: ForgetBinding,
    forgotten_origins: &mut Vec<String>,
) -> Result<bool, String> {
    let uuids = uuids.as_mut().map_err(|error| error.clone())?;
    let delete_storage = |uuid: &str| match storage_root {
        Some(root) => storage::delete_directory(&root.join(uuid)),
        None => Ok(()),
    };
    let origin_of = |uuid: &str| format!("{}://{uuid}", ExtensionFlavor::Firefox.scheme());
    // NB: An ID with a pinned UUID may be bound in the file too, as before it was pinned, and both are forgotten.
    let unpinned = match binding {
        ForgetBinding::Any => uuids.unpin(id, delete_storage)?,
        _ => None,
    };
    if let Some(uuid) = &unpinned {
        forgotten_origins.push(origin_of(uuid));
    }
    let forgotten = match binding {
        ForgetBinding::Any => uuids.forget(id, delete_storage)?,
        ForgetBinding::BoundTo(directory) => uuids.forget_if_bound_to(id, directory, delete_storage)?,
        ForgetBinding::Is(uuid, directory) => uuids.forget_if_binding_is(id, uuid, directory, delete_storage)?,
    };
    // NB: The site data of a UUID that another entry of the file still holds is that entry's.
    if let Some(forgotten) = &forgotten
        && !forgotten.kept_for_another_entry
    {
        forgotten_origins.push(origin_of(&forgotten.uuid));
    }
    Ok(unpinned.is_some() || forgotten.is_some())
}

/// The permissions of the extension without the optional ones that it was granted.
fn required_permissions(extension: &Extension) -> Permissions {
    let mut required = extension.manifest.permissions.clone();
    permissions::take_away(&mut required, &extension.granted_optional_permissions);
    required
}

/// Grants the extension that just loaded those of the stored optional permissions that it may still have. Returns
/// whether some of them were left out.
fn grant_stored_permissions(extension: &mut Extension, stored: &Permissions, user_scripts_approved: bool) -> bool {
    let mut granted = permissions::grantable(
        stored,
        &extension.manifest.optional_permissions,
        &extension.manifest.permissions,
    );
    // The name alone doesn't tell us if the user saw the warning, and Manifest V2 uses a different API.
    if extension.manifest.manifest_version == 3 && !user_scripts_approved {
        granted.api.retain(|name| name != "userScripts");
    }
    let is_changed = granted != *stored;
    permissions::add(&mut extension.manifest.permissions, &granted);
    extension.granted_optional_permissions = granted;
    is_changed
}

impl ExtensionRegistry {
    pub fn new(uuids_path: Option<&Path>, ui_locale: &str) -> Self {
        let extensions_directory = uuids_path.and_then(Path::parent);
        let (installed, installed_warnings) = InstalledExtensions::open(extensions_directory);
        Self {
            uuids: ExtensionUuids::load(uuids_path),
            commands: super::commands::Commands::default(),
            loaded_versions: HashMap::new(),
            loaded_uuids: HashMap::new(),
            loaded_installed: HashMap::new(),
            installed_load_errors: HashMap::new(),
            load_sources: HashMap::new(),
            new_tab_pages: Vec::new(),
            ui_locale: ui_locale.to_owned(),
            storage_root: extensions_directory.map(|parent| parent.join("Storage")),
            installed,
            installed_warnings,
            pending_installs: HashMap::new(),
            next_install_request: 1,
            allow_unsigned: false,
            ownership: ProfileOwnership::NotOwner,
            toolbar_pins: ToolbarPins::load(
                extensions_directory
                    .map(|parent| parent.join("toolbar.json"))
                    .as_deref(),
            ),
            installed_grants: RefCell::new(HashMap::new()),
            install_generations: HashMap::new(),
            forgotten_origins: Vec::new(),
            session_grants: HashMap::new(),
            session_private_browsing: HashSet::new(),
            private_browsing_refused: HashSet::new(),
        }
    }

    /// Whether the toolbar button of the extension with the ID shows in the toolbar.
    pub fn is_pinned_to_toolbar(&self, id: &str) -> bool {
        self.toolbar_pins.is_pinned(id)
    }

    /// Puts the toolbar button of the extension with the ID in the toolbar, or takes it off, which the user asked for.
    pub fn set_pinned_to_toolbar(&mut self, id: &str, pinned: bool) -> Result<(), String> {
        self.toolbar_pins.set_pinned(id, pinned)
    }

    /// The directory that keeps the storage of the extension with the UUID, if the registry keeps its UUIDs in a file.
    pub fn ownership(&self) -> ProfileOwnership {
        self.ownership
    }

    pub fn storage_directory(&self, uuid: &str) -> Option<PathBuf> {
        self.storage_root.as_ref().map(|root| root.join(uuid))
    }

    pub fn pin_uuid(&mut self, id: &str, uuid: &str) -> Result<(), String> {
        self.uuids.as_mut().map_err(|error| error.clone())?.pin(id, uuid)
    }

    /// Loads the extension in the directory, unless one with the same ID is loaded.
    pub fn load(&mut self, directory: &Path) -> Result<Extension, LoadError> {
        self.load_with(directory, UndeclaredId::FromPath)
    }

    /// Loads the extension in the directory, which gets the ID that undeclared_id says if its manifest declares none,
    /// unless one with the same ID is loaded.
    pub fn load_with(&mut self, directory: &Path, undeclared_id: UndeclaredId) -> Result<Extension, LoadError> {
        self.load_from(directory, undeclared_id, None)
    }

    // Loads the extension as load_with() does, but only if it has the expected ID, if one is given.
    fn load_from(
        &mut self,
        directory: &Path,
        undeclared_id: UndeclaredId,
        expected_id: Option<&str>,
    ) -> Result<Extension, LoadError> {
        let uuids = self.uuids.as_mut().map_err(|error| LoadError::Uuid(error.clone()))?;
        let extension = Extension::load(directory, uuids, &self.ui_locale, undeclared_id, expected_id)?;
        if self.loaded_versions.contains_key(&extension.id) {
            return Err(LoadError::AlreadyLoaded(extension.id));
        }
        self.loaded_versions
            .insert(extension.id.clone(), extension.manifest.version.clone());
        // NB: An extension with nothing to tell it counts as told at this version, so that a later change of its version
        //     is told. The next load notes it if it cannot be kept now.
        if !extension.is_new_to_profile && extension.previous_version.is_none() {
            let _ = uuids.did_deliver_install_event(&extension.id, &extension.manifest.version);
        }
        let source = match undeclared_id {
            UndeclaredId::Installed { .. } => LoadSource::Installed,
            UndeclaredId::FromPath => LoadSource::Directory {
                path: directory.to_path_buf(),
                given_id: None,
            },
            UndeclaredId::Staged(id) | UndeclaredId::Given(id) => LoadSource::Directory {
                path: directory.to_path_buf(),
                given_id: Some(id.to_owned()),
            },
        };
        let is_installed = matches!(source, LoadSource::Installed);
        self.load_sources.insert(extension.id.clone(), source);
        if let Some(path) = &extension.manifest.new_tab_page {
            let page = super::popup::popup_file_url_path(&extension, path)
                .ok()
                .map(|path| format!("{}{path}", extension.base_url().trim_end_matches('/')));
            if let Some((_, url)) = self.new_tab_pages.iter_mut().find(|(id, _)| id == &extension.id) {
                *url = page;
            } else {
                self.new_tab_pages.push((extension.id.clone(), page));
            }
        }
        browser_settings::did_load(&extension.id);
        let path = self
            .storage_directory(&extension.uuid)
            .map(|directory| directory.join("commands.json"));
        self.commands.load(
            &extension.id,
            &extension.manifest.commands,
            path,
            super::commands::PLATFORM,
        );
        let mut extension = extension;
        if extension.manifest.incognito_not_allowed {
            self.private_browsing_refused.insert(extension.id.clone());
            self.session_private_browsing.remove(&extension.id);
        }
        if !is_installed {
            extension.private_browsing_allowed = self.session_private_browsing.contains(&extension.id);
            let (granted, version) = self.session_grants.get(&extension.id).cloned().unwrap_or_default();
            // NB: Grants that this version does not name as optional are forgotten, so that a later one that names
            //     them again does not get them back unasked.
            if grant_stored_permissions(&mut extension, &granted, version == 3)
                || version != extension.manifest.manifest_version && !granted.is_empty()
            {
                self.session_grants.insert(
                    extension.id.clone(),
                    (
                        extension.granted_optional_permissions.clone(),
                        extension.manifest.manifest_version,
                    ),
                );
            }
        }
        Ok(extension)
    }

    /// Loads the extension with the ID, which was unloaded, again from where it last loaded, so that what changed in
    /// its files, such as its manifest, applies.
    pub fn load_again(&mut self, id: &str) -> Result<Extension, String> {
        let source = self
            .load_sources
            .get(id)
            .cloned()
            .ok_or_else(|| format!("The extension with the ID {id} never loaded"))?;
        let (path, given_id) = match source {
            LoadSource::Installed => return self.load_installed(id).map_err(|error| error.to_string()),
            LoadSource::Directory { path, given_id } => (path, given_id),
        };
        let undeclared_id = match &given_id {
            Some(given_id) => UndeclaredId::Given(given_id),
            None => UndeclaredId::FromPath,
        };
        // NB: A manifest that declares another ID now is another extension, which is not loaded in place of this one, and
        //     nothing is kept for it, so that it is new once it loads by itself.
        let mut extension = self
            .load_from(&path, undeclared_id, Some(id))
            .map_err(|error| error.to_string())?;
        // NB: The extension was loaded before, so it is not new to the profile, even if its UUID could not be kept or was
        //     pinned. It is updated if its version changed since.
        extension.is_new_to_profile = false;
        Ok(extension)
    }

    /// Grants the loaded extension the optional permissions that the user accepted, or takes away those that it gave
    /// up, and keeps that for the extension: in the list of installed extensions if it was loaded from there, else for
    /// as long as the browser runs. Returns what changed. Nothing changes if the list cannot be written, or if a grant
    /// does not fit in what is kept.
    pub fn change_granted_permissions(
        &mut self,
        extension: &mut Extension,
        change: &Permissions,
        is_grant: bool,
    ) -> Result<Permissions, String> {
        let previous = &extension.granted_optional_permissions;
        let mut granted = previous.clone();
        if is_grant {
            permissions::add(&mut granted, change);
        } else {
            permissions::take_away(&mut granted, change);
        }
        let required = required_permissions(extension);
        let granted = permissions::grantable(&granted, &extension.manifest.optional_permissions, &required);
        let (from, to) = if is_grant {
            (previous, &granted)
        } else {
            (&granted, previous)
        };
        let mut delta = to.clone();
        permissions::take_away(&mut delta, from);
        // NB: A grant that the limit cuts is refused as a whole, so that what the extension is told it has, it has.
        if is_grant
            && (change.api.iter().any(|name| !granted.has(name) && !required.has(name))
                || change
                    .hosts
                    .iter()
                    .any(|host| !granted.hosts.contains(host) && !required.hosts.contains(host))
                || change
                    .data_collection
                    .iter()
                    .any(|kind| !granted.has_data_collection(kind) && !required.has_data_collection(kind)))
        {
            return Err("The extension has too many permissions".to_owned());
        }
        if self.loaded_installed.contains_key(&extension.id) {
            self.installed.set_granted_permissions(
                &extension.id,
                &granted,
                extension.manifest.manifest_version,
                change.has("userScripts").then_some(is_grant),
            )?;
        } else {
            self.session_grants.insert(
                extension.id.clone(),
                (granted.clone(), extension.manifest.manifest_version),
            );
        }
        extension.manifest.permissions = required;
        permissions::add(&mut extension.manifest.permissions, &granted);
        extension.granted_optional_permissions = granted;
        Ok(delta)
    }

    /// Lets the extension with the ID run in private windows, or stops it, which the browser does by loading it again if
    /// it is loaded. The installed extension keeps that in the list of installed extensions, and another one for as long
    /// as the browser runs. Nothing changes for an extension whose manifest keeps it out of private windows.
    pub fn set_private_browsing_allowed(&mut self, id: &str, allowed: bool) -> Result<InstalledChange, String> {
        if !self.is_folder_copy_loaded(id) {
            return self.set_installed_private_browsing_allowed(id, allowed);
        }
        if allowed && self.is_private_browsing_refused(id) {
            return Err(format!(
                "The extension with the ID {id} does not run in private windows"
            ));
        }
        if allowed {
            self.session_private_browsing.insert(id.to_owned());
        } else {
            self.session_private_browsing.remove(id);
        }
        Ok(InstalledChange::ReloadNow)
    }

    /// As set_private_browsing_allowed(), but always for the installed extension, even while an extension that is loaded
    /// from a folder runs with its ID, which stays as it is.
    pub fn set_installed_private_browsing_allowed(
        &mut self,
        id: &str,
        allowed: bool,
    ) -> Result<InstalledChange, String> {
        if allowed && self.is_installed_private_browsing_refused(id) {
            return Err(format!(
                "The extension with the ID {id} does not run in private windows"
            ));
        }
        self.installed.set_private_browsing_allowed(id, allowed)?;
        Ok(if self.loaded_installed.contains_key(id) {
            InstalledChange::ReloadNow
        } else {
            InstalledChange::Done
        })
    }

    /// Whether an extension that is loaded from a folder runs with the ID.
    pub fn is_folder_copy_loaded(&self, id: &str) -> bool {
        self.loaded_versions.contains_key(id) && !self.loaded_installed.contains_key(id)
    }

    /// Whether the manifest of the extension with the ID keeps it out of private windows: that of the loaded version, or
    /// else that of the installed package. A package that cannot be read keeps it out too.
    pub fn is_private_browsing_refused(&self, id: &str) -> bool {
        if self.is_folder_copy_loaded(id) {
            return self.private_browsing_refused.contains(id);
        }
        self.is_installed_private_browsing_refused(id)
    }

    /// As is_private_browsing_refused(), but always for the installed extension.
    pub fn is_installed_private_browsing_refused(&self, id: &str) -> bool {
        if self.loaded_installed.contains_key(id) {
            return self.private_browsing_refused.contains(id);
        }
        self.installed_entry(id).is_some_and(|installed| {
            self.read_installed_manifest(installed)
                .ok()
                .is_none_or(|manifest| manifest.incognito_not_allowed)
        })
    }

    pub fn new_tab_page(&self) -> Option<&str> {
        self.new_tab_pages
            .iter()
            .filter_map(|(id, url)| Some((id, url.as_deref()?)))
            .max_by_key(|(id, _)| {
                if self.is_loaded_from_installed_package(id) {
                    self.installed_entry(id).map_or(0, |entry| entry.install_time)
                } else {
                    u64::MAX
                }
            })
            .map(|(_, url)| url)
    }

    pub fn did_unload(&mut self, id: &str) {
        if let Some((_, url)) = self.new_tab_pages.iter_mut().find(|(key, _)| key == id) {
            *url = None;
        }
        browser_settings::did_unload(id);
        self.commands.unload(id);
        self.private_browsing_refused.remove(id);
        self.loaded_versions.remove(id);
        self.loaded_installed.remove(id);
    }

    /// Forgets the UUID of the extension with the ID and the directory it is bound to, which the user asked for. The
    /// browser deletes the rest of what it kept for the ID, so that nothing passes to the extension that loads with
    /// the ID next. Returns whether there was anything to forget.
    pub fn forget(&mut self, id: &str) -> Result<bool, String> {
        if self.loaded_versions.contains_key(id) {
            return Err(format!("The extension with the ID {id} is loaded"));
        }
        // NB: The extension that loads with the ID next starts in the toolbar, as any new one does. That is changed first,
        //     so that a failure leaves the ID to be forgotten again.
        self.toolbar_pins.set_pinned(id, true)?;
        self.session_grants.remove(id);
        self.session_private_browsing.remove(id);
        self.new_tab_pages.retain(|(key, _)| key != id);
        self.commands.forget(id);
        forget_with(
            &mut self.uuids,
            self.storage_root.as_ref(),
            id,
            ForgetBinding::Any,
            &mut self.forgotten_origins,
        )
    }

    /// A dormant site cache can belong to a disabled extension or to one loaded by another browser.
    pub fn origins_for_cache_clear(&self) -> Result<Vec<String>, String> {
        let mut uuids = self.uuids.as_ref().map_err(Clone::clone)?.uuids_for_cache_clear()?;
        uuids.extend(self.installed.uuids_of_all_entries()?);
        uuids.sort_unstable();
        uuids.dedup();
        let scheme = ExtensionFlavor::Firefox.scheme();
        Ok(uuids.into_iter().map(|uuid| format!("{scheme}://{uuid}")).collect())
    }

    /// The origins of the UUIDs that were forgotten since the last call, so that the browser deletes what pages of
    /// those origins kept, as nothing can reach it any more and an extension that gets the UUID again starts empty.
    pub fn take_forgotten_origins(&mut self) -> Vec<String> {
        std::mem::take(&mut self.forgotten_origins)
    }

    /// Lists the origins among the storage keys of the profile's stores whose UUID no extension has, so that the next
    /// take_forgotten_origins() gives them too. That deletes what is left when a browser stopped before it deleted the
    /// site data of a UUID it forgot, or a store failed to: as a forgotten UUID is never bound again, such data has no
    /// owner, and finding it again at each start is what makes a failed deletion be tried again. Only the browser that
    /// owns the profile does it, with the file of UUIDs as it is now, as another browser of the profile binds new ones.
    ///
    /// NB: Data whose UUID is not known for sure to be unused is never deleted: a missing UUID file, one that cannot be
    ///     read, or one with an entry that is not understood, finds nothing, and so does a list of installed extensions
    ///     that cannot be read or has an entry that is skipped. That error is returned.
    /// The installed extension with the ID, as the list of installed extensions has it.
    pub fn installed_entry(&self, id: &str) -> Option<&InstalledExtension> {
        self.installed.find(id)
    }

    pub fn find_orphaned_origins(&mut self, storage_keys: &[String]) -> Result<(), String> {
        // NB: A profile without site data of extensions, as one that never had any, has nothing to look up.
        if self.ownership != ProfileOwnership::Owner || storage_keys.is_empty() {
            return Ok(());
        }
        let uuids = self.uuids.as_mut().map_err(|error| error.clone())?;
        uuids.reread()?;
        if !uuids.knows_every_uuid() {
            return Err("The file of extension UUIDs is missing or holds entries that are not understood".to_owned());
        }
        let installed_uuids = self.installed.uuids_of_all_entries()?;
        let prefix = format!("{}://", ExtensionFlavor::Firefox.scheme());
        for storage_key in storage_keys {
            if self.forgotten_origins.len() >= MAX_ORPHANED_ORIGINS_PER_START {
                break;
            }
            let Some(uuid) = storage_key.strip_prefix(&prefix) else {
                continue;
            };
            if !is_valid_uuid(uuid)
                || uuids.is_in_use(uuid)
                || installed_uuids.iter().any(|installed| installed == uuid)
                || self.forgotten_origins.contains(storage_key)
            {
                continue;
            }
            self.forgotten_origins.push(storage_key.clone());
        }
        Ok(())
    }

    /// The warnings about the list of installed extensions, which are given once.
    pub fn take_installed_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.installed_warnings)
    }

    /// Whether the extension with the ID runs from its installed package, rather than from a folder.
    pub fn is_loaded_from_installed_package(&self, id: &str) -> bool {
        self.loaded_installed.contains_key(id)
    }

    /// The installed extensions, and whether each is loaded.
    pub fn installed(&self) -> Vec<InstalledExtensionState> {
        self.installed
            .entries()
            .iter()
            .map(|extension| {
                let loaded_update_time = self
                    .loaded_installed
                    .get(&extension.id)
                    .map(|loaded| loaded.update_time);
                InstalledExtensionState {
                    extension: extension.clone(),
                    is_loaded: loaded_update_time.is_some(),
                    is_update_pending: loaded_update_time.is_some_and(|time| time != extension.update_time),
                    is_removal_pending: extension.removed
                        && (loaded_update_time.is_some() || self.ownership != ProfileOwnership::Owner),
                }
            })
            .collect()
    }

    /// Gives the IDs of the enabled installed extensions, which load_installed() loads, and the warnings about what is
    /// skipped. The browser that owns the profile first finishes what is left of installs and removals from before, as
    /// for the extensions the user removed while they were loaded. Another browser of the profile, which runs next to
    /// it, as a headless one may, leaves that alone, as the browser that owns the profile may still use it. Such a
    /// browser installs nothing, and only marks what the user removes, for the browser that owns the profile to remove
    /// at its next start.
    pub fn prepare_installed_for_start(&mut self, ownership: ProfileOwnership) -> (Vec<String>, Vec<String>) {
        self.ownership = ownership;
        let mut warnings = Vec::new();
        if ownership == ProfileOwnership::Owner {
            self.finish_earlier_changes(&mut warnings);
            // NB: The browser may have closed before it disabled them, or be the first version that does.
            self.disable_blocked_unsigned();
            warnings.append(&mut self.installed_warnings);
        }
        let mut ids = Vec::new();
        for extension in self.installed.entries() {
            if !extension.enabled || extension.removed {
                continue;
            }
            match self.installed.package_path(extension) {
                Some(path) if path.is_file() => ids.push(extension.id.clone()),
                missing => {
                    let path = missing.unwrap_or_default().display().to_string();
                    self.installed_load_errors
                        .insert(extension.id.clone(), LoadError::NotFound(path));
                    warnings.push(format!(
                        "Skipped the installed extension {}, whose package is missing",
                        extension.id
                    ));
                }
            }
        }
        (ids, warnings)
    }

    fn finish_earlier_changes(&mut self, warnings: &mut Vec<String>) {
        self.installed.delete_pending_packages();
        let removed: Vec<(String, String)> = self
            .installed
            .entries()
            .iter()
            .filter(|extension| extension.removed)
            .map(|extension| (extension.id.clone(), extension.uuid.clone()))
            .collect();
        for (id, uuid) in removed {
            if let Err(error) = self.remove_installed_now(&id, Some(&uuid)) {
                warnings.push(format!("Could not remove the extension {id}: {error}"));
            }
        }
    }

    /// Loads the installed extension with the ID from its package in the profile.
    pub fn load_installed(&mut self, id: &str) -> Result<Extension, InstallError> {
        self.installed_load_errors.remove(id);
        let mut result = self.try_load_installed(id);
        // A non-owner can read the old list just before the owner swaps in a
        // new XPI. Retry once with a fresh approval, still checking every byte.
        if self.ownership == ProfileOwnership::NotOwner
            && matches!(
                result,
                Err(InstallError::Load(
                    LoadError::InvalidSignature | LoadError::IdNotInstalled { .. } | LoadError::NeedsApproval { .. }
                ))
            )
        {
            match self.installed.reread_after_update(&mut self.installed_warnings) {
                Ok(()) => result = self.try_load_installed(id),
                Err(error) => self.installed_warnings.push(error),
            }
        }
        if let Err(InstallError::Load(error)) = &result {
            self.installed_load_errors.insert(id.to_owned(), error.clone());
        }
        result
    }

    pub(super) fn set_allow_unsigned(&mut self, allow: bool) {
        self.allow_unsigned = allow;
    }

    /// Disables the unsigned installed extensions if they are blocked now, and gives the IDs of those that run, which the
    /// browser unloads. They stay disabled once unsigned extensions are allowed again, until the user enables them.
    pub(super) fn disable_blocked_unsigned(&mut self) -> Vec<String> {
        if self.allow_unsigned {
            return Vec::new();
        }
        let running: Vec<String> = self
            .loaded_installed
            .iter()
            .filter(|(_, loaded)| !loaded.signed)
            .map(|(id, _)| id.clone())
            .collect();
        let enabled: Vec<String> = self
            .installed
            .entries()
            .iter()
            .filter(|entry| entry.enabled && !entry.removed && self.is_unsigned(entry))
            .map(|entry| entry.id.clone())
            .collect();
        // NB: Another browser of the profile may have installed another package meanwhile, so the list decides as the
        //     file holds it now. A signed update stays enabled, though an unsigned version still runs here.
        if (!running.is_empty() || !enabled.is_empty())
            && let Err(error) = self.installed.disable_if(is_package_unsigned)
        {
            // NB: Those that cannot be saved as disabled stop all the same, and the list tells that they are blocked.
            //     The next start with unsigned extensions blocked tries again.
            self.installed_warnings.push(error);
            for id in enabled {
                self.installed_load_errors.insert(id, LoadError::Unsigned);
            }
        }
        running
    }

    /// Whether the installed extension may not run, as it is unsigned.
    pub(super) fn is_blocked(&self, entry: &InstalledExtension) -> bool {
        !self.allow_unsigned && self.is_unsigned(entry)
    }

    fn is_unsigned(&self, entry: &InstalledExtension) -> bool {
        self.installed
            .package_path(entry)
            .is_some_and(|path| is_package_unsigned(entry, &path))
    }

    // Derive the message and available action together. Policy and ownership of a signer
    // can change while a blocked entry remains on the page.
    fn diagnosis(&self, id: &str) -> Option<(&'static str, bool)> {
        let error = self.installed_load_errors.get(id)?;
        let entry = self.installed.find(id)?;
        let review = self.ownership == ProfileOwnership::Owner && entry.enabled && !entry.removed;
        let blocked = ("Unsigned extensions are blocked in Advanced settings.", false);
        Some(match error {
            LoadError::Unsigned | LoadError::NeedsApproval { signer: None } if !self.allow_unsigned => blocked,
            LoadError::Unsigned if entry.package_digest.is_some() => {
                // The unsigned policy stopped loading before the directory binding was checked.
                if let Ok(uuids) = &self.uuids
                    && let Some(path) = self.installed.package_path(entry)
                    && let Ok(path) = canonical_path_of_file(&path)
                    && matches!(uuids.lookup(id, &path), Err(UuidError::BoundToAnotherDirectory(_)))
                {
                    ("Review this extension to retry replacing the folder copy.", review)
                } else {
                    ("Turn this extension off and on, or restart Ladybird to load it.", false)
                }
            }
            LoadError::NeedsApproval { signer: Some(signer) }
                if InstalledExtensions::identity_conflicts(self.installed.entries(), id, Some(signer)) =>
            {
                ("Another copy is installed. Remove it before reviewing this one.", false)
            }
            LoadError::NeedsApproval { .. } | LoadError::Unsigned => {
                (LoadError::NeedsApproval { signer: None }.user_message(), review)
            }
            LoadError::ReplacementBlocked(_) | LoadError::IdOfAnotherDirectory { .. } => {
                if !self.allow_unsigned && entry.verified_id.is_none() {
                    blocked
                } else {
                    (error.user_message(), review)
                }
            }
            _ => (error.user_message(), false),
        })
    }

    pub(super) fn installed_load_error(&self, id: &str) -> Option<&'static str> {
        self.diagnosis(id).map(|(message, _)| message)
    }

    fn try_load_installed(&mut self, id: &str) -> Result<Extension, InstallError> {
        let extension = self
            .installed
            .find(id)
            .filter(|extension| extension.enabled && !extension.removed)
            .ok_or_else(|| InstallError::NotInstalled(id.to_owned()))?;
        let path = self
            .installed
            .package_path(extension)
            .ok_or_else(|| "This browser keeps no installed extensions".to_owned())?;
        let update_time = extension.update_time;
        let first_load_pending = extension.first_load_pending;
        let previous_version = extension.previous_version.clone();
        let approved_hosts = extension.approved_hosts.clone();
        let granted_permissions = extension.granted_permissions.clone();
        let user_scripts_approved = extension.user_scripts_approved;
        let private_browsing_allowed = extension.private_browsing_allowed;
        // NB: The package in the profile was installed with this ID, so another one means it was changed since.
        let digest = extension.package_digest.clone();
        let verified_id = extension.verified_id.clone();
        let mut loaded = self.load_with(
            &path,
            UndeclaredId::Installed {
                id,
                verified_id: verified_id.as_deref(),
                digest: digest.as_deref(),
                allow_unsigned: self.allow_unsigned,
            },
        )?;
        loaded.manifest.keep_approved_hosts(approved_hosts.as_deref());
        // NB: A new version keeps only the grants that it still names as optional, and the list forgets the others, so
        //     that a later version that names them again does not get them back unasked.
        if grant_stored_permissions(&mut loaded, &granted_permissions, user_scripts_approved) {
            let kept = loaded.granted_optional_permissions.clone();
            if let Err(error) = self.installed.set_granted_permissions(
                id,
                &kept,
                loaded.manifest.manifest_version,
                (!loaded.manifest.optional_permissions.has("userScripts")).then_some(false),
            ) {
                self.installed_warnings.push(error);
            }
        }
        // NB: As other browsers do, a version whose manifest keeps it out of private windows loses what the user allowed.
        if private_browsing_allowed
            && loaded.manifest.incognito_not_allowed
            && let Err(error) = self.installed.set_private_browsing_allowed(id, false)
        {
            self.installed_warnings.push(error);
        }
        loaded.private_browsing_allowed = private_browsing_allowed && !loaded.manifest.incognito_not_allowed;
        let signed = loaded.signed;
        self.loaded_installed
            .insert(id.to_owned(), LoadedInstalled { update_time, signed });
        // NB: The UUID of an installed extension is bound as the user accepts the install, before it first loads, so the
        //     list tells whether it is new to the profile, or updated. Only the browser that owns the profile installs,
        //     so only that one tells the extension. The list keeps that until did_deliver_install_event() says that
        //     the extension was told, so that one that loads again before, as after the browser closed, is told then.
        let is_owner = self.ownership == ProfileOwnership::Owner;
        loaded.is_new_to_profile = is_owner && first_load_pending;
        loaded.previous_version = previous_version.filter(|_| is_owner && !first_load_pending);
        Ok(loaded)
    }

    /// Notes that the extension with the ID was told that it was installed or updated, so that it is not told again.
    pub fn did_deliver_install_event(&mut self, id: &str) -> Result<(), String> {
        if self.loaded_installed.contains_key(id) && self.ownership == ProfileOwnership::Owner {
            self.installed.did_first_load(id)?;
        }
        let version = self
            .loaded_versions
            .get(id)
            .ok_or_else(|| format!("The extension with the ID {id} is not loaded"))?;
        self.uuids
            .as_mut()
            .map_err(|error| error.clone())?
            .did_deliver_install_event(id, version)
    }

    /// The blocking webRequest listeners that the background page of the extension with the ID had in its last
    /// session, as JSON, which hold requests as it starts until that page added them again.
    pub fn blocking_listeners(&self, id: &str) -> Option<String> {
        self.uuids.as_ref().ok()?.blocking_listeners(id).map(str::to_owned)
    }

    /// Keeps the JSON of the blocking webRequest listeners of the background page of the extension with the ID.
    pub fn set_blocking_listeners(&mut self, id: &str, uuid: &str, listeners: &str) -> Result<(), String> {
        self.uuids
            .as_mut()
            .map_err(|error| error.clone())?
            .set_blocking_listeners(id, uuid, listeners)
    }

    /// Lets the values that the extension gave settings of the browser in its last session hold again.
    pub fn restore_browser_settings(&mut self, extension: &Extension) {
        self.loaded_uuids.insert(extension.id.clone(), extension.uuid.clone());
        if let Ok(uuids) = &self.uuids
            && let Some(values) = uuids.browser_settings(&extension.id, &extension.uuid)
        {
            browser_settings::restore_values(
                &extension.id,
                values,
                &extension.manifest.permissions,
                extension.private_browsing_allowed,
            );
        }
    }

    /// Keeps the values that the loaded extensions gave settings of the browser, which their next start uses before their
    /// pages load.
    pub fn keep_browser_settings(&mut self) -> Result<(), String> {
        let uuids = self.uuids.as_mut().map_err(|error| error.clone())?;
        for (id, values) in browser_settings::values_to_keep() {
            if let Some(uuid) = self.loaded_uuids.get(&id) {
                uuids.set_browser_settings(&id, uuid, values.as_deref())?;
            }
        }
        Ok(())
    }

    pub(super) fn can_review(&self, id: &str) -> bool {
        self.diagnosis(id).is_some_and(|(_, review)| review)
    }

    // The page can select an installed entry, never a path. Copy and verify the package
    // again and require the same confirmation as an install from a file.
    pub(super) fn begin_reapproval(&mut self, id: &str) -> Result<(u64, InstallPrompt), InstallError> {
        let path = self
            .installed
            .find(id)
            .filter(|_| self.can_review(id))
            .and_then(|entry| self.installed.package_path(entry))
            .ok_or_else(|| InstallError::NotInstalled(id.to_owned()))?;
        let result = self.begin_install_from(&path, Some(id));
        if let Err(InstallError::Load(error)) = &result {
            self.installed_load_errors.insert(id.to_owned(), error.clone());
        }
        result
    }

    /// Copies the package at the path, which the user picked, into the profile, and checks it as it would load. Returns
    /// the request ID that answer_install() takes, and what to ask the user. Nothing is installed or loaded until the
    /// user accepts.
    pub fn begin_install(&mut self, source: &Path) -> Result<(u64, InstallPrompt), InstallError> {
        self.begin_install_from(source, None)
    }

    fn begin_install_from(
        &mut self,
        source: &Path,
        selected: Option<&str>,
    ) -> Result<(u64, InstallPrompt), InstallError> {
        // NB: A package that waits for the user's answer is deleted when the browser that owns the profile starts, so
        //     another browser of the profile would lose it.
        if self.ownership != ProfileOwnership::Owner {
            return Err(InstallError::NotOwner);
        }
        if source.is_dir() {
            return Err(InstallError::NotAFile);
        }
        // NB: The user picked the file, so a symbolic link to it is followed. Only the file it leads to is read, under
        //     the same rules as any other.
        let canonical;
        let source = if selected.is_none() {
            canonical =
                std::fs::canonicalize(source).map_err(|_| InstallError::Unreadable(source.display().to_string()))?;
            canonical.as_path()
        } else {
            source
        };
        let package =
            resource_path::read_at_most(source, zip_archive::MAX_ARCHIVE_LENGTH).map_err(|error| match error {
                ResourcePathError::TooLarge => InstallError::TooLarge,
                _ => InstallError::Unreadable(source.display().to_string()),
            })?;
        let digest = signature::digest(&package)?;
        let staged_package = self.installed.stage_package(&package)?;
        match self.check_staged_package(&staged_package, digest, selected) {
            Ok((prompt, uuid)) => {
                let request = self.next_install_request;
                self.next_install_request += 1;
                let state = self.install_state(&prompt.id);
                self.pending_installs.insert(
                    request,
                    PendingInstall {
                        staged_package,
                        prompt: prompt.clone(),
                        uuid,
                        state,
                        unloaded_folder_copy: false,
                    },
                );
                Ok((request, prompt))
            }
            Err(error) => {
                std::fs::remove_file(&staged_package).ok();
                Err(error)
            }
        }
    }

    // A package in a legacy profile cannot prove who owned the data before
    // verification. Only Review on that specific entry can authorize reuse.
    fn legacy_install(
        &self,
        signer: Option<&str>,
        package: &[u8],
    ) -> Result<Option<&InstalledExtension>, InstallError> {
        // A prior explicit approval takes precedence over any other unapproved copies.
        if let Some(signer) = signer
            && let Some(entry) = self
                .installed
                .entries()
                .iter()
                .find(|entry| !entry.removed && entry.verified_id.as_deref() == Some(signer))
        {
            return Ok(Some(entry));
        }
        for entry in self.installed.entries() {
            if entry.removed || !entry.id.ends_with(manifest::UNDECLARED_ID_SUFFIX) || entry.package_digest.is_some() {
                continue;
            }
            let Some(path) = self.installed.package_path(entry) else {
                continue;
            };
            if let Some(signer) = signer {
                let Ok(old) =
                    ExtensionInput::open_matching(&path, UndeclaredId::Staged(&entry.id), std::iter::once(signer))
                else {
                    continue;
                };
                if old.signer.as_deref() != Some(signer) || !matches!(manifest::declared_id(&old.object), Ok(None)) {
                    continue;
                }
            } else if !resource_path::matches_contents(&path, package) {
                continue;
            }
            return Err(InstallError::ReviewExisting);
        }
        Ok(None)
    }

    // Loads the staged package as it will load once installed, but with UUIDs kept in memory only, so that nothing is
    // bound for it yet.
    // The UUID that the extension will have is given too, as the one that an update keeps, or a new one that is kept
    // only once the user accepts.
    fn check_staged_package(
        &self,
        staged_package: &Path,
        digest: String,
        selected: Option<&str>,
    ) -> Result<(InstallPrompt, String), InstallError> {
        let given_id = new_undeclared_id();
        let known_ids = self
            .installed
            .entries()
            .iter()
            .map(|entry| entry.verified_id.as_deref().unwrap_or(&entry.id));
        // A retry after a binding conflict must still match the approved identity and digest.
        let retry = selected
            .and_then(|id| self.installed.find(id))
            .filter(|entry| entry.package_digest.is_some());
        let identity = match retry {
            Some(entry) => UndeclaredId::Installed {
                id: &entry.id,
                verified_id: entry.verified_id.as_deref(),
                digest: entry.package_digest.as_deref(),
                allow_unsigned: self.allow_unsigned,
            },
            None => UndeclaredId::Staged(&given_id),
        };
        let mut input = ExtensionInput::open_matching(staged_package, identity, known_ids)?;
        let ExtensionFiles::Archive(archive) = &input.files else {
            return Err(InstallError::NotAFile);
        };
        if signature::digest(archive.bytes())? != digest {
            return Err(LoadError::InvalidSignature.into());
        }
        if input.signer.is_none() && !self.allow_unsigned {
            return Err(LoadError::Unsigned.into());
        }
        let mut verified_id = input.signer.clone();
        if let Some(entry) = retry {
            verified_id = entry.verified_id.clone();
        } else if let Some(id) = selected {
            if id.ends_with(manifest::UNDECLARED_ID_SUFFIX) && matches!(manifest::declared_id(&input.object), Ok(None))
            {
                input.id = id.to_owned();
            } else if input.id != id {
                return Err(LoadError::InvalidSignature.into());
            }
        } else if (input.signer.is_some() || input.id == given_id)
            && let Some(legacy) = self.legacy_install(verified_id.as_deref(), archive.bytes())?
        {
            input.id = legacy.id.clone();
        }
        let id = input.id.clone();
        if InstalledExtensions::identity_conflicts(self.installed.entries(), &id, verified_id.as_deref()) {
            return Err(InstallError::MultipleCopies);
        }
        // An ID from the manifest or signing certificate can identify an update.
        let installed = if id == given_id { None } else { self.installed.find(&id) };
        // NB: An extension that is loaded with the ID from elsewhere, as for development, is replaced once the user
        //     accepts. So is one that an ID that is bound to another path belongs to, which would keep the installed
        //     one from loading. The package of an installed extension is checked where it goes, even if it is
        //     missing, as installing it again puts it back.
        let mut replaces_folder_copy = installed.is_none() && self.loaded_versions.contains_key(&id);
        let uuids = self.uuids.as_ref().map_err(|error| error.clone())?;
        let installed_path = match installed.and_then(|installed| self.installed.package_path(installed)) {
            Some(path) => canonical_path_of_file(&path)?,
            None => staged_package.to_path_buf(),
        };
        let uuid = match uuids.lookup(&id, &installed_path) {
            Ok(uuid) => uuid,
            // NB: What was kept for the ID is deleted once the user accepts, so the extension gets a UUID of its own.
            Err(UuidError::BoundToAnotherDirectory(_)) => {
                replaces_folder_copy = true;
                generate_uuid()
            }
            Err(UuidError::BoundMeanwhile(message) | UuidError::Write(message)) => {
                return Err(InstallError::Profile(message));
            }
        };
        // NB: What the prompt shows is localized as the extension will be, as a message may name its UUID.
        let mut uuids_in_memory = ExtensionUuids::load(None)?;
        uuids_in_memory.pin(&id, &uuid)?;
        let extension = Extension::load_attempt(
            input,
            &mut uuids_in_memory,
            &self.ui_locale,
            UndeclaredId::Given(&given_id),
            Some(&id),
            LoadAttempt::Last,
        )?;
        let installed = installed.filter(|installed| !installed.removed);
        // NB: An installed package that cannot be read any more tells nothing, so all of the update is told as new.
        let installed_grants = installed
            .filter(|_| selected.is_none())
            .and_then(|installed| self.grants_of_installed(installed).ok());
        let mut prompt = installed::install_prompt(
            &id,
            extension.display_name(),
            &extension.manifest,
            installed,
            installed_grants.as_ref(),
        )
        .map_err(InstallError::TooMuchToShow)?;
        prompt.is_reapproval = selected.is_some();
        prompt.verified_id = verified_id;
        prompt.signed = extension.signed;
        prompt.package_digest = digest;
        prompt.replaces_folder_copy = replaces_folder_copy;
        Ok((prompt, uuid))
    }

    fn install_state(&self, id: &str) -> InstallState {
        let installed = self.installed.find(id).filter(|installed| !installed.removed);
        InstallState {
            installed_version: installed.map(|installed| installed.version.clone()),
            installed_update_time: installed.map(|installed| installed.update_time),
            install_generation: self.install_generations.get(id).copied().unwrap_or(0),
            binding: self.uuids.as_ref().ok().and_then(|uuids| uuids.binding(id)),
            runs_folder_copy: self.is_folder_copy_loaded(id),
        }
    }

    // The installed package of the ID changes, as this registry installs or removes it.
    fn installed_package_will_change(&mut self, id: &str) {
        self.installed_grants.borrow_mut().remove(id);
        *self.install_generations.entry(id.to_owned()).or_default() += 1;
    }

    // What the installed extension was granted, as its package in the profile tells, read as it loads but with its
    // UUID kept in memory only.
    fn grants_of_installed(&self, installed: &InstalledExtension) -> Result<Grants, String> {
        self.read_installed_manifest(installed).map(|manifest| manifest.grants)
    }

    fn read_installed_manifest(&self, installed: &InstalledExtension) -> Result<InstalledGrants, String> {
        // NB: A package in the profile changes only as it is installed again. Another browser of the profile that does
        //     that gives it another update time.
        if let Some(known) = self.installed_grants.borrow().get(&installed.id)
            && known.uuid == installed.uuid
            && known.version == installed.version
            && known.update_time == installed.update_time
        {
            return Ok(known.clone());
        }
        let path = self
            .installed
            .package_path(installed)
            .ok_or_else(|| "This browser keeps no installed extensions".to_owned())?;
        let mut uuids_in_memory = ExtensionUuids::load(None)?;
        uuids_in_memory.pin(&installed.id, &installed.uuid)?;
        let extension = Extension::load(
            &path,
            &mut uuids_in_memory,
            &self.ui_locale,
            UndeclaredId::Installed {
                id: &installed.id,
                verified_id: installed.verified_id.as_deref(),
                digest: installed.package_digest.as_deref(),
                // Reading approved permissions does not run the extension.
                allow_unsigned: true,
            },
            None,
        )
        .map_err(|error| error.to_string())?;
        let mut manifest = extension.manifest;
        manifest.keep_approved_hosts(installed.approved_hosts.as_deref());
        let known = InstalledGrants {
            uuid: installed.uuid.clone(),
            version: installed.version.clone(),
            update_time: installed.update_time,
            grants: Grants::of_manifest(&manifest),
            incognito_not_allowed: manifest.incognito_not_allowed,
            optional_user_scripts: manifest.manifest_version == 3 && manifest.optional_permissions.has("userScripts"),
        };
        self.installed_grants
            .borrow_mut()
            .insert(installed.id.clone(), known.clone());
        Ok(known)
    }

    pub fn installed_user_scripts_allowed(&self, installed: &InstalledExtension) -> Option<bool> {
        self.read_installed_manifest(installed)
            .ok()?
            .optional_user_scripts
            .then(|| installed.user_scripts_approved && installed.granted_permissions.has("userScripts"))
    }

    /// Keeps whether the user lets the installed extension run user scripts. A loaded extension that has userScripts, or
    /// lacks it, stays as it is.
    pub fn store_user_scripts_allowed(&mut self, id: &str, allowed: bool) -> Result<(), String> {
        let Some(entry) = self.installed.find(id) else {
            return Err("The extension isn't installed".to_owned());
        };
        if self.installed_user_scripts_allowed(entry).is_none() {
            return Err("The extension can't change this permission here".to_owned());
        }
        self.installed.set_user_scripts_allowed(id, allowed)
    }

    /// What the installed extension with the ID may do, in plain words, as its package in the profile tells.
    pub fn installed_permissions(&self, id: &str) -> Result<Vec<PermissionGroup>, String> {
        let installed = self
            .installed
            .find(id)
            .ok_or_else(|| format!("No extension with the ID {id} is installed"))?;
        Ok(describe_grants(&self.grants_of_installed(installed)?))
    }

    /// Installs the extension of the request if the user accepted it, or drops it. Now is the time in milliseconds
    /// since the epoch. Returns nothing for a request that is not pending.
    pub fn answer_install(
        &mut self,
        request: u64,
        accepted: bool,
        now: u64,
    ) -> Result<Option<(String, InstalledChange)>, InstallError> {
        let Some(pending) = self.pending_installs.remove(&request) else {
            return Ok(None);
        };
        if !accepted {
            std::fs::remove_file(&pending.staged_package).ok();
            return Ok(None);
        }
        if !pending.prompt.signed && !self.allow_unsigned {
            std::fs::remove_file(&pending.staged_package).ok();
            return Err(LoadError::Unsigned.into());
        }
        let Some(package) = installed::approved_package(&pending.staged_package, &pending.prompt.package_digest) else {
            std::fs::remove_file(&pending.staged_package).ok();
            return Err(LoadError::InvalidSignature.into());
        };
        // NB: Another prompt, or another browser of the profile, may have changed what this prompt was made for since,
        //     so nothing is unloaded, deleted or installed unless that still holds. The copy loaded from a folder that
        //     the install replaces is the one thing that the install itself stops.
        let mut expected = pending.state.clone();
        if pending.unloaded_folder_copy {
            expected.runs_folder_copy = false;
        }
        // NB: The binding is compared as the file holds it now, so that a prompt that went stale stops nothing.
        let reread = self.uuids.as_mut().map_or(Ok(()), ExtensionUuids::reread);
        if let Err(error) = reread {
            std::fs::remove_file(&pending.staged_package).ok();
            return Err(InstallError::Profile(error));
        }
        if (pending.prompt.is_reapproval && !self.can_review(&pending.prompt.id))
            || self.install_state(&pending.prompt.id) != expected
            || InstalledExtensions::identity_conflicts(
                self.installed.entries(),
                &pending.prompt.id,
                pending.prompt.verified_id.as_deref(),
            )
        {
            std::fs::remove_file(&pending.staged_package).ok();
            return Err(InstallError::Changed(format!(
                "{} was installed, updated or loaded meanwhile, so it was not changed. Install it again to see what it \
                 asks for now",
                pending.prompt.name
            )));
        }
        // NB: An extension that is new to the profile starts in the toolbar, as its removal may not have been able to
        //     reset that. That is changed before a copy loaded from a folder is stopped, so that a failure loses
        //     nothing.
        if pending.state.installed_version.is_none()
            && let Err(error) = self.toolbar_pins.set_pinned(&pending.prompt.id, true)
        {
            std::fs::remove_file(&pending.staged_package).ok();
            return Err(InstallError::Profile(error));
        }
        // A running copy must stop before its binding can change. Acceptance resumes after unload.
        if pending.prompt.replaces_folder_copy && self.loaded_versions.contains_key(&pending.prompt.id) {
            let id = pending.prompt.id.clone();
            let mut pending = pending;
            pending.unloaded_folder_copy = true;
            self.pending_installs.insert(request, pending);
            return Ok(Some((id, InstalledChange::UnloadNow)));
        }
        self.installed_package_will_change(&pending.prompt.id);
        // Install the exact bytes checked above, even if the staged file has since changed.
        std::fs::remove_file(&pending.staged_package).ok();
        let (installed, path) = self.installed.install(&package, &pending.prompt, now)?;
        let id = pending.prompt.id;
        self.installed_load_errors.remove(&id);
        // NB: A disabled extension does not load at this version, which is when it would forget these otherwise.
        if pending.state.installed_version.is_some()
            && let Some(root) = &self.storage_root
        {
            let directory = root.join(&installed.uuid);
            registered_content_scripts::forget_other_versions(&directory, &installed.version, self.ownership);
            UserScripts::forget_other_versions(&directory, &installed.version, self.ownership);
        }
        // Keep the old binding until the package commits. A failed transfer leaves the
        // installed package blocked, so the user can explicitly retry the replacement.
        if pending.prompt.replaces_folder_copy {
            self.load_sources.remove(&id);
            let mut transfer = || -> Result<(), String> {
                if let Some((uuid, directory)) = &pending.state.binding
                    && !forget_with(
                        &mut self.uuids,
                        self.storage_root.as_ref(),
                        &id,
                        ForgetBinding::Is(uuid, directory.as_deref()),
                        &mut self.forgotten_origins,
                    )?
                {
                    return Err(format!("The binding of {id} changed during installation"));
                }
                let uuids = self.uuids.as_mut().map_err(|error| error.clone())?;
                uuids
                    .bind(&id, &canonical_path_of_file(&path)?, &pending.uuid)
                    .map_err(|error| format!("Could not bind {id}: {error:?}"))
            };
            if let Err(message) = transfer() {
                let error = LoadError::ReplacementBlocked(message);
                self.installed_load_errors.insert(id.clone(), error);
                return Ok(Some((id, InstalledChange::ReplacementBlocked)));
            }
        } else if let (Ok(uuids), Ok(path)) = (self.uuids.as_mut(), canonical_path_of_file(&path)) {
            // The loader can establish a fresh binding if this one cannot be saved yet.
            uuids.bind(&id, &path, &pending.uuid).ok();
        }
        // NB: An extension that is developed with the same ID keeps the installed one from loading until the next start.
        let change = if !installed.enabled {
            InstalledChange::Done
        } else if self.loaded_installed.contains_key(&id) {
            InstalledChange::ReloadNow
        } else if self.loaded_versions.contains_key(&id) {
            InstalledChange::AtNextStart
        } else {
            InstalledChange::LoadNow
        };
        Ok(Some((id, change)))
    }

    pub fn set_installed_enabled(&mut self, id: &str, enabled: bool) -> Result<InstalledChange, InstallError> {
        // NB: An extension that may not run is not kept as enabled, as it would then start once the policy changes,
        //     though the user was told that it could not be enabled.
        if enabled && !self.allow_unsigned {
            if !self.installed.enable_unless(id, is_package_unsigned)? {
                return Err(LoadError::Unsigned.into());
            }
        } else {
            self.installed.set_enabled(id, enabled)?;
        }
        // NB: An extension that is developed with the same ID keeps the installed one from loading until the next start.
        Ok(match (enabled, self.loaded_installed.contains_key(id)) {
            (true, false) if self.loaded_versions.contains_key(id) => InstalledChange::AtNextStart,
            (true, false) => InstalledChange::LoadNow,
            (false, true) => InstalledChange::UnloadNow,
            _ => InstalledChange::Done,
        })
    }

    /// Removes the installed extension with the ID, with its package, its storage and its UUID. One that is loaded is
    /// not changed, but is to be unloaded first, and then removed again. Any that a browser which does not own the
    /// profile removes is removed at the next start, before any extension loads, as the browser that owns it may run
    /// the extension.
    pub fn remove_installed(&mut self, id: &str) -> Result<InstalledChange, String> {
        if self.installed.find(id).is_none() {
            return Err(format!("No extension with the ID {id} is installed"));
        }
        if self.loaded_installed.contains_key(id) {
            return Ok(InstalledChange::UnloadNow);
        }
        if self.ownership != ProfileOwnership::Owner {
            self.installed_package_will_change(id);
            self.installed.mark_removed(id)?;
            self.installed_load_errors.remove(id);
            return Ok(InstalledChange::AtNextStart);
        }
        self.remove_installed_now(id, None)?;
        Ok(InstalledChange::Done)
    }

    // NB: The UUID and the storage of an ID that is loaded, as by an extension that is loaded for development with the
    //     same ID, belong to that extension, so they are kept. So are those of an ID that is bound to another path than
    //     the installed package, as when an extension that is developed took the ID after --forget-extension.
    fn remove_installed_now(&mut self, id: &str, marked_uuid: Option<&str>) -> Result<(), String> {
        self.installed_package_will_change(id);
        let package = self
            .installed
            .find(id)
            .and_then(|extension| self.installed.package_path(extension))
            .map(|path| canonical_path_of_file(&path));
        let uuids = &mut self.uuids;
        let storage_root = self.storage_root.as_ref();
        let toolbar_pins = &mut self.toolbar_pins;
        let forgotten_origins = &mut self.forgotten_origins;
        let is_loaded = self.loaded_versions.contains_key(id);
        // NB: A path that cannot be told fails the removal, which is tried again at the next start, rather than keep
        //     the UUID and the storage for the next install of the ID. A toolbar file that cannot be written does not,
        //     as the next install of the ID resets its entry again.
        self.installed.remove(id, marked_uuid, || {
            if is_loaded {
                return Ok(());
            }
            toolbar_pins.set_pinned(id, true).ok();
            match package {
                Some(package) => forget_with(
                    uuids,
                    storage_root,
                    id,
                    ForgetBinding::BoundTo(&package?),
                    forgotten_origins,
                )
                .map(|_| ()),
                None => Ok(()),
            }
        })?;
        self.installed_load_errors.remove(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    const UUID: &str = "00000000-0000-4000-8000-0000000000aa";

    fn registry() -> ExtensionRegistry {
        let mut registry = ExtensionRegistry::new(None, "en-US");
        registry.pin_uuid("test@example.com", UUID).unwrap();
        registry
    }

    fn extension_directory(manifest: &str) -> TemporaryDirectory {
        let directory = TemporaryDirectory::new("extension");
        directory.write("manifest.json", manifest);
        directory
    }

    const MANIFEST: &str = r#"{
        "manifest_version": 2,
        "name": "__MSG_extName__",
        "description": "__MSG_extDescription__",
        "version": "1.0",
        "default_locale": "en",
        "browser_specific_settings": { "gecko": { "id": "test@example.com" } },
        "background": { "scripts": ["/js/a.js", "js/b.js"] },
        "content_scripts": [{ "matches": ["https://*/*"], "js": ["/cs.js"], "css": ["cs.css"], "run_at": "document_start" }],
        "web_accessible_resources": ["/public/*"]
    }"#;

    fn full_extension() -> TemporaryDirectory {
        let directory = extension_directory(MANIFEST);
        directory.write(
            "_locales/en/messages.json",
            r#"{ "extName": { "message": "English" }, "extDescription": { "message": "Text in English" } }"#,
        );
        directory.write(
            "_locales/en_US/messages.json",
            r#"{ "extName": { "message": "American" } }"#,
        );
        directory.write("js/a.js", "a");
        directory.write("js/b.js", "b");
        directory.write("cs.js", "content script");
        directory.write("cs.css", "body {}");
        directory.write("public/war.txt", "war");
        directory.write("private.txt", "private");
        directory
    }

    #[test]
    fn an_extension_loads_with_its_messages_and_files() {
        let directory = full_extension();
        let extension = registry().load(&directory.path).unwrap();
        assert_eq!(extension.id, "test@example.com");
        assert_eq!(extension.uuid, UUID);
        assert_eq!(extension.name(), "American");
        assert_eq!(extension.manifest.description.as_deref(), Some("Text in English"));
        assert_eq!(extension.content_scripts.len(), 1);
        assert_eq!(extension.content_scripts[0].js[0].path, "cs.js");
        assert_eq!(extension.content_scripts[0].js[0].contents, "content script");
        assert_eq!(extension.content_scripts[0].css[0].contents, "body {}");
        assert_eq!(
            extension.background_page_url_path().as_deref(),
            Some(GENERATED_BACKGROUND_PAGE_PATH)
        );
        let page = extension.generated_background_page().unwrap();
        assert!(page.contains("<script src=\"/js/a.js\"></script>\n<script src=\"/js/b.js\"></script>"));
    }

    #[test]
    fn the_same_extension_loads_once() {
        let directory = full_extension();
        let mut registry = registry();
        registry.load(&directory.path).unwrap();
        assert_eq!(
            registry.load(&directory.path).unwrap_err(),
            LoadError::AlreadyLoaded("test@example.com".to_owned())
        );
        registry.did_unload("test@example.com");
        registry.load(&directory.path).unwrap();
    }

    #[test]
    fn command_changes_last_until_the_extension_is_forgotten() {
        let profile = TemporaryDirectory::new("commands");
        for mut registry in [profile_registry(&profile), ExtensionRegistry::new(None, "en-US")] {
            let directory = extension_directory(
                r#"{"manifest_version":2,"name":"Commands","version":"1","commands":{"run":{"suggested_key":"Alt+X"}}}"#,
            );
            let extension = registry.load(&directory.path).unwrap();
            let id = &extension.id;
            registry.commands.update(id, "run", None, Some("Alt+Y")).unwrap();
            registry.did_unload(id);
            assert!(registry.commands.target("Alt+Y").is_none());
            registry.load_again(id).unwrap();
            assert_eq!(registry.commands.all(id)[0]["shortcut"], "Alt+Y");
            registry.did_unload(id);
            registry.forget(id).unwrap();
            registry.load_again(id).unwrap();
            assert_eq!(registry.commands.all(id)[0]["shortcut"], "Alt+X");
        }
    }

    #[test]
    fn forgetting_an_extension_deletes_its_storage() {
        let profile = TemporaryDirectory::new("profile");
        let installed = extension_directory(r#"{ "manifest_version": 2, "name": "T", "version": "1" }"#);
        let mut registry = ExtensionRegistry::new(Some(&profile.path.join("Extensions/UUIDs.json")), "en-US");
        let extension = registry.load(&installed.path).unwrap();
        let storage = registry.storage_directory(&extension.uuid).unwrap();
        assert_eq!(storage, profile.path.join("Extensions/Storage").join(&extension.uuid));
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "{}").unwrap();

        registry.did_unload(&extension.id);
        // NB: What cannot be deleted keeps the UUID, so that forgetting it can be tried again.
        std::fs::remove_dir_all(&storage).unwrap();
        std::fs::write(&storage, "").unwrap();
        assert!(registry.forget(&extension.id).is_err());
        std::fs::remove_file(&storage).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "{}").unwrap();
        assert_eq!(registry.forget(&extension.id), Ok(true));
        assert!(!storage.exists());
        assert_eq!(registry.forget(&extension.id), Ok(false));
        assert!(
            ExtensionRegistry::new(None, "en-US")
                .storage_directory(&extension.uuid)
                .is_none()
        );
    }

    #[test]
    fn an_id_stays_with_the_directory_it_was_first_loaded_from() {
        let manifest = r#"{ "manifest_version": 2, "name": "T", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "bound@example.com" } } }"#;
        let installed = extension_directory(manifest);
        let impostor = extension_directory(manifest);
        let mut registry = ExtensionRegistry::new(None, "en-US");
        let first = registry.load(&installed.path).unwrap();
        assert!(first.is_new_to_profile);
        registry.did_deliver_install_event(&first.id).unwrap();
        registry.did_unload(&first.id);

        let error = registry.load(&impostor.path).unwrap_err();
        let installed_root = std::fs::canonicalize(&installed.path).unwrap();
        let impostor_root = std::fs::canonicalize(&impostor.path).unwrap();
        assert_eq!(
            error,
            LoadError::IdOfAnotherDirectory {
                id: "bound@example.com".to_owned(),
                bound_directory: installed_root.display().to_string(),
                directory: impostor_root.display().to_string(),
            }
        );
        let message = error.to_string();
        assert!(message.contains(&installed_root.display().to_string()), "{message}");
        assert!(message.contains(&impostor_root.display().to_string()), "{message}");
        assert!(message.contains("--forget-extension=bound@example.com"), "{message}");

        // The extension still loads from its own directory.
        let again = registry.load(&installed.path).unwrap();
        assert_eq!(again.uuid, first.uuid);
        assert!(!again.is_new_to_profile);

        // Only once the user had the ID forgotten does the other directory get it, as a new extension.
        assert!(registry.forget("bound@example.com").is_err());
        registry.did_unload(&again.id);
        assert_eq!(registry.forget("bound@example.com"), Ok(true));
        let moved = registry.load(&impostor.path).unwrap();
        assert_eq!(moved.id, "bound@example.com");
        assert_ne!(moved.uuid, first.uuid);
        assert!(moved.is_new_to_profile);
    }

    #[test]
    fn an_extension_that_another_process_loaded_meanwhile_gets_the_uuid_it_bound() {
        let manifest = r#"{ "manifest_version": 2, "name": "__MSG_@@extension_id__", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "shared@example.com" } } }"#;
        let profile = TemporaryDirectory::new("extension-uuids-loaded-meanwhile");
        let uuids_path = profile.path.join("uuids.json");
        let directory = extension_directory(manifest);
        let mut first = ExtensionRegistry::new(Some(&uuids_path), "en-US");
        let mut second = ExtensionRegistry::new(Some(&uuids_path), "en-US");

        let loaded_first = first.load(&directory.path).unwrap();
        let loaded_second = second.load(&directory.path).unwrap();
        assert_eq!(loaded_second.uuid, loaded_first.uuid);
        assert_eq!(loaded_second.name(), loaded_first.uuid);
    }

    #[test]
    fn an_extension_that_fails_to_load_binds_nothing() {
        let manifest = |version: u32| {
            format!(
                r#"{{ "manifest_version": {version}, "name": "T", "version": "1",
                    "browser_specific_settings": {{ "gecko": {{ "id": "broken@example.com" }} }} }}"#
            )
        };
        let profile = TemporaryDirectory::new("extension-uuids-failed-load");
        let uuids_path = profile.path.join("uuids.json");
        let broken = extension_directory(&manifest(4));
        let fixed = extension_directory(&manifest(2));

        let mut registry = ExtensionRegistry::new(Some(&uuids_path), "en-US");
        assert!(matches!(
            registry.load(&broken.path).unwrap_err(),
            LoadError::InvalidManifest(_)
        ));
        assert!(!uuids_path.exists());

        // The ID is still free for an extension in another directory.
        assert_eq!(registry.load(&fixed.path).unwrap().id, "broken@example.com");
        assert!(uuids_path.exists());
    }

    #[test]
    fn nothing_loads_while_the_uuids_cannot_be_read() {
        let profile = TemporaryDirectory::new("extension-uuids-unreadable-file");
        let uuids_path = profile.path.join("uuids.json");
        std::fs::write(&uuids_path, "{ \"other@example.com\": ").unwrap();
        let directory = extension_directory(MANIFEST);

        let mut registry = ExtensionRegistry::new(Some(&uuids_path), "en-US");
        assert!(matches!(
            registry.load(&directory.path).unwrap_err(),
            LoadError::Uuid(_)
        ));
        assert!(registry.forget("other@example.com").is_err());
        assert_eq!(
            std::fs::read_to_string(&uuids_path).unwrap(),
            "{ \"other@example.com\": "
        );
    }

    #[test]
    fn an_extension_without_an_id_gets_one_from_its_directory() {
        let directory = extension_directory(r#"{ "manifest_version": 2, "name": "T", "version": "1" }"#);
        let mut registry = ExtensionRegistry::new(None, "en-US");
        let first = registry.load(&directory.path).unwrap();
        registry.did_unload(&first.id);
        let second = registry.load(&directory.path).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.uuid, second.uuid);
        assert!(first.id.ends_with("@unpacked-extension"));
    }

    #[test]
    fn resources_are_read_with_the_access_given() {
        let directory = full_extension();
        let extension = registry().load(&directory.path).unwrap();

        let all = ResourceAccess::All;
        let web = ResourceAccess::WebAccessibleOnly;
        assert_eq!(
            extension.read_resource("/private.txt", all).unwrap().contents,
            b"private"
        );
        assert_eq!(
            extension.read_resource("/public/war.txt", web).unwrap().contents,
            b"war"
        );
        assert_eq!(
            extension.read_resource("/public/war.txt", web).unwrap().relative_path,
            "public/war.txt"
        );

        // A file that is not web-accessible is not found, as a missing one is.
        assert_eq!(
            extension.read_resource("/private.txt", web).unwrap_err(),
            ResourcePathError::NotFound
        );
        assert_eq!(
            extension.read_resource("/missing.txt", web).unwrap_err(),
            ResourcePathError::NotFound
        );
        assert_eq!(
            extension.read_resource("/public/missing.txt", web).unwrap_err(),
            ResourcePathError::NotFound
        );
        assert_eq!(
            extension.read_resource("/manifest.json", web).unwrap_err(),
            ResourcePathError::NotFound
        );
        assert!(extension.read_resource("/public/%2e%2e/private.txt", web).is_err());
        assert!(extension.read_resource("/public/..%2fprivate.txt", web).is_err());
        // A different case finds no web-accessible file, even where the file system would find the file.
        assert!(extension.read_resource("/PUBLIC/war.txt", web).is_err());

        let generated = extension.read_resource(GENERATED_BACKGROUND_PAGE_PATH, all).unwrap();
        assert_eq!(generated.relative_path, "_generated_background_page.html");
        assert_eq!(
            extension
                .read_resource(GENERATED_BACKGROUND_PAGE_PATH, web)
                .unwrap_err(),
            ResourcePathError::NotFound
        );
    }

    #[test]
    fn style_sheets_are_read_with_the_messages_in_them() {
        let directory = full_extension();
        let sheet =
            r#"a { b: url(moz-extension://__MSG_@@extension_id__/c.svg); d: "__MSG_extName__ __MSG_unknown__" }"#;
        directory.write("cs.css", sheet);
        directory.write("public/SHEET.CSS", sheet);
        directory.write("public/sheet.txt", sheet);
        directory.write("id.css", "__MSG_@@extension_id__");
        let latin = b"a::before { content: \"\xe9\" }";
        std::fs::write(directory.path.join("public/latin.css"), latin).unwrap();
        let latin_without_message = b"a::before { content: \"\xe9 __MSG_unknown__ __MSG_\" }";
        std::fs::write(directory.path.join("public/latin-unknown.css"), latin_without_message).unwrap();
        let latin_with_message = b"@charset \"windows-1252\"; a::before { content: \"\xe9 __MSG_@@extension_id__\" }";
        std::fs::write(directory.path.join("public/latin-id.css"), latin_with_message).unwrap();
        let extension = registry().load(&directory.path).unwrap();

        let localized = format!(r#"a {{ b: url(moz-extension://{UUID}/c.svg); d: "American __MSG_unknown__" }}"#);
        assert_eq!(extension.content_scripts[0].css[0].contents, localized);
        let web = ResourceAccess::WebAccessibleOnly;
        assert_eq!(
            extension.read_resource("/public/SHEET.CSS", web).unwrap().contents,
            localized.as_bytes()
        );
        assert_eq!(
            extension.read_resource("/public/sheet.txt", web).unwrap().contents,
            sheet.as_bytes()
        );
        assert_eq!(
            extension.read_resource("/public/latin.css", web).unwrap().contents,
            latin
        );
        assert_eq!(
            extension
                .read_resource("/public/latin-unknown.css", web)
                .unwrap()
                .contents,
            latin_without_message
        );
        assert_eq!(
            extension.read_resource("/public/latin-id.css", web).unwrap().contents,
            [
                b"@charset \"windows-1252\"; a::before { content: \"\xe9 ".as_slice(),
                UUID.as_bytes(),
                b"\" }"
            ]
            .concat()
        );
        let located = extension
            .locate_resource("/public/latin-unknown.css", ResourceAccess::All)
            .unwrap();
        let ResourceSource::File(reader) = located.source else {
            panic!("the style sheet is a file");
        };
        assert_eq!(
            reader.read_at_most(latin_without_message.len() as u64).unwrap(),
            latin_without_message
        );

        let located = extension.locate_resource("/id.css", ResourceAccess::All).unwrap();
        let ResourceSource::File(reader) = located.source else {
            panic!("the style sheet is a file");
        };
        assert_eq!(reader.read_at_most(UUID.len() as u64).unwrap(), UUID.as_bytes());
        assert_eq!(
            reader.read_at_most(UUID.len() as u64 - 1).unwrap_err(),
            ResourcePathError::TooLarge
        );
    }

    #[test]
    fn no_file_of_the_package_takes_the_path_of_the_generated_background_page() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "background": { "page": "_generated_background_page.html" } }"#,
        );
        directory.write("_generated_background_page.html", "authored");
        let extension = registry().load(&directory.path).unwrap();
        assert_eq!(
            extension
                .read_resource(GENERATED_BACKGROUND_PAGE_PATH, ResourceAccess::All)
                .unwrap_err(),
            ResourcePathError::NotFound
        );
    }

    #[test]
    fn manifest_v3_web_accessible_files_are_only_for_the_origins_that_match() {
        let directory = extension_directory(
            r#"{ "manifest_version": 3, "name": "T", "version": "1",
                 "web_accessible_resources": [{ "resources": ["public/*"], "matches": ["https://example.com/*"] }] }"#,
        );
        directory.write("public/war.txt", "war");
        let extension = registry().load(&directory.path).unwrap();
        let page = |origin: &str| Requester::Origin {
            url: liburl_rust::basic_parse(origin, liburl_rust::BasicParseOptions::new()).unwrap(),
            extension_id: None,
        };
        let web = ResourceAccess::WebAccessibleOnly;
        assert!(
            extension
                .locate_resource_for("/public/war.txt", web, &page("https://example.com/"))
                .is_ok()
        );
        assert!(matches!(
            extension.locate_resource_for("/public/war.txt", web, &page("https://example.org/")),
            Err(ResourcePathError::NotFound)
        ));
        assert!(extension.locate_resource("/public/war.txt", web).is_err());
        assert!(
            extension
                .locate_resource("/public/war.txt", ResourceAccess::All)
                .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn web_accessible_symbolic_links_to_private_files_are_not_found() {
        let directory = full_extension();
        std::os::unix::fs::symlink(
            directory.path.join("private.txt"),
            directory.path.join("public/link.txt"),
        )
        .unwrap();
        let extension = registry().load(&directory.path).unwrap();
        assert_eq!(
            extension
                .read_resource("/public/link.txt", ResourceAccess::WebAccessibleOnly)
                .unwrap_err(),
            ResourcePathError::NotFound
        );
        assert_eq!(
            extension
                .read_resource("/public/link.txt", ResourceAccess::All)
                .unwrap()
                .contents,
            b"private"
        );
    }

    #[test]
    fn missing_files_are_load_errors() {
        let directory = full_extension();
        std::fs::remove_file(directory.path.join("cs.js")).unwrap();
        assert_eq!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::MissingFile {
                key: "content_scripts[0].js[0]".to_owned(),
                path: "/cs.js".to_owned()
            }
        );

        let directory = full_extension();
        std::fs::remove_file(directory.path.join("js/b.js")).unwrap();
        assert!(matches!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::MissingFile { key, .. } if key == "background.scripts[1]"
        ));

        let directory = full_extension();
        std::fs::File::create(directory.path.join("js/b.js"))
            .unwrap()
            .set_len(resource_path::MAX_RESOURCE_LENGTH + 1)
            .unwrap();
        assert_eq!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::FileTooLarge {
                key: "background.scripts[1]".to_owned(),
                path: "js/b.js".to_owned()
            }
        );

        let directory = full_extension();
        std::fs::remove_file(directory.path.join("_locales/en/messages.json")).unwrap();
        assert!(matches!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::InvalidLocale { .. }
        ));
    }

    #[test]
    fn a_name_that_shows_nothing_is_shown_as_the_id() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "\u200b\u2060", "version": "1",
                 "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        assert_eq!(
            registry().load(&directory.path).unwrap().display_name(),
            "test@example.com"
        );
    }

    #[test]
    fn manifest_paths_are_relative_urls() {
        assert_eq!(url_path_of("./background.js").as_deref(), Some("/background.js"));
        assert_eq!(url_path_of("/js//a.js").as_deref(), Some("/js/a.js"));
        assert_eq!(url_path_of("js/%2E/../b.js").as_deref(), Some("/b.js"));
        assert_eq!(url_path_of("../a.js"), None);
        assert_eq!(url_path_of("js/../../a.js"), None);
        assert_eq!(url_path_of("a#b?.html").as_deref(), Some("/a%23b%3F.html"));
        assert_eq!(url_path_of("a%23b.html").as_deref(), Some("/a%23b.html"));

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "content_scripts": [{ "matches": ["<all_urls>"], "js": ["./js//a.js"] }] }"#,
        );
        directory.write("js/a.js", "a");
        let extension = ExtensionRegistry::new(None, "en").load(&directory.path).unwrap();
        assert_eq!(extension.content_scripts[0].js[0].path, "js/a.js");

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "scripts": ["./js/a.js"] } }"#,
        );
        directory.write("js/a.js", "a");
        let extension = registry().load(&directory.path).unwrap();
        assert!(
            extension
                .generated_background_page()
                .unwrap()
                .contains("src=\"/js/a.js\"")
        );

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "page": "page%231.html" },
                 "content_scripts": [{ "matches": ["<all_urls>"], "js": ["a#b.js", "c%23d.js"] }] }"#,
        );
        directory.write("page#1.html", "page");
        directory.write("a#b.js", "a");
        directory.write("c#d.js", "c");
        let extension = registry().load(&directory.path).unwrap();
        let url_path = extension.background_page_url_path().unwrap();
        assert_eq!(url_path, "/page%231.html");
        assert!(extension.read_resource(&url_path, ResourceAccess::All).is_ok());
        assert_eq!(extension.content_scripts[0].js[0].path, "a%23b.js");
        assert_eq!(extension.content_scripts[0].js[1].path, "c%23d.js");
    }

    #[test]
    fn locale_directories_are_found_without_regard_to_case() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "__MSG_extName__", "version": "1", "default_locale": "en",
                 "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        directory.write(
            "_locales/en/messages.json",
            r#"{ "extName": { "message": "English" } }"#,
        );
        directory.write(
            "_locales/zh_cn/messages.json",
            r#"{ "extName": { "message": "Chinese" } }"#,
        );
        let mut registry = ExtensionRegistry::new(None, "zh-CN");
        assert_eq!(registry.load(&directory.path).unwrap().name(), "Chinese");

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "__MSG_extName__", "version": "1", "default_locale": "zh_cn" }"#,
        );
        directory.write(
            "_locales/zh_cn/messages.json",
            r#"{ "extName": { "message": "Chinese" } }"#,
        );
        assert_eq!(registry.load(&directory.path).unwrap().name(), "Chinese");

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "__MSG_extName__", "version": "1", "default_locale": "en-US" }"#,
        );
        directory.write(
            "_locales/en_US/messages.json",
            r#"{ "extName": { "message": "American" } }"#,
        );
        assert_eq!(registry.load(&directory.path).unwrap().name(), "American");
    }

    #[test]
    fn content_scripts_are_kept_only_up_to_a_total_length() {
        let directory = extension_directory(&format!(
            r#"{{ "manifest_version": 2, "name": "T", "version": "1",
                 "content_scripts": [{{ "matches": ["<all_urls>"], "js": [{}] }}] }}"#,
            vec![r#""big.js""#; 256].join(", ")
        ));
        // NB: A sparse file, so that nothing of it is written.
        std::fs::File::create(directory.path.join("big.js"))
            .unwrap()
            .set_len(32 * 1024 * 1024)
            .unwrap();
        assert_eq!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::ContentScriptsTooLarge {
                key: "content_scripts[0].js[8]".to_owned(),
                path: "big.js".to_owned()
            }
        );
    }

    #[test]
    fn the_api_script_of_user_scripts_is_read_with_the_content_scripts() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "user_scripts": { "api_script": "/api.js" } }"#,
        );
        directory.write("api.js", "api");
        let extension = registry().load(&directory.path).unwrap();
        let api_script = extension.user_script_api_script.unwrap();
        assert_eq!(
            (api_script.path.as_str(), api_script.contents.as_str()),
            ("api.js", "api")
        );

        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "user_scripts": { "api_script": "gone.js" } }"#,
        );
        assert!(matches!(
            registry().load(&directory.path).unwrap_err(),
            LoadError::MissingFile { .. }
        ));
    }

    #[test]
    fn content_script_files_may_not_leave_the_directory() {
        let directory = TemporaryDirectory::new("extension-escape");
        directory.write("secret.js", "secret");
        directory.write(
            "extension/manifest.json",
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "content_scripts": [{ "matches": ["<all_urls>"], "js": ["../secret.js"] }] }"#,
        );
        assert!(matches!(
            ExtensionRegistry::new(None, "en")
                .load(&directory.path.join("extension"))
                .unwrap_err(),
            LoadError::MissingFile { .. }
        ));
    }

    #[test]
    fn signed_test_copies_keep_their_supplied_ids() {
        let directory = TemporaryDirectory::new("signed-copies");
        let path = directory.path.join("signed.xpi");
        std::fs::write(&path, include_bytes!("testdata/signed.xpi")).unwrap();
        let mut registry = registry();
        signature::with_test_root(|| {
            for _ in 0..2 {
                let id = new_undeclared_id();
                let copy = registry.load_with(&path, UndeclaredId::Given(&id)).unwrap();
                assert!(copy.signed);
                assert_eq!(copy.id, id);
            }
        });
    }

    #[test]
    fn packed_extensions_load_as_unpacked_ones_do() {
        use super::super::zip_archive::tests::{TestEntry, archive_of};

        let directory = TemporaryDirectory::new("extension-packed");
        let archive = archive_of(&[
            TestEntry::new("manifest.json", MANIFEST.as_bytes(), true),
            TestEntry::new(
                "_locales/en/messages.json",
                br#"{ "extName": { "message": "English" }, "extDescription": { "message": "Text in English" } }"#,
                true,
            ),
            TestEntry::new(
                "_locales/en_US/messages.json",
                br#"{ "extName": { "message": "American" } }"#,
                true,
            ),
            TestEntry::new("js/a.js", b"a", false),
            TestEntry::new("js/b.js", b"b", false),
            TestEntry::new("cs.js", b"content script", true),
            TestEntry::new("cs.css", b"body {}", true),
            TestEntry::new("public/war.txt", b"war", true),
            TestEntry::new("private.txt", b"private", false),
        ]);
        let path = directory.path.join("extension.xpi");
        std::fs::write(&path, archive).unwrap();

        let mut registry_for_package = registry();
        assert_eq!(registry_for_package.load(&path).unwrap_err(), LoadError::Unsigned);
        registry_for_package.allow_unsigned = true;
        assert_eq!(registry_for_package.load(&path).unwrap_err(), LoadError::Unsigned);
        let extension = registry_for_package
            .load_with(&path, UndeclaredId::Given("test@example.com"))
            .unwrap();
        assert_eq!(extension.root, std::fs::canonicalize(&path).unwrap());
        assert_eq!(extension.name(), "American");
        assert_eq!(extension.content_scripts[0].js[0].contents, "content script");
        assert_eq!(extension.content_scripts[0].css[0].contents, "body {}");
        let resource = extension
            .read_resource("/public/war.txt", ResourceAccess::WebAccessibleOnly)
            .unwrap();
        assert_eq!(resource.contents, b"war");
        assert_eq!(resource.relative_path, "public/war.txt");
        assert_eq!(
            extension
                .read_resource("/private.txt", ResourceAccess::All)
                .unwrap()
                .contents,
            b"private"
        );
        for url_path in ["/private.txt", "/PUBLIC/war.txt", "/public/../private.txt", "/public"] {
            assert!(
                extension
                    .read_resource(url_path, ResourceAccess::WebAccessibleOnly)
                    .is_err(),
                "{url_path}"
            );
        }
        assert!(extension.read_resource("/public", ResourceAccess::All).is_err());

        std::fs::write(&path, b"not an archive").unwrap();
        assert!(matches!(
            registry().load(&path).unwrap_err(),
            LoadError::InvalidArchive(_)
        ));

        let mut manifest = TestEntry::new("manifest.json", MANIFEST.as_bytes(), true);
        manifest.crc32 = Some(0);
        std::fs::write(&path, archive_of(&[manifest])).unwrap();
        assert_eq!(
            registry().load(&path).unwrap_err(),
            LoadError::CorruptFile("manifest.json".to_owned())
        );
    }

    #[test]
    fn directories_without_a_valid_manifest_are_load_errors() {
        let directory = TemporaryDirectory::new("extension-empty");
        let mut registry = registry();
        assert_eq!(registry.load(&directory.path).unwrap_err(), LoadError::NoManifest);
        assert!(matches!(
            registry.load(&directory.path.join("missing")).unwrap_err(),
            LoadError::NotFound(_)
        ));
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 4, "name": "T", "version": "1" }"#,
        );
        assert!(matches!(
            registry.load(&directory.path).unwrap_err(),
            LoadError::InvalidManifest(ManifestError { key, .. }) if key == "manifest_version"
        ));
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "default_locale": "en" }"#,
        );
        assert!(matches!(
            registry.load(&directory.path).unwrap_err(),
            LoadError::InvalidManifest(ManifestError { key, .. }) if key == "default_locale"
        ));
    }

    #[test]
    fn a_declared_id_is_checked_wherever_it_is_declared() {
        let mut registry = ExtensionRegistry::new(None, "en-US");
        for (manifest, expected_key) in [
            (
                r#"{ "manifest_version": 2, "name": "T", "version": "1",
                     "applications": { "gecko": { "id": "__MSG_id__" } } }"#,
                "applications.gecko.id",
            ),
            (
                r#"{ "manifest_version": 2, "name": "T", "version": "1",
                     "browser_specific_settings": { "gecko": { "id": "../../escape@example.com" } } }"#,
                "browser_specific_settings.gecko.id",
            ),
        ] {
            let directory = extension_directory(manifest);
            assert!(
                matches!(
                    registry.load(&directory.path).unwrap_err(),
                    LoadError::InvalidManifest(ManifestError { key, .. }) if key == expected_key
                ),
                "{manifest}"
            );
        }
        // NB: As in the manifest, applications counts only without browser_specific_settings.
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_specific_settings": {},
                 "applications": { "gecko": { "id": "not an ID" } } }"#,
        );
        let extension = registry.load(&directory.path).unwrap();
        assert_eq!(extension.manifest.browser_specific_settings.id, None);
        assert!(extension.id.ends_with("@unpacked-extension"));
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "applications": { "gecko": { "id": "ok@example.com" } } }"#,
        );
        assert_eq!(registry.load(&directory.path).unwrap().id, "ok@example.com");
    }

    fn package_of(manifest: &str) -> Vec<u8> {
        use super::super::zip_archive::tests::{TestEntry, archive_of};
        archive_of(&[TestEntry::new("manifest.json", manifest.as_bytes(), true)])
    }

    fn write_package(directory: &TemporaryDirectory, name: &str, manifest: &str) -> PathBuf {
        let path = directory.path.join(name);
        std::fs::write(&path, package_of(manifest)).unwrap();
        path
    }

    const INSTALLED_V1: &str = r#"{ "manifest_version": 2, "name": "Installed", "version": "1",
        "browser_specific_settings": { "gecko": { "id": "installed@example.com" } },
        "permissions": ["storage", "<all_urls>"] }"#;
    const INSTALLED_V2: &str = r#"{ "manifest_version": 2, "name": "Installed", "version": "2",
        "browser_specific_settings": { "gecko": { "id": "installed@example.com" } },
        "permissions": ["storage"] }"#;

    #[test]
    fn a_new_tab_page_must_exist_in_the_package() {
        let directory = extension_directory(
            r#"{ "manifest_version": 3, "name": "Tabs", "version": "1",
                 "chrome_url_overrides": { "newtab": "page.txt" } }"#,
        );
        let mut registry = registry();
        let extension = registry.load(&directory.path).unwrap();
        assert_eq!(registry.new_tab_page(), None);
        registry.did_unload(&extension.id);
        directory.write("page.txt", "Tab");
        let extension = registry.load_again(&extension.id).unwrap();
        assert_eq!(
            registry.new_tab_page().unwrap(),
            format!("{}page.txt", extension.base_url())
        );
        registry.did_unload(&extension.id);
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 3, "name": "Tabs", "version": "2" }"#,
        );
        registry.load_again(&extension.id).unwrap();
        assert_eq!(registry.new_tab_page(), None);
    }

    #[test]
    fn disabling_and_removing_an_installed_new_tab_page_restores_the_next_one() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let mut install = |name, time| {
            let path = write_package(
                &downloads,
                name,
                r#"{ "manifest_version": 2, "name": "Tabs", "version": "1",
                     "chrome_url_overrides": { "newtab": "manifest.json" } }"#,
            );
            let (request, _) = registry.begin_install(&path).unwrap();
            registry.answer_install(request, true, time).unwrap().unwrap().0
        };
        let first = install("first.xpi", 10);
        let second = install("second.xpi", 20);
        let second_url = format!("{}manifest.json", registry.load_installed(&second).unwrap().base_url());
        let first_url = format!("{}manifest.json", registry.load_installed(&first).unwrap().base_url());
        assert_eq!(registry.new_tab_page(), Some(second_url.as_str()));
        assert_eq!(
            registry.set_installed_enabled(&second, false).unwrap(),
            InstalledChange::UnloadNow
        );
        registry.did_unload(&second);
        assert_eq!(registry.new_tab_page(), Some(first_url.as_str()));
        assert_eq!(
            registry.set_installed_enabled(&second, true).unwrap(),
            InstalledChange::LoadNow
        );
        registry.load_installed(&second).unwrap();
        assert_eq!(registry.new_tab_page(), Some(second_url.as_str()));
        assert_eq!(registry.remove_installed(&second).unwrap(), InstalledChange::UnloadNow);
        registry.did_unload(&second);
        registry.remove_installed(&second).unwrap();
        assert_eq!(registry.new_tab_page(), Some(first_url.as_str()));
    }

    #[test]
    fn reloading_an_installed_new_tab_page_keeps_the_choice_between_equal_install_times() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let mut install = |name| {
            let path = write_package(
                &downloads,
                name,
                r#"{ "manifest_version": 2, "name": "Tabs", "version": "1",
                     "chrome_url_overrides": { "newtab": "manifest.json" } }"#,
            );
            let (request, _) = registry.begin_install(&path).unwrap();
            registry.answer_install(request, true, 10).unwrap().unwrap().0
        };
        let ids = [install("first.xpi"), install("second.xpi")];
        for id in &ids {
            registry.load_installed(id).unwrap();
        }
        let chosen = registry.new_tab_page().unwrap().to_owned();
        for id in &ids {
            registry.did_unload(id);
            registry.load_installed(id).unwrap();
            assert_eq!(registry.new_tab_page(), Some(chosen.as_str()));
        }
    }

    // NB: The registry owns the profile, as the browser does that runs with a UI, until it is prepared otherwise.
    fn profile_registry(profile: &TemporaryDirectory) -> ExtensionRegistry {
        let mut registry = ExtensionRegistry::new(Some(&profile.path.join("Extensions/ExtensionUUIDs.json")), "en-US");
        registry.allow_unsigned = true;
        registry.ownership = ProfileOwnership::Owner;
        registry
    }

    // Simulate a profile from before the installer recorded package digests.
    fn legacy_install_without_id(
        profile: &TemporaryDirectory,
        downloads: &TemporaryDirectory,
    ) -> (String, String, PathBuf) {
        let mut registry = profile_registry(profile);
        let source = write_package(
            downloads,
            "old.xpi",
            r#"{"manifest_version":2,"name":"Test","version":"1"}"#,
        );
        let (request, _) = registry.begin_install(&source).unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let loaded = registry.load_installed(&id).unwrap();
        let installed = registry.installed_entry(&id).unwrap();
        let package = registry.installed.package_path(installed).unwrap();
        remove_package_approvals(profile);
        (id, loaded.uuid, package)
    }

    fn remove_package_approvals(profile: &TemporaryDirectory) {
        let list = profile.path.join("Extensions").join(installed::LIST_FILE_NAME);
        let mut data: Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        data["extensions"] = data.as_object_mut().unwrap().remove("extensionsV2").unwrap();
        for entry in data["extensions"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("packageDigest");
            entry.as_object_mut().unwrap().remove("verifiedId");
        }
        std::fs::write(list, data.to_string()).unwrap();
    }

    fn legacy_signed_install(
        profile: &TemporaryDirectory,
        downloads: &TemporaryDirectory,
    ) -> (String, String, PathBuf) {
        let (id, uuid, package) = legacy_install_without_id(profile, downloads);
        std::fs::write(&package, include_bytes!("testdata/signed.xpi")).unwrap();
        (id, uuid, package)
    }

    #[test]
    fn approved_permissions_are_visible_even_when_unsigned_extensions_are_blocked() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(&downloads, "unsigned.xpi", INSTALLED_V1);
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let permissions = registry.installed_permissions(&id).unwrap();
        assert!(!permissions.is_empty());
        registry.allow_unsigned = false;
        assert_eq!(registry.installed_permissions(&id).unwrap(), permissions);
        let mut restarted = profile_registry(&profile);
        restarted.allow_unsigned = false;
        assert_eq!(restarted.installed_permissions(&id).unwrap(), permissions);
        assert!(matches!(
            restarted.load_installed(&id),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
    }

    #[test]
    fn a_non_owner_rechecks_approval_after_a_concurrent_update() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut owner = profile_registry(&profile);
        let (first, _) = owner
            .begin_install(&write_package(&downloads, "one.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = owner.answer_install(first, true, 1).unwrap().unwrap();
        let mut other = profile_registry(&profile);
        other.prepare_installed_for_start(ProfileOwnership::NotOwner);
        let (update, _) = owner
            .begin_install(&write_package(&downloads, "two.xpi", INSTALLED_V2))
            .unwrap();
        owner.answer_install(update, true, 2).unwrap();
        assert_eq!(other.load_installed(&id).unwrap().manifest.version, "2");
        other.did_unload(&id);
        let path = owner
            .installed
            .package_path(owner.installed.find(&id).unwrap())
            .unwrap();
        std::fs::write(path, package_of(INSTALLED_V1)).unwrap();
        let lock = profile
            .path
            .join("Extensions")
            .join(installed::LIST_FILE_NAME)
            .with_extension("json.lock");
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        assert!(matches!(
            other.load_installed(&id),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
        assert_eq!(
            other.installed_load_error(&id),
            Some(LoadError::InvalidSignature.user_message())
        );
    }

    #[test]
    fn failed_reapproval_and_removal_keep_the_load_error() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, _, _) = legacy_install_without_id(&profile, &downloads);
        let mut registry = profile_registry(&profile);
        registry.load_installed(&id).unwrap_err();
        let diagnosis = registry.installed_load_error(&id).unwrap();
        let (request, _) = registry.begin_reapproval(&id).unwrap();
        let lock = profile
            .path
            .join("Extensions")
            .join(installed::LIST_FILE_NAME)
            .with_extension("json.lock");
        std::fs::remove_file(&lock).ok();
        std::fs::create_dir(&lock).unwrap();
        assert!(registry.answer_install(request, true, 2).is_err());
        assert_eq!(registry.installed_load_error(&id), Some(diagnosis));
        assert!(registry.remove_installed(&id).is_err());
        assert_eq!(registry.installed_load_error(&id), Some(diagnosis));
        registry.ownership = ProfileOwnership::NotOwner;
        assert!(registry.remove_installed(&id).is_err());
        assert_eq!(registry.installed_load_error(&id), Some(diagnosis));
        std::fs::remove_dir(lock).unwrap();
        registry.remove_installed(&id).unwrap();
        assert_eq!(registry.installed_load_error(&id), None);
    }

    #[test]
    fn a_matching_signer_does_not_approve_a_legacy_release() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let source = downloads.path.join("signed.xpi");
        std::fs::write(&source, include_bytes!("testdata/signed.xpi")).unwrap();
        signature::with_test_root(|| {
            let mut registry = profile_registry(&profile);
            let (request, _) = registry.begin_install(&source).unwrap();
            let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
            assert_eq!(id, "test@example.com");
            let uuid = registry.load_installed(&id).unwrap().uuid;
            registry.did_deliver_install_event(&id).unwrap();
            remove_package_approvals(&profile);
            let mut restarted = profile_registry(&profile);
            assert!(matches!(
                restarted.load_installed(&id),
                Err(InstallError::Load(LoadError::NeedsApproval { signer: Some(_) }))
            ));
            restarted.set_allow_unsigned(false);
            assert!(restarted.installed_load_error(&id).unwrap().contains("Review"));
            let (request, prompt) = restarted.begin_install(&source).unwrap();
            assert_eq!(prompt.id, id);
            restarted.answer_install(request, true, 2).unwrap();
            let mut approved = profile_registry(&profile);
            let loaded = approved.load_installed(&id).unwrap();
            assert_eq!(loaded.uuid, uuid);
            assert!(!loaded.is_new_to_profile && loaded.previous_version.is_none());
            assert!(approved.installed_entry(&id).unwrap().package_digest.is_some());
        });
    }

    #[test]
    fn an_unsigned_copy_requires_explicit_review_to_recover_a_legacy_generated_id() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, uuid, package) = legacy_install_without_id(&profile, &downloads);
        let mut registry = profile_registry(&profile);
        let storage = registry.storage_directory(&uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "saved").unwrap();
        let source = downloads.path.join("copy.xpi");
        std::fs::copy(&package, &source).unwrap();
        registry.allow_unsigned = false;
        assert!(matches!(
            registry.begin_install(&source),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        assert!(matches!(
            registry.load_installed(&id),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        registry.set_allow_unsigned(true);
        assert_eq!(
            registry.installed_load_error(&id),
            Some(LoadError::NeedsApproval { signer: None }.user_message())
        );
        assert!(matches!(
            registry.load_installed(&id),
            Err(InstallError::Load(LoadError::NeedsApproval { signer: None }))
        ));
        registry.set_allow_unsigned(false);
        assert!(
            registry
                .installed_load_error(&id)
                .unwrap()
                .contains("Advanced settings")
        );
        registry.set_allow_unsigned(true);
        assert!(registry.installed_load_error(&id).unwrap().contains("Review"));
        let other = write_package(
            &downloads,
            "other.xpi",
            r#"{"manifest_version":2, "name":"Test","version":"1"}"#,
        );
        let (request, prompt) = registry.begin_install(&other).unwrap();
        assert_ne!(prompt.id, id);
        registry.answer_install(request, false, 2).unwrap();

        assert!(matches!(
            registry.begin_install(&source),
            Err(InstallError::ReviewExisting)
        ));
        let (request, prompt) = registry.begin_reapproval(&id).unwrap();
        assert!(!prompt.signed);
        assert_eq!(prompt.id, id);
        assert!(prompt.installed_version.is_some());
        registry.answer_install(request, false, 3).unwrap();
        assert!(registry.installed_entry(&id).unwrap().package_digest.is_none());
        let (request, _) = registry.begin_reapproval(&id).unwrap();
        registry.answer_install(request, true, 4).unwrap();
        let mut restarted = profile_registry(&profile);
        assert_eq!(restarted.installed().len(), 1);
        assert_eq!(restarted.load_installed(&id).unwrap().uuid, uuid);
        assert_eq!(std::fs::read_to_string(storage.join("local.json")).unwrap(), "saved");
        let (_, prompt) = restarted.begin_install(&source).unwrap();
        assert_ne!(prompt.id, id);
    }

    #[test]
    fn reapproving_a_signed_package_keeps_its_generated_id_and_storage() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, uuid, package) = legacy_signed_install(&profile, &downloads);
        let mut registry = profile_registry(&profile);
        registry.set_allow_unsigned(false);
        let storage = registry.storage_directory(&uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "saved").unwrap();
        let source = downloads.path.join("signed.xpi");
        std::fs::copy(&package, &source).unwrap();
        assert!(matches!(
            registry.begin_install(&source),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));

        signature::with_test_root(|| {
            assert!(matches!(
                registry.load_installed(&id),
                Err(InstallError::Load(LoadError::NeedsApproval { signer: Some(_) }))
            ));
            assert!(matches!(
                registry.begin_install(&source),
                Err(InstallError::ReviewExisting)
            ));
            let (request, prompt) = registry.begin_reapproval(&id).unwrap();
            assert!(prompt.signed);
            assert_eq!(prompt.id, id);
            assert!(prompt.text().notice.contains("data"));
            assert_eq!(prompt.installed_version.as_deref(), Some("1"));
            registry.answer_install(request, false, 2).unwrap();
            assert!(registry.installed_entry(&id).unwrap().verified_id.is_none());
            let (request, _) = registry.begin_reapproval(&id).unwrap();
            let (updated, _) = registry.answer_install(request, true, 3).unwrap().unwrap();
            assert_eq!(updated, id);
            let mut restarted = profile_registry(&profile);
            restarted.set_allow_unsigned(false);
            assert_eq!(restarted.installed().len(), 1);
            assert_eq!(
                restarted.installed_entry(&id).unwrap().verified_id.as_deref(),
                Some("test@example.com")
            );
            let loaded = restarted.load_installed(&id).unwrap();
            assert_eq!(loaded.uuid, uuid);
            assert_eq!(
                std::fs::read_to_string(restarted.storage_directory(&loaded.uuid).unwrap().join("local.json")).unwrap(),
                "saved"
            );
            let (request, prompt) = restarted.begin_install(&source).unwrap();
            assert_eq!(prompt.id, id);
            restarted.answer_install(request, false, 4).unwrap();
            let digest = restarted.installed_entry(&id).unwrap().package_digest.as_deref();
            assert!(matches!(
                ExtensionInput::open(
                    &package,
                    UndeclaredId::Installed {
                        id: &id,
                        digest,
                        verified_id: Some("other@example.com"),
                        allow_unsigned: true
                    }
                ),
                Err(LoadError::InvalidSignature)
            ));
        });
    }

    #[test]
    fn a_migrated_signer_id_cannot_be_claimed_by_an_unsigned_install() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, uuid, package) = legacy_signed_install(&profile, &downloads);
        let unsigned = write_package(
            &downloads,
            "unsigned.xpi",
            r#"{"manifest_version":2,"name":"Other","version":"1",
                "browser_specific_settings":{"gecko":{"id":"test@example.com"}}}"#,
        );
        signature::with_test_root(|| {
            let mut registry = profile_registry(&profile);
            let (pending, _) = registry.begin_install(&unsigned).unwrap();
            registry.load_installed(&id).unwrap_err();
            let (approval, _) = registry.begin_reapproval(&id).unwrap();
            registry.answer_install(approval, true, 2).unwrap();
            assert!(matches!(
                registry.answer_install(pending, true, 3),
                Err(InstallError::Changed(_))
            ));

            let mut restarted = profile_registry(&profile);
            assert!(matches!(
                restarted.begin_install(&unsigned),
                Err(InstallError::MultipleCopies)
            ));
            assert!(restarted.pending_installs.is_empty());
            assert_eq!(restarted.installed().len(), 1);
            let (update, prompt) = restarted.begin_install(&package).unwrap();
            assert_eq!(prompt.id, id);
            restarted.answer_install(update, true, 4).unwrap();
            assert_eq!(restarted.load_installed(&id).unwrap().uuid, uuid);
        });
    }

    #[test]
    fn a_changed_package_is_rejected_even_when_unsigned_extensions_are_blocked() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "old.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let path = registry
            .installed
            .package_path(registry.installed_entry(&id).unwrap())
            .unwrap();
        std::fs::write(path, package_of(INSTALLED_V2)).unwrap();

        let mut restarted = profile_registry(&profile);
        restarted.allow_unsigned = false;
        assert!(matches!(
            restarted.load_installed(&id),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
        restarted.set_allow_unsigned(true);
        assert_eq!(
            restarted.installed_load_error(&id),
            Some(LoadError::InvalidSignature.user_message())
        );
    }

    #[test]
    fn reapproval_never_guesses_between_copies_with_the_same_signer() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (first, _, package) = legacy_signed_install(&profile, &downloads);
        let (second, uuid, _) = legacy_signed_install(&profile, &downloads);
        let mut registry = profile_registry(&profile);
        signature::with_test_root(|| {
            assert!(matches!(
                registry.begin_install(&package),
                Err(InstallError::ReviewExisting)
            ));
            registry.load_installed(&first).unwrap_err();
            registry.load_installed(&second).unwrap_err();
            let (request, prompt) = registry.begin_reapproval(&second).unwrap();
            assert!(prompt.is_reapproval);
            assert_eq!(prompt.id, second);
            registry.answer_install(request, true, 2).unwrap();
            assert_eq!(registry.load_installed(&second).unwrap().uuid, uuid);
            assert!(registry.begin_reapproval(&second).is_err());
            assert!(!registry.can_review(&first));
            assert!(registry.installed_load_error(&first).unwrap().contains("Another copy"));
            assert!(registry.begin_reapproval(&first).is_err());
            let (_, update) = registry.begin_install(&package).unwrap();
            assert_eq!(update.id, second);
            assert_eq!(registry.installed().len(), 2);
            registry.did_unload(&second);
            registry.remove_installed(&second).unwrap();
            assert!(registry.can_review(&first));
        });
    }

    #[test]
    fn an_open_review_cannot_enable_a_disabled_copy() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, _, _) = legacy_install_without_id(&profile, &downloads);
        let mut registry = profile_registry(&profile);
        registry.load_installed(&id).unwrap_err();
        let (request, _) = registry.begin_reapproval(&id).unwrap();
        let mut other = profile_registry(&profile);
        other.set_installed_enabled(&id, false).unwrap();
        assert!(registry.answer_install(request, true, 2).is_err());
        let restarted = profile_registry(&profile);
        let entry = restarted.installed_entry(&id).unwrap();
        assert!(!entry.enabled);
        assert!(entry.package_digest.is_none());
    }

    #[test]
    fn an_unsigned_package_cannot_replace_a_signed_install() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let source = downloads.path.join("signed.xpi");
        std::fs::write(&source, include_bytes!("testdata/signed.xpi")).unwrap();
        let unsigned = write_package(
            &downloads,
            "other.xpi",
            r#"{"manifest_version":2,"name":"Other","version":"2",
                "browser_specific_settings":{"gecko":{"id":"test@example.com"}}}"#,
        );
        signature::with_test_root(|| {
            let mut registry = profile_registry(&profile);
            let (request, _) = registry.begin_install(&source).unwrap();
            let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
            let mut restarted = profile_registry(&profile);
            assert!(restarted.begin_install(&unsigned).is_err());
            assert!(restarted.load_installed(&id).unwrap().signed);
            assert!(restarted.begin_install(&source).unwrap().1.signed);
            restarted.did_unload(&id);
            restarted.installed.mark_removed(&id).unwrap();
            let mut pending = profile_registry(&profile);
            assert!(matches!(
                pending.begin_install(&unsigned),
                Err(InstallError::MultipleCopies)
            ));
            pending.prepare_installed_for_start(ProfileOwnership::Owner);
            assert!(pending.begin_install(&unsigned).is_ok());
        });
    }

    #[test]
    fn identical_unsigned_copies_can_be_reviewed_independently() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (first, first_uuid, _) = legacy_install_without_id(&profile, &downloads);
        let mut second_install = profile_registry(&profile);
        let other = write_package(
            &downloads,
            "other.xpi",
            r#"{"manifest_version":2,"name":"Other","version":"1"}"#,
        );
        let (request, _) = second_install.begin_install(&other).unwrap();
        let (second, _) = second_install.answer_install(request, true, 2).unwrap().unwrap();
        let second_uuid = second_install.load_installed(&second).unwrap().uuid;
        let path = |id| {
            second_install
                .installed
                .package_path(second_install.installed.find(id).unwrap())
                .unwrap()
        };
        std::fs::copy(path(&first), path(&second)).unwrap();
        remove_package_approvals(&profile);
        let mut registry = profile_registry(&profile);
        for (id, uuid) in [(first, first_uuid), (second, second_uuid)] {
            registry.set_allow_unsigned(false);
            registry.load_installed(&id).unwrap_err();
            assert!(registry.begin_reapproval(&id).is_err());
            registry.set_allow_unsigned(true);
            let (request, prompt) = registry.begin_reapproval(&id).unwrap();
            assert_eq!(prompt.id, id);
            assert!(
                prompt
                    .text()
                    .version_line
                    .contains(id.strip_suffix(manifest::UNDECLARED_ID_SUFFIX).unwrap())
            );
            assert!(!prompt.signed);
            registry.answer_install(request, true, 3).unwrap();
            assert_eq!(registry.load_installed(&id).unwrap().uuid, uuid);
        }
    }

    #[test]
    fn unsigned_packages_need_opt_in_and_approval_for_the_exact_bytes() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let package = write_package(&downloads, "unsigned.xpi", INSTALLED_V1);
        let mut registry = ExtensionRegistry::new(Some(&profile.path.join("Extensions/ExtensionUUIDs.json")), "en-US");
        registry.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(matches!(
            registry.begin_install(&package),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        registry.allow_unsigned = true;
        let (request, prompt) = registry.begin_install(&package).unwrap();
        assert!(!prompt.signed);
        assert!(prompt.text().notice.contains("unsigned"));
        registry.allow_unsigned = false;
        assert!(matches!(
            registry.answer_install(request, true, 1),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        registry.allow_unsigned = true;
        let (request, _) = registry.begin_install(&package).unwrap();
        std::fs::write(
            &registry.pending_installs[&request].staged_package,
            package_of(INSTALLED_V2),
        )
        .unwrap();
        assert!(matches!(
            registry.answer_install(request, true, 2),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
        assert!(registry.installed().is_empty());

        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 3).unwrap().unwrap();
        let (update, prompt) = registry.begin_install(&package).unwrap();
        assert!(!prompt.signed);
        assert!(prompt.text().notice.contains("data"));
        registry.answer_install(update, false, 4).unwrap();
        let mut restarted = profile_registry(&profile);
        restarted.allow_unsigned = false;
        assert!(matches!(
            restarted.load_installed(&id),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        assert!(
            restarted
                .installed_load_error(&id)
                .unwrap()
                .contains("Advanced settings")
        );
        restarted.set_allow_unsigned(true);
        assert!(restarted.installed_load_error(&id).unwrap().contains("restart"));
        restarted.set_allow_unsigned(false);
        assert!(
            restarted
                .installed_load_error(&id)
                .unwrap()
                .contains("Advanced settings")
        );
        restarted.set_allow_unsigned(true);
        restarted.load_installed(&id).unwrap();
        assert_eq!(restarted.installed_load_error(&id), None);
        restarted.did_unload(&id);
        let entry = restarted.installed_entry(&id).unwrap();
        let path = restarted.installed.package_path(entry).unwrap();
        assert!(matches!(
            Extension::load(
                &path,
                &mut ExtensionUuids::load(None).unwrap(),
                "en-US",
                UndeclaredId::Installed {
                    id: &id,
                    verified_id: None,
                    digest: None,
                    allow_unsigned: true
                },
                None
            ),
            Err(LoadError::NeedsApproval { signer: None })
        ));
        std::fs::write(path, package_of(INSTALLED_V2)).unwrap();
        assert!(matches!(
            restarted.load_installed(&id),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
    }

    #[test]
    fn blocking_unsigned_extensions_disables_them_until_the_user_enables_them() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(&downloads, "unsigned.xpi", INSTALLED_V1);
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        registry.load_installed(&id).unwrap();
        assert!(registry.disable_blocked_unsigned().is_empty());
        assert!(registry.installed_entry(&id).unwrap().enabled);

        registry.set_allow_unsigned(false);
        assert_eq!(registry.disable_blocked_unsigned(), [id.clone()]);
        registry.did_unload(&id);
        assert!(!registry.installed_entry(&id).unwrap().enabled);

        registry.set_allow_unsigned(true);
        assert!(registry.disable_blocked_unsigned().is_empty());
        assert!(!registry.installed_entry(&id).unwrap().enabled);

        registry.set_allow_unsigned(false);
        let blocked = Err(InstallError::Load(LoadError::Unsigned));
        assert_eq!(registry.set_installed_enabled(&id, true), blocked);
        assert!(!registry.installed_entry(&id).unwrap().enabled);

        remove_package_approvals(&profile);
        let mut restarted = profile_registry(&profile);
        restarted.set_allow_unsigned(false);
        assert_eq!(restarted.set_installed_enabled(&id, true), blocked);
        assert!(!restarted.installed_entry(&id).unwrap().enabled);

        registry.set_allow_unsigned(true);
        assert_eq!(registry.set_installed_enabled(&id, true), Ok(InstalledChange::LoadNow));

        let mut restarted = profile_registry(&profile);
        restarted.set_allow_unsigned(false);
        let (ids, _) = restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(ids.is_empty());
        assert!(!restarted.installed_entry(&id).unwrap().enabled);
    }

    #[test]
    fn the_unsigned_policy_applies_to_what_another_browser_installed_meanwhile() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut owner = profile_registry(&profile);
        let (request, _) = owner
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = owner.answer_install(request, true, 1).unwrap().unwrap();
        let other = || {
            let mut other = profile_registry(&profile);
            other.prepare_installed_for_start(ProfileOwnership::NotOwner);
            other.load_installed(&id).unwrap();
            other
        };
        let (mut for_unsigned, mut for_signed) = (other(), other());
        let (request, _) = owner
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        owner.answer_install(request, true, 2).unwrap();

        for_unsigned.set_allow_unsigned(false);
        assert_eq!(for_unsigned.disable_blocked_unsigned(), [id.clone()]);
        let entry = for_unsigned.installed_entry(&id).unwrap();
        assert_eq!((entry.version.as_str(), entry.enabled), ("2", false));

        // Make the update a signed one, which only the list tells.
        let list = profile.path.join("Extensions").join(installed::LIST_FILE_NAME);
        let mut data: Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        data["extensionsV2"][0]["verifiedId"] = id.clone().into();
        data["extensionsV2"][0]["enabled"] = true.into();
        std::fs::write(&list, data.to_string()).unwrap();
        for_signed.set_allow_unsigned(false);
        assert_eq!(for_signed.disable_blocked_unsigned(), [id.clone()]);
        assert!(for_signed.installed_entry(&id).unwrap().enabled);
        assert!(for_unsigned.set_installed_enabled(&id, true).is_ok());
    }

    #[test]
    fn unsigned_opt_in_does_not_allow_untrusted_signatures() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let package = downloads.path.join("untrusted.xpi");
        std::fs::write(&package, include_bytes!("testdata/signed.xpi")).unwrap();
        let mut registry = profile_registry(&profile);
        assert!(matches!(
            registry.begin_install(&package),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
        assert!(registry.pending_installs.is_empty());
    }

    #[test]
    fn nothing_is_installed_until_the_user_accepts() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let package = write_package(&downloads, "installed.xpi", INSTALLED_V1);
        let mut registry = profile_registry(&profile);

        let (request, prompt) = registry.begin_install(&package).unwrap();
        assert_eq!(prompt.id, "installed@example.com");
        assert_eq!(prompt.name, "Installed");
        assert_eq!(prompt.groups.last().unwrap().lines, ["Save its own data"]);
        assert!(prompt.all_websites);
        assert!(registry.installed().is_empty());
        assert!(!profile.path.join("Extensions/ExtensionUUIDs.json").exists());

        assert_eq!(registry.answer_install(request, false, 1).unwrap(), None);
        assert_eq!(registry.answer_install(request, true, 1).unwrap(), None);
        assert!(registry.installed().is_empty());
        let packages = profile.path.join("Extensions").join(installed::PACKAGES_DIRECTORY_NAME);
        assert_eq!(std::fs::read_dir(packages).unwrap().count(), 0);
    }

    #[test]
    fn an_installed_extension_loads_and_an_update_keeps_its_uuid_and_storage() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);

        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, change) = registry.answer_install(request, true, 10).unwrap().unwrap();
        assert_eq!(change, InstalledChange::LoadNow);
        let extension = registry.load_installed(&id).unwrap();
        assert_eq!(extension.manifest.version, "1");
        let storage = registry.storage_directory(&extension.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "{}").unwrap();

        // An update of a loaded extension runs once the browser loads it again, which it does at once.
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(prompt.installed_version.as_deref(), Some("1"));
        assert!(!prompt.all_websites);
        // NB: The update asks for nothing that the installed version did not have.
        assert!(prompt.groups.is_empty());
        assert_eq!(prompt.kept_groups.len(), 1);
        assert_eq!(prompt.kept_groups[0].lines, ["Save its own data"]);
        assert_eq!(
            registry.answer_install(request, true, 20).unwrap().unwrap().1,
            InstalledChange::ReloadNow
        );
        assert_eq!(registry.installed_permissions(&id).unwrap(), prompt.kept_groups);
        registry.did_unload(&id);
        let reloaded = registry.load_installed(&id).unwrap();
        assert_eq!(reloaded.manifest.version, "2");
        assert_eq!(reloaded.uuid, extension.uuid);
        assert!(!registry.installed()[0].is_update_pending);

        let mut restarted = profile_registry(&profile);
        assert!(restarted.take_installed_warnings().is_empty());
        let (ids, warnings) = restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(warnings.is_empty());
        assert_eq!(ids, ["installed@example.com"]);
        let updated = restarted.load_installed(&ids[0]).unwrap();
        assert_eq!(updated.manifest.version, "2");
        assert_eq!(updated.uuid, extension.uuid);
        assert!(storage.join("local.json").exists());
    }

    #[test]
    fn legacy_review_requires_fresh_optional_grants() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let source = write_package(
            &downloads,
            "optional.xpi",
            r#"{"manifest_version":2,"name":"Optional","version":"1",
            "optional_permissions":["cookies","https://*.example.org/*"]}"#,
        );
        let (request, _) = registry.begin_install(&source).unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let grant = Permissions {
            api: vec!["cookies".to_owned()],
            hosts: vec!["https://a.example.org/*".to_owned()],
            ..Permissions::default()
        };
        registry
            .installed
            .set_granted_permissions(&id, &grant, 2, None)
            .unwrap();
        remove_package_approvals(&profile);
        let mut owner = profile_registry(&profile);
        let mut reader = profile_registry(&profile);
        reader.prepare_installed_for_start(ProfileOwnership::NotOwner);
        assert!(reader.load_installed(&id).is_err());
        owner.load_installed(&id).unwrap_err();
        let (request, prompt) = owner.begin_reapproval(&id).unwrap();
        assert!(prompt.groups.is_empty());
        assert_eq!(owner.installed.find(&id).unwrap().granted_permissions, grant);
        owner.answer_install(request, true, 2).unwrap();
        let loaded = reader.load_installed(&id).unwrap();
        assert_eq!(loaded.granted_optional_permissions, Permissions::default());
        assert_eq!(reader.installed_load_error(&id), None);
    }

    #[test]
    fn user_scripts_revocation_survives_a_write_from_another_browser() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(
            &downloads,
            "optional.xpi",
            r#"{"manifest_version":3,"name":"Optional","version":"1",
                "browser_specific_settings":{"gecko":{"id":"optional@example.com"}},
                "optional_permissions":["userScripts","storage"]}"#,
        );
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();
        let mut owner = registry.load_installed(&id).unwrap();
        let scripts = Permissions {
            api: vec!["userScripts".to_owned()],
            ..Permissions::default()
        };
        registry.change_granted_permissions(&mut owner, &scripts, true).unwrap();

        let mut other = profile_registry(&profile);
        other.prepare_installed_for_start(ProfileOwnership::NotOwner);
        let mut loaded = other.load_installed(&id).unwrap();
        assert!(loaded.manifest.permissions.has("userScripts"));
        registry
            .change_granted_permissions(&mut owner, &scripts, false)
            .unwrap();
        let storage = Permissions {
            api: vec!["storage".to_owned()],
            ..Permissions::default()
        };
        other.change_granted_permissions(&mut loaded, &storage, true).unwrap();
        let mut restarted = profile_registry(&profile);
        let restored = restarted.load_installed(&id).unwrap();
        assert!(restored.manifest.permissions.has("storage"));
        assert!(!restored.manifest.permissions.has("userScripts"));
    }

    #[test]
    fn allowing_user_scripts_keeps_a_grant_from_another_browser() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(
            &downloads,
            "optional.xpi",
            r#"{"manifest_version":3,"name":"Optional","version":"1",
                "browser_specific_settings":{"gecko":{"id":"optional@example.com"}},
                "optional_permissions":["userScripts","storage"]}"#,
        );
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();

        let mut other = profile_registry(&profile);
        let mut loaded = other.load_installed(&id).unwrap();
        let storage = Permissions {
            api: vec!["storage".to_owned()],
            ..Permissions::default()
        };
        other.change_granted_permissions(&mut loaded, &storage, true).unwrap();
        for allowed in [true, false] {
            registry.store_user_scripts_allowed(&id, allowed).unwrap();
            let restored = profile_registry(&profile).load_installed(&id).unwrap();
            assert!(restored.manifest.permissions.has("storage"));
            assert_eq!(restored.manifest.permissions.has("userScripts"), allowed);
        }
    }

    #[test]
    fn user_scripts_can_be_disallowed_after_another_browser_allowed_them() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(
            &downloads,
            "optional.xpi",
            r#"{"manifest_version":3,"name":"Optional","version":"1",
                "browser_specific_settings":{"gecko":{"id":"optional@example.com"}},
                "optional_permissions":["userScripts","storage"]}"#,
        );
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();
        let mut loaded = registry.load_installed(&id).unwrap();
        let mut other = profile_registry(&profile);
        other.store_user_scripts_allowed(&id, true).unwrap();
        let storage = Permissions {
            api: vec!["storage".to_owned()],
            ..Permissions::default()
        };
        registry
            .change_granted_permissions(&mut loaded, &storage, true)
            .unwrap();
        assert!(!loaded.manifest.permissions.has("userScripts"));
        registry.store_user_scripts_allowed(&id, false).unwrap();
        let restored = profile_registry(&profile).load_installed(&id).unwrap();
        assert!(restored.manifest.permissions.has("storage"));
        assert!(!restored.manifest.permissions.has("userScripts"));
    }

    #[test]
    fn updates_of_a_disabled_extension_forget_its_registered_scripts() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let install = |registry: &mut ExtensionRegistry, version: &str| {
            let package = write_package(
                &downloads,
                &format!("scripts-{version}.xpi"),
                &format!(
                    r#"{{"manifest_version":3,"name":"Scripts","version":"{version}",
                        "browser_specific_settings":{{"gecko":{{"id":"scripts@example.com"}}}},
                        "optional_permissions":["userScripts"]}}"#
                ),
            );
            let (request, _) = registry.begin_install(&package).unwrap();
            registry.answer_install(request, true, 10).unwrap().unwrap().0
        };
        let id = install(&mut registry, "1");
        let uuid = registry.installed_entry(&id).unwrap().uuid.clone();
        registry.set_installed_enabled(&id, false).unwrap();
        let directory = registry.storage_directory(&uuid).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        let files = ["user-scripts.json", "registered-content-scripts.json"].map(|name| directory.join(name));
        for file in &files {
            std::fs::write(file, r#"{"version":"1","scripts":[{"id":"kept"}]}"#).unwrap();
        }
        install(&mut registry, "2");
        install(&mut registry, "1");
        for file in &files {
            let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            assert_eq!(
                saved,
                serde_json::json!({"version":"1","scripts":[]}),
                "{}",
                file.display()
            );
        }
    }

    #[test]
    fn user_scripts_grant_requires_the_warning_across_restarts() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(
            &downloads,
            "optional.xpi",
            r#"{"manifest_version":3,"name":"Optional","version":"1",
                "browser_specific_settings":{"gecko":{"id":"optional@example.com"}},
                "optional_permissions":["userScripts","storage"]}"#,
        );
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();
        drop(registry);

        let list = profile.path.join("Extensions").join(installed::LIST_FILE_NAME);
        let mut data: Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        data["extensionsV2"][0]["grantedPermissions"] = serde_json::json!({
            "permissions": ["storage", "userScripts"], "origins": []
        });
        std::fs::write(&list, data.to_string()).unwrap();

        let scripts = Permissions {
            api: vec!["userScripts".to_owned()],
            ..Permissions::default()
        };
        for restart in 1..=4 {
            let mut registry = profile_registry(&profile);
            let mut extension = registry.load_installed(&id).unwrap();
            assert!(extension.manifest.permissions.has("storage"));
            assert_eq!(extension.manifest.permissions.has("userScripts"), restart == 3);
            if restart == 2 || restart == 3 {
                assert_eq!(
                    registry.change_granted_permissions(&mut extension, &scripts, restart == 2),
                    Ok(scripts.clone())
                );
            }
        }
    }

    #[test]
    fn granted_optional_permissions_are_kept_across_a_restart_while_the_manifest_names_them() {
        const OPTIONAL_V1: &str = r#"{ "manifest_version": 2, "name": "Optional", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "optional@example.com", "data_collection_permissions": {
                "required": ["locationInfo"], "optional": ["searchTerms"] } } },
            "permissions": ["storage"], "optional_permissions": ["cookies", "https://*.example.org/*"] }"#;
        const OPTIONAL_V2: &str = r#"{ "manifest_version": 2, "name": "Optional", "version": "2",
            "browser_specific_settings": { "gecko": { "id": "optional@example.com" } },
            "permissions": ["storage"], "optional_permissions": ["cookies"] }"#;
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", OPTIONAL_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();
        let mut extension = registry.load_installed(&id).unwrap();
        let grant = Permissions {
            api: vec!["cookies".to_owned()],
            hosts: vec!["https://a.example.org/*".to_owned()],
            data_collection: vec!["searchTerms".to_owned()],
        };
        registry
            .change_granted_permissions(&mut extension, &grant, true)
            .unwrap();
        assert_eq!(extension.manifest.permissions.api, ["storage", "cookies"]);
        assert_eq!(extension.manifest.permissions.hosts, ["https://a.example.org/*"]);
        assert_eq!(
            extension.manifest.permissions.data_collection,
            ["locationInfo", "searchTerms"]
        );

        let mut restarted = profile_registry(&profile);
        let mut extension = restarted.load_installed(&id).unwrap();
        assert_eq!(extension.granted_optional_permissions, grant);
        assert_eq!(extension.manifest.permissions.hosts, ["https://a.example.org/*"]);
        let cookies = Permissions {
            api: vec!["cookies".to_owned()],
            ..Permissions::default()
        };
        // NB: A change that cannot be kept changes nothing, and the same call works once the list can be written.
        restarted.installed.fail_list_writes = true;
        assert!(
            restarted
                .change_granted_permissions(&mut extension, &cookies, false)
                .is_err()
        );
        restarted.installed.fail_list_writes = false;
        assert_eq!(extension.granted_optional_permissions, grant);
        assert_eq!(extension.manifest.permissions.api, ["storage", "cookies"]);
        assert_eq!(
            restarted.change_granted_permissions(&mut extension, &cookies, false),
            Ok(cookies.clone())
        );
        assert_eq!(extension.manifest.permissions.api, ["storage"]);
        assert_eq!(
            restarted.change_granted_permissions(&mut extension, &cookies, false),
            Ok(Permissions::default())
        );
        // NB: What changed is only what the extension did not have.
        assert_eq!(
            restarted.change_granted_permissions(&mut extension, &grant, true),
            Ok(cookies.clone())
        );
        // NB: A grant over the limit is refused as a whole.
        let many = Permissions {
            api: Vec::new(),
            hosts: (0..permissions::MAX_GRANTED)
                .map(|index| format!("https://a{index}.example.org/*"))
                .collect(),
            ..Permissions::default()
        };
        assert!(
            restarted
                .change_granted_permissions(&mut extension, &many, true)
                .is_err()
        );
        assert_eq!(extension.granted_optional_permissions, grant);
        restarted
            .change_granted_permissions(&mut extension, &grant, false)
            .unwrap();
        restarted
            .change_granted_permissions(&mut extension, &cookies, true)
            .unwrap();
        restarted.did_unload(&id);

        // NB: An update keeps what it still names as optional, and the list forgets the rest.
        let (request, _) = restarted
            .begin_install(&write_package(&downloads, "v2.xpi", OPTIONAL_V2))
            .unwrap();
        restarted.answer_install(request, true, 20).unwrap();
        let updated = restarted.load_installed(&id).unwrap();
        assert_eq!(updated.granted_optional_permissions, cookies);
        assert_eq!(restarted.installed_entry(&id).unwrap().granted_permissions, cookies);
    }

    #[test]
    fn an_extension_loads_again_from_where_it_loaded_with_its_changes() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "Test", "version": "1",
                "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        let mut registry = registry();
        let first = registry.load(&directory.path).unwrap();
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 3, "name": "Test", "version": "2",
                "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        assert!(registry.load_again(&first.id).is_err());
        registry.did_unload(&first.id);
        let again = registry.load_again(&first.id).unwrap();
        assert_eq!(again.manifest.version, "2");
        assert_eq!(again.uuid, first.uuid);

        // A manifest that declares another ID now names another extension, which does not stay loaded.
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 2, "name": "Test", "version": "3",
                "browser_specific_settings": { "gecko": { "id": "other@example.com" } } }"#,
        );
        registry.did_unload(&first.id);
        assert!(registry.load_again(&first.id).is_err());
        assert!(registry.loaded_versions.is_empty());
        assert!(registry.load_again("never@example.com").is_err());
        // NB: Nothing was kept for the other ID, so the directory is new as that extension.
        assert!(!registry.load_sources.contains_key("other@example.com"));
        assert!(registry.load(&directory.path).unwrap().is_new_to_profile);
    }

    #[test]
    fn a_session_grant_that_a_new_manifest_leaves_out_is_forgotten() {
        const WITH_COOKIES: &str = r#"{ "manifest_version": 2, "name": "Test", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "test@example.com" } }, "optional_permissions": ["cookies"] }"#;
        let directory = extension_directory(WITH_COOKIES);
        let mut registry = registry();
        let mut extension = registry.load(&directory.path).unwrap();
        let cookies = Permissions {
            api: vec!["cookies".to_owned()],
            ..Permissions::default()
        };
        registry
            .change_granted_permissions(&mut extension, &cookies, true)
            .unwrap();
        directory.write(
            "manifest.json",
            r#"{ "manifest_version": 2, "name": "Test", "version": "1",
                "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        registry.did_unload(&extension.id);
        assert_eq!(
            registry.load_again(&extension.id).unwrap().granted_optional_permissions,
            Permissions::default()
        );
        directory.write("manifest.json", WITH_COOKIES);
        registry.did_unload(&extension.id);
        assert_eq!(
            registry.load_again(&extension.id).unwrap().granted_optional_permissions,
            Permissions::default()
        );
    }

    #[test]
    fn an_extension_that_loads_again_is_not_new_to_the_profile() {
        let directory = extension_directory(
            r#"{ "manifest_version": 2, "name": "Test", "version": "1",
                "browser_specific_settings": { "gecko": { "id": "test@example.com" } } }"#,
        );
        let mut registry = registry();
        // NB: A pinned UUID is never bound, as is one that could not be kept.
        registry.pin_uuid("test@example.com", UUID).unwrap();
        let first = registry.load(&directory.path).unwrap();
        assert!(first.is_new_to_profile);
        registry.did_unload(&first.id);
        let again = registry.load_again(&first.id).unwrap();
        assert!(!again.is_new_to_profile);
        assert!(again.previous_version.is_none());

        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        registry.prepare_installed_for_start(ProfileOwnership::Owner);
        registry.pin_uuid("installed@example.com", UUID).unwrap();
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        assert!(registry.load_installed(&id).unwrap().is_new_to_profile);
        registry.did_deliver_install_event(&id).unwrap();
        registry.did_unload(&id);
        let again = registry.load_again(&id).unwrap();
        assert!(!again.is_new_to_profile);
        assert!(again.previous_version.is_none());
    }

    #[test]
    fn an_extension_in_a_directory_whose_version_changed_is_updated() {
        let manifest = |version: &str| {
            format!(
                r#"{{ "manifest_version": 2, "name": "Test", "version": "{version}",
                    "browser_specific_settings": {{ "gecko": {{ "id": "developed@example.com" }} }} }}"#
            )
        };
        let directory = extension_directory(&manifest("1"));
        let profile = TemporaryDirectory::new("profile");
        let mut registry = profile_registry(&profile);
        let first = registry.load(&directory.path).unwrap();
        assert!(first.is_new_to_profile && first.previous_version.is_none());
        registry.did_deliver_install_event(&first.id).unwrap();

        // The same version again, in the next session, is neither new nor updated.
        let mut registry = profile_registry(&profile);
        let again = registry.load(&directory.path).unwrap();
        assert!(!again.is_new_to_profile && again.previous_version.is_none());

        // A version that changed is told until the extension heard of it, also as it loads again in the session.
        directory.write("manifest.json", &manifest("2"));
        registry.did_unload(&first.id);
        let updated = registry.load_again(&first.id).unwrap();
        assert_eq!(updated.previous_version.as_deref(), Some("1"));
        let mut registry = profile_registry(&profile);
        let updated = registry.load(&directory.path).unwrap();
        assert!(!updated.is_new_to_profile);
        assert_eq!(updated.previous_version.as_deref(), Some("1"));
        registry.did_deliver_install_event(&first.id).unwrap();
        registry.did_unload(&first.id);
        assert!(registry.load_again(&first.id).unwrap().previous_version.is_none());

        // An extension that the profile knew before it kept versions is told of the next change only.
        let uuids_path = profile.path.join("Extensions/ExtensionUUIDs.json");
        let kept = std::fs::read_to_string(&uuids_path).unwrap();
        std::fs::write(&uuids_path, kept.replace(r#""version": "2""#, r#""unused": 0"#)).unwrap();
        directory.write("manifest.json", &manifest("3"));
        let mut registry = profile_registry(&profile);
        assert!(registry.load(&directory.path).unwrap().previous_version.is_none());
        directory.write("manifest.json", &manifest("2"));
        let mut registry = profile_registry(&profile);
        assert_eq!(
            registry.load(&directory.path).unwrap().previous_version.as_deref(),
            Some("3")
        );
    }

    #[test]
    fn an_update_keeps_a_disabled_extension_disabled() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        registry.answer_install(request, true, 1).unwrap();
        registry.set_installed_enabled(id, false).unwrap();
        registry.set_pinned_to_toolbar(id, false).unwrap();

        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(
            registry.answer_install(request, true, 2).unwrap(),
            Some((id.to_owned(), InstalledChange::Done))
        );
        let state = &registry.installed()[0];
        assert!(!state.extension.enabled && !state.is_loaded);
        assert!(!profile_registry(&profile).installed()[0].extension.enabled);
        assert!(!registry.is_pinned_to_toolbar(id));

        assert_eq!(
            registry.set_installed_enabled(id, true).unwrap(),
            InstalledChange::LoadNow
        );
        assert_eq!(registry.load_installed(id).unwrap().manifest.version, "2");

        // Installing the installed version again is how the user asks for a disabled extension back.
        registry.set_installed_enabled(id, false).unwrap();
        registry.did_unload(id);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v2-again.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(
            registry.answer_install(request, true, 3).unwrap(),
            Some((id.to_owned(), InstalledChange::LoadNow))
        );
        assert!(registry.installed()[0].extension.enabled);
    }

    #[test]
    fn a_disabled_extension_whose_manifest_keeps_it_out_of_private_windows_is_not_allowed_there() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let not_allowed = INSTALLED_V1.replace(r#""version": "1","#, r#""version": "1", "incognito": "not_allowed","#);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", &not_allowed))
            .unwrap();
        registry.answer_install(request, true, 1).unwrap();
        registry.set_installed_enabled(id, false).unwrap();
        assert!(registry.is_private_browsing_refused(id));
        assert!(registry.set_private_browsing_allowed(id, true).is_err());
        assert!(!registry.installed()[0].extension.private_browsing_allowed);

        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        registry.answer_install(request, true, 2).unwrap();
        assert!(!registry.is_private_browsing_refused(id));
        assert_eq!(
            registry.set_private_browsing_allowed(id, true).unwrap(),
            InstalledChange::Done
        );
    }

    #[test]
    fn private_browsing_is_allowed_for_the_installed_copy_while_a_folder_copy_runs() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        registry.answer_install(request, true, 1).unwrap();
        registry.forget(id).unwrap();
        let development = extension_directory(INSTALLED_V1);
        registry.load(&development.path).unwrap();

        assert_eq!(
            registry.set_installed_private_browsing_allowed(id, true),
            Ok(InstalledChange::Done)
        );
        assert!(registry.installed_entry(id).unwrap().private_browsing_allowed);
        assert!(registry.session_private_browsing.is_empty());

        assert_eq!(
            registry.set_private_browsing_allowed(id, true),
            Ok(InstalledChange::ReloadNow)
        );
        assert!(registry.session_private_browsing.contains(id));
    }

    #[test]
    fn a_disabled_extension_does_not_load_and_a_removed_one_loses_its_data() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        registry.answer_install(request, true, 1).unwrap();
        let extension = registry.load_installed("installed@example.com").unwrap();
        let storage = registry.storage_directory(&extension.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();

        assert_eq!(
            registry.set_installed_enabled("installed@example.com", false).unwrap(),
            InstalledChange::UnloadNow
        );
        let mut restarted = profile_registry(&profile);
        assert!(
            restarted
                .prepare_installed_for_start(ProfileOwnership::Owner)
                .0
                .is_empty()
        );
        assert!(!restarted.installed()[0].is_loaded);
        assert_eq!(
            restarted.set_installed_enabled("installed@example.com", true).unwrap(),
            InstalledChange::LoadNow
        );
        restarted.load_installed("installed@example.com").unwrap();

        // A loaded extension is unloaded first, and is then removed at once.
        assert_eq!(
            restarted.remove_installed("installed@example.com").unwrap(),
            InstalledChange::UnloadNow
        );
        assert!(storage.exists());
        assert!(!restarted.installed()[0].extension.removed);
        restarted.did_unload("installed@example.com");
        assert_eq!(
            restarted.remove_installed("installed@example.com").unwrap(),
            InstalledChange::Done
        );
        assert!(restarted.installed().is_empty());
        assert!(!storage.exists());

        // One that is not loaded is removed at once, and installs as a new one afterwards.
        let (request, _) = restarted
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        restarted.answer_install(request, true, 2).unwrap();
        assert_eq!(
            restarted.remove_installed("installed@example.com").unwrap(),
            InstalledChange::Done
        );
        assert!(restarted.installed().is_empty());
    }

    // A package without a declared ID, whose name comes from its messages, as many localized extensions have it.
    fn write_localized_package(
        directory: &TemporaryDirectory,
        name: &str,
        manifest_version: u8,
        message: &str,
    ) -> PathBuf {
        use super::super::zip_archive::tests::{TestEntry, archive_of};
        let manifest = format!(
            r#"{{ "manifest_version": {manifest_version}, "name": "__MSG_extName__", "version": "1", "default_locale": "en" }}"#
        );
        let messages = format!(r#"{{ "extName": {{ "message": "{message}" }} }}"#);
        let path = directory.path.join(name);
        let package = archive_of(&[
            TestEntry::new("manifest.json", manifest.as_bytes(), true),
            TestEntry::new("_locales/en/messages.json", messages.as_bytes(), true),
        ]);
        std::fs::write(&path, package).unwrap();
        path
    }

    #[test]
    fn installs_without_a_declared_id_never_share_an_id_a_uuid_or_storage() {
        for manifest_version in [2, 3] {
            let profile = TemporaryDirectory::new("profile");
            let downloads = TemporaryDirectory::new("downloads");
            let mut registry = profile_registry(&profile);

            let mut installs = Vec::new();
            for (file, message) in [
                ("first.xpi", "First"),
                ("second.xpi", "Second"),
                ("first-again.xpi", "First"),
            ] {
                let package = write_localized_package(&downloads, file, manifest_version, message);
                let (request, prompt) = registry.begin_install(&package).unwrap();
                assert_eq!(prompt.name, message);
                assert!(prompt.id.ends_with(manifest::UNDECLARED_ID_SUFFIX));
                // NB: Such a package is always a new install, never an update.
                assert_eq!(prompt.installed_version, None);
                let (id, change) = registry.answer_install(request, true, 1).unwrap().unwrap();
                assert_eq!(change, InstalledChange::LoadNow);
                let extension = registry.load_installed(&id).unwrap();
                let storage = registry.storage_directory(&extension.uuid).unwrap();
                std::fs::create_dir_all(&storage).unwrap();
                std::fs::write(storage.join("local.json"), message).unwrap();
                installs.push((id, extension.uuid.clone(), storage));
            }
            for (index, (id, uuid, storage)) in installs.iter().enumerate() {
                for (other_id, other_uuid, other_storage) in &installs[index + 1..] {
                    assert_ne!(id, other_id);
                    assert_ne!(uuid, other_uuid);
                    assert_ne!(storage, other_storage);
                }
            }
            assert_eq!(registry.installed().len(), 3);

            // Each keeps its own ID at the next start.
            let mut restarted = profile_registry(&profile);
            let (ids, warnings) = restarted.prepare_installed_for_start(ProfileOwnership::Owner);
            assert!(warnings.is_empty());
            for (id, uuid, storage) in &installs {
                assert!(ids.contains(id));
                assert_eq!(&restarted.load_installed(id).unwrap().uuid, uuid);
                assert!(storage.join("local.json").exists());
            }
        }
    }

    #[test]
    fn an_extension_removed_while_loaded_can_be_installed_again() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        registry.load_installed(&id).unwrap();
        // NB: A browser that does not own the profile may mark an extension removed that this one runs.
        registry.installed.mark_removed(&id).unwrap();

        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert_eq!(prompt.installed_version, None);
        assert_eq!(
            registry.answer_install(request, true, 2).unwrap().unwrap().1,
            InstalledChange::ReloadNow
        );
        assert!(!registry.installed()[0].extension.removed);
        let mut restarted = profile_registry(&profile);
        assert_eq!(restarted.prepare_installed_for_start(ProfileOwnership::Owner).0, [id]);
    }

    #[test]
    fn an_extension_whose_package_is_missing_is_repaired_by_installing_it_again() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let uuid = registry.load_installed(&id).unwrap().uuid;
        let entry = registry.installed()[0].extension.clone();
        std::fs::remove_file(registry.installed.package_path(&entry).unwrap()).unwrap();

        let mut restarted = profile_registry(&profile);
        let (ids, warnings) = restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(ids.is_empty() && warnings.len() == 1);
        assert_eq!(restarted.installed_load_error(&id), Some("The file is missing."));
        let (request, prompt) = restarted
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert_eq!(prompt.installed_version.as_deref(), Some("1"));
        assert_eq!(
            restarted.answer_install(request, true, 2).unwrap().unwrap().1,
            InstalledChange::LoadNow
        );
        assert_eq!(restarted.installed_load_error(&id), None);
        assert_eq!(restarted.load_installed(&id).unwrap().uuid, uuid);
    }

    #[test]
    fn removing_an_installed_extension_keeps_what_a_loaded_one_with_its_id_has() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let extension = registry.load_installed(&id).unwrap();
        let storage = registry.storage_directory(&extension.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        registry.installed.mark_removed(&id).unwrap();

        let mut restarted = profile_registry(&profile);
        restarted.loaded_versions.insert(id.clone(), "1".to_owned());
        let (ids, warnings) = restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(ids.is_empty() && warnings.is_empty());
        assert!(restarted.installed().is_empty());
        assert!(storage.exists());
        let uuids = restarted.uuids.as_ref().unwrap();
        assert_eq!(uuids.lookup(&id, &extension.root).unwrap(), extension.uuid);
    }

    #[test]
    fn site_data_that_no_uuid_owns_is_found_by_the_owner_of_the_profile() {
        let profile = TemporaryDirectory::new("profile");
        let kept = extension_directory(INSTALLED_V1);
        let forgotten = extension_directory(
            r#"{ "manifest_version": 2, "name": "Forgotten", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "forgotten@example.com" } } }"#,
        );
        let mut owner = profile_registry(&profile);
        let kept_uuid = owner.load(&kept.path).unwrap().uuid;
        let forgotten_extension = owner.load(&forgotten.path).unwrap();
        owner.did_unload(&forgotten_extension.id);
        assert!(owner.forget(&forgotten_extension.id).unwrap());
        let forgotten_origin = format!("moz-extension://{}", forgotten_extension.uuid);
        assert_eq!(owner.take_forgotten_origins(), [forgotten_origin.clone()]);

        let orphaned = "moz-extension://00000000-0000-4000-8000-0000000000bb".to_owned();
        let storage_keys = [
            format!("moz-extension://{kept_uuid}"),
            forgotten_origin.clone(),
            orphaned.clone(),
            orphaned.clone(),
            "moz-extension://00000000-0000-4000-8000-0000000000BB".to_owned(),
            "moz-extension://00000000-0000-4000-8000-0000000000cc/".to_owned(),
            "moz-extension://not-a-uuid".to_owned(),
            "https://00000000-0000-4000-8000-0000000000dd".to_owned(),
        ];

        // A browser that does not own the profile has none of its stores on disk to delete from.
        let mut headless = profile_registry(&profile);
        headless.prepare_installed_for_start(ProfileOwnership::NotOwner);
        headless.find_orphaned_origins(&storage_keys).unwrap();
        assert!(headless.take_forgotten_origins().is_empty());

        owner.find_orphaned_origins(&storage_keys).unwrap();
        assert_eq!(
            owner.take_forgotten_origins(),
            [forgotten_origin.clone(), orphaned.clone()]
        );

        // A pinned UUID is in use too.
        owner
            .pin_uuid("pinned@example.com", "00000000-0000-4000-8000-0000000000bb")
            .unwrap();
        owner.find_orphaned_origins(&storage_keys).unwrap();
        assert_eq!(owner.take_forgotten_origins(), [forgotten_origin]);
    }

    #[test]
    fn site_data_is_never_found_while_a_uuid_may_be_unknown() {
        let profile = TemporaryDirectory::new("profile");
        let uuids_path = profile.path.join("Extensions/ExtensionUUIDs.json");
        let orphaned = ["moz-extension://00000000-0000-4000-8000-0000000000bb".to_owned()];
        let mut owner = profile_registry(&profile);

        // NB: A profile that never had extensions has no file, but no site data of extensions either.
        owner.find_orphaned_origins(&[]).unwrap();
        assert!(owner.find_orphaned_origins(&orphaned).is_err());
        assert!(owner.take_forgotten_origins().is_empty());

        let kept = extension_directory(INSTALLED_V1);
        owner.load(&kept.path).unwrap();
        owner.find_orphaned_origins(&orphaned).unwrap();
        assert_eq!(owner.take_forgotten_origins(), orphaned);

        let stored = std::fs::read_to_string(&uuids_path).unwrap();
        for unknown in [
            r#"{ "uuid": "00000000-0000-4000-8000-0000000000bb" }"#,
            r#"{ "uuid": "00000000-0000-4000-8000-0000000000bb", "directoryBytes": "zz" }"#,
            r#""00000000-0000-4000-8000-0000000000BB""#,
            r#"{ "entries": { "b@example.com": "00000000-0000-4000-8000-0000000000bb" } }"#,
            "2",
        ] {
            let damaged = stored.replacen('{', &format!(r#"{{ "b@example.com": {unknown},"#), 1);
            std::fs::write(&uuids_path, damaged).unwrap();
            assert!(owner.find_orphaned_origins(&orphaned).is_err(), "{unknown}");
            assert!(owner.take_forgotten_origins().is_empty());
        }
        for damaged in ["", "{", "[]"] {
            std::fs::write(&uuids_path, damaged).unwrap();
            assert!(owner.find_orphaned_origins(&orphaned).is_err());
            assert!(owner.take_forgotten_origins().is_empty());
        }
        std::fs::remove_file(&uuids_path).unwrap();
        assert!(owner.find_orphaned_origins(&orphaned).is_err());
        assert!(owner.take_forgotten_origins().is_empty());
    }

    #[test]
    fn the_uuids_of_installed_extensions_are_in_use_even_if_the_uuid_file_lost_them() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let package = write_package(&downloads, "installed.xpi", INSTALLED_V1);
        let mut owner = profile_registry(&profile);
        let (request, _) = owner.begin_install(&package).unwrap();
        owner.answer_install(request, true, 1).unwrap();
        owner.set_installed_enabled("installed@example.com", false).unwrap();
        let uuid = owner.installed.find("installed@example.com").unwrap().uuid.clone();
        let storage_keys = [format!("moz-extension://{uuid}")];

        std::fs::write(profile.path.join("Extensions/ExtensionUUIDs.json"), "{}").unwrap();
        owner.find_orphaned_origins(&storage_keys).unwrap();
        assert!(owner.take_forgotten_origins().is_empty());
        assert_eq!(owner.origins_for_cache_clear().unwrap(), storage_keys);

        // A list with an entry that is skipped may hold the UUID in that entry.
        let list_path = profile.path.join("Extensions").join(installed::LIST_FILE_NAME);
        let mut list: Value = serde_json::from_str(&std::fs::read_to_string(&list_path).unwrap()).unwrap();
        list["extensionsV2"][0]["id"] = Value::from(5);
        std::fs::write(&list_path, list.to_string()).unwrap();
        assert!(owner.find_orphaned_origins(&storage_keys).is_err());
        assert!(owner.origins_for_cache_clear().is_err());
        std::fs::write(&list_path, "{").unwrap();
        assert!(owner.find_orphaned_origins(&storage_keys).is_err());
        assert!(owner.take_forgotten_origins().is_empty());
    }

    #[test]
    fn forgetting_an_id_with_a_pinned_uuid_forgets_what_the_file_binds_too() {
        let profile = TemporaryDirectory::new("profile");
        let development = extension_directory(INSTALLED_V1);
        let mut registry = profile_registry(&profile);
        let bound = registry.load(&development.path).unwrap();
        registry.did_unload(&bound.id);
        let pinned_uuid = "00000000-0000-4000-8000-0000000000aa";
        registry.pin_uuid(&bound.id, pinned_uuid).unwrap();

        assert_eq!(registry.forget(&bound.id), Ok(true));
        let mut forgotten = registry.take_forgotten_origins();
        forgotten.sort();
        assert_eq!(
            forgotten,
            [
                format!("moz-extension://{pinned_uuid}"),
                format!("moz-extension://{}", bound.uuid)
            ]
        );
        let reloaded = registry.load(&development.path).unwrap();
        assert_ne!(reloaded.uuid, bound.uuid);
        assert_ne!(reloaded.uuid, pinned_uuid);
    }

    #[test]
    fn site_data_is_found_with_the_uuids_as_the_file_holds_them_now() {
        let profile = TemporaryDirectory::new("profile");
        let development = extension_directory(INSTALLED_V1);
        // NB: This registry read the file before the other browser of the profile bound the UUID.
        let mut stale = profile_registry(&profile);
        stale.prepare_installed_for_start(ProfileOwnership::Owner);
        let mut other = profile_registry(&profile);
        other.prepare_installed_for_start(ProfileOwnership::NotOwner);
        let uuid = other.load(&development.path).unwrap().uuid;

        stale
            .find_orphaned_origins(&[format!("moz-extension://{uuid}")])
            .unwrap();
        assert!(stale.take_forgotten_origins().is_empty());

        // A file that cannot be read finds nothing, as nothing can tell which UUIDs are in use.
        std::fs::write(profile.path.join("Extensions/ExtensionUUIDs.json"), "[]").unwrap();
        assert!(
            stale
                .find_orphaned_origins(&["moz-extension://00000000-0000-4000-8000-0000000000bb".to_owned()])
                .is_err()
        );
        assert!(stale.take_forgotten_origins().is_empty());
    }

    #[test]
    fn one_start_finds_a_bounded_number_of_origins() {
        let profile = TemporaryDirectory::new("profile");
        let mut owner = profile_registry(&profile);
        std::fs::create_dir_all(profile.path.join("Extensions")).unwrap();
        std::fs::write(profile.path.join("Extensions/ExtensionUUIDs.json"), "{}").unwrap();
        let storage_keys: Vec<String> = (0..MAX_ORPHANED_ORIGINS_PER_START + 10)
            .map(|index| format!("moz-extension://00000000-0000-4000-8000-{index:012x}"))
            .collect();
        owner.find_orphaned_origins(&storage_keys).unwrap();
        assert_eq!(owner.take_forgotten_origins().len(), MAX_ORPHANED_ORIGINS_PER_START);
    }

    #[test]
    fn a_package_that_now_holds_another_extension_binds_nothing_for_it() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let entry = registry.installed()[0].extension.clone();
        let other = r#"{ "manifest_version": 3, "name": "Other", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "other@example.com" } } }"#;
        std::fs::write(registry.installed.package_path(&entry).unwrap(), package_of(other)).unwrap();

        let mut restarted = profile_registry(&profile);
        let error = restarted.load_installed(&id).unwrap_err();
        assert!(error.to_string().contains("other@example.com"), "{error}");
        // The other extension's ID is bound to nothing, so it still loads from where it is developed.
        let development = extension_directory(other);
        assert_eq!(restarted.load(&development.path).unwrap().id, "other@example.com");
    }

    #[test]
    fn only_the_browser_that_owns_the_profile_finishes_earlier_changes() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut owner = profile_registry(&profile);
        let (request, _) = owner
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = owner.answer_install(request, true, 1).unwrap().unwrap();
        let extension = owner.load_installed(&id).unwrap();
        let storage = owner.storage_directory(&extension.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        // NB: A removal that another browser of the profile marked, while this one runs the extension.
        owner.installed.mark_removed(&id).unwrap();
        let (_, prompt) = owner
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(prompt.installed_version, None);

        // A headless browser of the same profile starts while the owner still asks and still has the extension loaded.
        let mut headless = profile_registry(&profile);
        let (ids, warnings) = headless.prepare_installed_for_start(ProfileOwnership::NotOwner);
        assert!(ids.is_empty() && warnings.is_empty());
        assert!(storage.exists());
        assert!(headless.installed()[0].extension.removed);
        let packages = profile.path.join("Extensions").join(installed::PACKAGES_DIRECTORY_NAME);
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 2);

        // It installs nothing, and what it removes is only marked, as the owner may run it.
        assert!(
            headless
                .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
                .is_err()
        );
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 2);
        assert_eq!(headless.remove_installed(&id).unwrap(), InstalledChange::AtNextStart);
        assert!(headless.installed()[0].is_removal_pending);
        assert!(storage.exists());
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 2);

        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(!storage.exists());
        assert_eq!(restarted.take_forgotten_origins().len(), 1);
        assert!(restarted.installed().is_empty());
        assert_eq!(std::fs::read_dir(&packages).unwrap().count(), 0);
    }

    #[test]
    fn removing_an_installed_extension_keeps_what_an_extension_developed_with_its_id_has() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        registry.load_installed(&id).unwrap();
        registry.set_installed_enabled(&id, false).unwrap();

        // The ID is forgotten and taken by an extension that is developed, which then stops.
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        restarted.forget(&id).unwrap();
        let development = extension_directory(INSTALLED_V1);
        let developed = restarted.load(&development.path).unwrap();
        let storage = restarted.storage_directory(&developed.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        restarted.did_unload(&id);

        restarted.take_forgotten_origins();
        assert_eq!(restarted.remove_installed(&id).unwrap(), InstalledChange::Done);
        assert!(restarted.installed().is_empty());
        assert!(storage.exists());
        assert!(restarted.take_forgotten_origins().is_empty());
        let uuids = restarted.uuids.as_ref().unwrap();
        assert_eq!(uuids.lookup(&id, &developed.root).unwrap(), developed.uuid);
    }

    #[test]
    fn removing_an_installed_extension_whose_packages_are_gone_forgets_its_data() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let uuid = registry.load_installed(&id).unwrap().uuid;
        registry.did_unload(&id);
        let storage = registry.storage_directory(&uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::remove_dir_all(profile.path.join("Extensions").join(installed::PACKAGES_DIRECTORY_NAME)).unwrap();

        assert_eq!(registry.remove_installed(&id).unwrap(), InstalledChange::Done);
        assert!(registry.installed().is_empty());
        assert!(!storage.exists());
        assert_eq!(registry.take_forgotten_origins(), [format!("moz-extension://{uuid}")]);
        assert!(registry.take_forgotten_origins().is_empty());
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        registry.answer_install(request, true, 2).unwrap();
        assert_ne!(registry.load_installed(&id).unwrap().uuid, uuid);
    }

    #[test]
    fn management_reports_the_install_type_of_a_package() {
        use crate::web_extensions::management::{LoadedExtension, handle};

        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "self.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let extension = registry.load_installed(&id).unwrap();
        let loaded = LoadedExtension {
            extension: &extension,
            base_url: &extension.base_url(),
            options_url_path: None,
            is_installed: registry.is_loaded_from_installed_package(&id),
        };
        let info = handle(&id, "getSelf", &[], &[loaded], &registry.installed()).unwrap();
        assert_eq!(info["installType"], "normal");
        assert!(info.get("icons").is_none());
        assert!(info.get("updateUrl").is_none());
    }

    #[test]
    fn management_describes_another_extension_without_an_options_page() {
        use crate::web_extensions::management::{LoadedExtension, handle};

        let directory = extension_directory(
            r#"{"manifest_version":2,"name":"Other","version":"1","icons":{"16":"icon.png"},
                "browser_specific_settings":{"gecko":{"update_url":"https://example.org/update"}}}"#,
        );
        let mut registry = ExtensionRegistry::new(None, "en-US");
        let extension = registry.load(&directory.path).unwrap();
        let loaded = [LoadedExtension {
            extension: &extension,
            base_url: &extension.base_url(),
            options_url_path: None,
            is_installed: false,
        }];
        let get = handle("caller@a", "get", &[Value::String(extension.id.clone())], &loaded, &[]).unwrap();
        let all = handle("caller@a", "getAll", &[], &loaded, &[]).unwrap();
        assert_eq!(get, all[0]);
        assert_eq!(get["optionsUrl"], "");
        assert_eq!(get["icons"][0]["size"], 16);
        assert_eq!(get["icons"][0]["url"], format!("{}icon.png", extension.base_url()));
        assert_eq!(get["updateUrl"], "https://example.org/update");
    }

    #[test]
    fn management_reads_the_update_url_from_the_manifest_settings() {
        use crate::web_extensions::management::{LoadedExtension, handle};

        for key in ["applications", "browser_specific_settings"] {
            let directory = extension_directory(&format!(
                r#"{{"manifest_version":2,"name":"T","version":"1","{key}":{{"gecko":{{"update_url":"https://example.org/update"}}}}}}"#
            ));
            let mut registry = ExtensionRegistry::new(None, "en-US");
            let extension = registry.load(&directory.path).unwrap();
            let loaded = LoadedExtension {
                extension: &extension,
                base_url: &extension.base_url(),
                options_url_path: None,
                is_installed: false,
            };
            let info = handle(&extension.id, "getSelf", &[], &[loaded], &[]).unwrap();
            assert_eq!(info["updateUrl"], "https://example.org/update");
        }
    }

    #[test]
    fn the_installed_list_tells_what_runs_from_the_installed_package() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        registry.load_installed(&id).unwrap();
        assert!(registry.installed()[0].is_loaded && !registry.installed()[0].is_update_pending);

        // An update of a loaded extension runs once the browser loads it again, which the list tells until then.
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(
            registry.answer_install(request, true, 2).unwrap().unwrap().1,
            InstalledChange::ReloadNow
        );
        let state = &registry.installed()[0];
        assert_eq!(state.extension.version, "2");
        assert!(state.is_loaded && state.is_update_pending);
        registry.set_installed_enabled(&id, false).unwrap();

        // An extension that is developed with the same ID is not the installed one.
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        restarted.forget(&id).unwrap();
        let development = extension_directory(INSTALLED_V1);
        restarted.load(&development.path).unwrap();
        assert!(!restarted.installed()[0].is_loaded);
        assert_eq!(
            restarted.set_installed_enabled(&id, true).unwrap(),
            InstalledChange::AtNextStart
        );
    }

    #[test]
    fn an_installed_extension_is_new_to_the_profile_only_as_it_first_loads() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        assert!(registry.load_installed(&id).unwrap().is_new_to_profile);
        registry.did_deliver_install_event(&id).unwrap();
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(!restarted.load_installed(&id).unwrap().is_new_to_profile);

        // One whose first load is at the next start is new to the profile then, and an update is not.
        let other = r#"{ "manifest_version": 3, "name": "Other", "version": "1",
            "browser_specific_settings": { "gecko": { "id": "other@example.com" } } }"#;
        let (request, _) = restarted
            .begin_install(&write_package(&downloads, "other.xpi", other))
            .unwrap();
        let (other_id, _) = restarted.answer_install(request, true, 2).unwrap().unwrap();
        let (request, _) = restarted
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        restarted.answer_install(request, true, 2).unwrap();
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(restarted.load_installed(&other_id).unwrap().is_new_to_profile);
        assert!(!restarted.load_installed(&id).unwrap().is_new_to_profile);
    }

    #[test]
    fn an_installed_extension_is_told_of_an_update_as_the_update_first_loads() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let install = |registry: &mut ExtensionRegistry, file: &str, manifest: &str, now: u64| {
            let (request, _) = registry
                .begin_install(&write_package(&downloads, file, manifest))
                .unwrap();
            registry.answer_install(request, true, now).unwrap().unwrap()
        };

        // An update before the first load is still an install.
        let (id, _) = install(&mut registry, "v1.xpi", INSTALLED_V1, 1);
        install(&mut registry, "v2.xpi", INSTALLED_V2, 2);
        let first = registry.load_installed(&id).unwrap();
        assert!(first.is_new_to_profile && first.previous_version.is_none());
        registry.did_deliver_install_event(&id).unwrap();

        // An update of a running extension tells the version that ran, once.
        assert_eq!(
            install(&mut registry, "v1.xpi", INSTALLED_V1, 3).1,
            InstalledChange::ReloadNow
        );
        registry.did_unload(&id);
        let updated = registry.load_installed(&id).unwrap();
        assert!(!updated.is_new_to_profile);
        assert_eq!(updated.previous_version.as_deref(), Some("2"));
        registry.did_deliver_install_event(&id).unwrap();
        registry.did_unload(&id);
        assert!(registry.load_installed(&id).unwrap().previous_version.is_none());

        // So does one that first loads at the next start, even after two updates.
        registry.set_installed_enabled(&id, false).unwrap();
        registry.did_unload(&id);
        install(&mut registry, "v2.xpi", INSTALLED_V2, 4);
        install(&mut registry, "v1.xpi", INSTALLED_V1, 5);
        registry.set_installed_enabled(&id, true).unwrap();
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        let updated = restarted.load_installed(&id).unwrap();
        assert_eq!(updated.previous_version.as_deref(), Some("1"));
        restarted.did_deliver_install_event(&id).unwrap();

        // The version is told as the manifest has it, not as the browser shows it.
        let spaced = r#"{ "manifest_version": 2, "name": "Installed", "version": "1.0  beta",
            "browser_specific_settings": { "gecko": { "id": "installed@example.com" } } }"#;
        let (_, prompt) = restarted
            .begin_install(&write_package(&downloads, "spaced.xpi", spaced))
            .unwrap();
        assert_eq!(prompt.version, "1.0  beta");
        install(&mut restarted, "spaced.xpi", spaced, 6);
        restarted.did_unload(&id);
        assert_eq!(restarted.load_installed(&id).unwrap().manifest.version, "1.0  beta");
        restarted.did_deliver_install_event(&id).unwrap();
        restarted.did_unload(&id);
        install(&mut restarted, "v2.xpi", INSTALLED_V2, 7);
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        let updated = restarted.load_installed(&id).unwrap();
        assert_eq!(updated.previous_version.as_deref(), Some("1.0  beta"));
    }

    #[test]
    fn an_extension_installed_again_after_its_removal_is_new() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        registry.prepare_installed_for_start(ProfileOwnership::Owner);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        assert!(registry.load_installed(&id).unwrap().is_new_to_profile);
        registry.did_unload(&id);

        // NB: A browser that does not own the profile only marks the extension removed.
        let mut other = profile_registry(&profile);
        other.ownership = ProfileOwnership::NotOwner;
        assert_eq!(other.remove_installed(&id).unwrap(), InstalledChange::AtNextStart);

        // NB: So that the list is read again, without the removal done, as it would be at the next start.
        let mut registry = profile_registry(&profile);
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert_eq!(prompt.installed_version, None);
        registry.answer_install(request, true, 2).unwrap().unwrap();
        let again = registry.load_installed(&id).unwrap();
        assert!(again.is_new_to_profile);
        assert!(again.previous_version.is_none());
    }

    #[test]
    fn an_installed_extension_is_told_it_is_new_until_the_list_says_it_was() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        // NB: The browser may close before the extension is told, or the list may not say it was.
        assert!(registry.load_installed(&id).unwrap().is_new_to_profile);
        registry.did_unload(&id);
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(restarted.load_installed(&id).unwrap().is_new_to_profile);
        restarted.installed.fail_list_writes = true;
        assert!(restarted.did_deliver_install_event(&id).is_err());
        restarted.installed.fail_list_writes = false;
        restarted.did_unload(&id);

        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(restarted.load_installed(&id).unwrap().is_new_to_profile);
        restarted.did_deliver_install_event(&id).unwrap();
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        assert!(!restarted.load_installed(&id).unwrap().is_new_to_profile);
    }

    #[test]
    fn the_prompt_names_the_uuid_that_the_extension_will_have() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let manifest = |version: u8| {
            format!(
                r#"{{ "manifest_version": 2, "name": "__MSG_@@extension_id__", "version": "{version}",
                    "default_locale": "en", "browser_specific_settings": {{ "gecko": {{ "id": "uuid@example.com" }} }} }}"#
            )
        };
        let package = |name: &str, version: u8| {
            use super::super::zip_archive::tests::{TestEntry, archive_of};
            let path = downloads.path.join(name);
            let archive = archive_of(&[
                TestEntry::new("manifest.json", manifest(version).as_bytes(), true),
                TestEntry::new("_locales/en/messages.json", b"{}", true),
            ]);
            std::fs::write(&path, archive).unwrap();
            path
        };

        let (request, prompt) = registry.begin_install(&package("v1.xpi", 1)).unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        let extension = registry.load_installed(&id).unwrap();
        assert_eq!(prompt.name, extension.uuid);
        assert_eq!(registry.installed()[0].extension.name, extension.uuid);

        let (_, update) = registry.begin_install(&package("v2.xpi", 2)).unwrap();
        assert_eq!(update.name, extension.uuid);
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_that_the_user_picked_is_followed() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(&downloads, "v1.xpi", INSTALLED_V1);
        let link = downloads.path.join("link.xpi");
        std::os::unix::fs::symlink(&package, &link).unwrap();
        let (_, prompt) = registry.begin_install(&link).unwrap();
        assert_eq!(prompt.id, "installed@example.com");

        let directory_link = downloads.path.join("directory.xpi");
        std::os::unix::fs::symlink(&downloads.path, &directory_link).unwrap();
        assert!(registry.begin_install(&directory_link).is_err());
    }

    #[test]
    fn packages_that_do_not_load_are_refused_with_the_reason() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let error = registry
            .begin_install(&write_package(
                &downloads,
                "bad.xpi",
                r#"{ "manifest_version": 2, "name": "T" }"#,
            ))
            .unwrap_err();
        assert!(error.to_string().starts_with("Invalid manifest.json"), "{error}");
        assert!(registry.begin_install(&downloads.path).is_err());
        std::fs::write(downloads.path.join("junk.xpi"), "not a zip").unwrap();
        assert!(registry.begin_install(&downloads.path.join("junk.xpi")).is_err());
        let packages = profile.path.join("Extensions").join(installed::PACKAGES_DIRECTORY_NAME);
        assert_eq!(std::fs::read_dir(packages).unwrap().count(), 0);
    }

    // A message that the user is told is one short sentence, without paths, IDs or flags.
    fn assert_is_user_message(message: &str) {
        assert!(message.len() <= 200, "{message}");
        assert!(message.ends_with('.'), "{message}");
        // NB: The one message of two sentences tells what to do next.
        if message != "Something changed. Try again." {
            assert_eq!(message.matches(". ").count(), 0, "{message}");
        }
        for word in ["ID", "UUID", "manifest", "/", "--", "{", "\\"] {
            assert!(!message.contains(word), "{message}");
        }
    }

    #[test]
    fn every_load_error_has_a_short_message_for_the_user() {
        let key_and_path = || {
            (
                "background.page".to_owned(),
                "/very/long/path/to/background.html".to_owned(),
            )
        };
        let errors = [
            LoadError::InvalidSignature,
            LoadError::ReplacementBlocked("busy".to_owned()),
            LoadError::Unsigned,
            LoadError::NeedsApproval { signer: None },
            LoadError::NotFound("/a/path".to_owned()),
            LoadError::InvalidArchive(ArchiveError::Invalid("bad")),
            LoadError::NoManifest,
            LoadError::CorruptFile("a.js".to_owned()),
            LoadError::InvalidManifest(ManifestError::new("name", "Expected a string")),
            LoadError::InvalidLocale {
                path: "_locales/en/messages.json".to_owned(),
                message: "bad".to_owned(),
            },
            LoadError::MissingFile {
                key: key_and_path().0,
                path: key_and_path().1,
            },
            LoadError::FileTooLarge {
                key: key_and_path().0,
                path: key_and_path().1,
            },
            LoadError::ContentScriptsTooLarge {
                key: key_and_path().0,
                path: key_and_path().1,
            },
            LoadError::AlreadyLoaded("a@example.org".to_owned()),
            LoadError::Uuid("Could not write /a/uuids.json".to_owned()),
            LoadError::IdNotInstalled {
                installed_id: "a@example.org".to_owned(),
                id: "b@example.org".to_owned(),
            },
            LoadError::IdChanged {
                previous_id: "a@example.org".to_owned(),
                id: "b@example.org".to_owned(),
            },
            LoadError::IdOfAnotherDirectory {
                id: "a@example.org".to_owned(),
                bound_directory: "/a".to_owned(),
                directory: "/b".to_owned(),
            },
        ];
        for error in &errors {
            assert_is_user_message(error.user_message());
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn an_extension_that_the_browser_does_not_support_is_not_called_damaged() {
        let message_of = |keys: &str| {
            let directory = extension_directory(&format!(r#"{{ "name": "T", "version": "1", {keys} }}"#));
            ExtensionRegistry::new(None, "en-US")
                .load(&directory.path)
                .unwrap_err()
                .user_message()
        };
        let unsupported = "Ladybird doesn\u{2019}t support this kind of extension.";
        for keys in [
            r#""manifest_version": 3, "background": { "service_worker": "worker.js" }"#,
            r#""manifest_version": 1"#,
            r#""manifest_version": 4"#,
        ] {
            assert_eq!(message_of(keys), unsupported, "{keys}");
        }
        for keys in [
            r#""manifest_version": "3""#,
            r#""manifest_version": 3, "background": { "service_worker": "worker.js", "type": 1 }"#,
            r#""manifest_version": 3, "background": {}"#,
            r#""manifest_version": 3, "background": { "service_worker": 42 }"#,
        ] {
            assert_eq!(message_of(keys), "The extension is damaged.", "{keys}");
        }
        let padding = " ".repeat(manifest::MAX_MANIFEST_LENGTH);
        assert_eq!(
            message_of(&format!(r#""manifest_version": 3 {padding}"#)),
            "The extension is too large."
        );
    }

    #[test]
    fn every_install_error_has_a_short_message_for_the_user() {
        let errors = [
            InstallError::NotOwner,
            InstallError::NotAFile,
            InstallError::MultipleCopies,
            InstallError::ReviewExisting,
            InstallError::Unreadable("/a/path.xpi".to_owned()),
            InstallError::TooLarge,
            InstallError::Load(LoadError::NoManifest),
            InstallError::TooMuchToShow("Too many".to_owned()),
            InstallError::NotInstalled("a@example.org".to_owned()),
            InstallError::Profile("Could not write /a/installed.json".to_owned()),
            InstallError::Changed("It was installed meanwhile".to_owned()),
        ];
        for error in &errors {
            assert_is_user_message(error.user_message());
            assert!(!error.to_string().is_empty());
        }
        assert_eq!(
            InstallError::Load(LoadError::NoManifest).user_message(),
            LoadError::NoManifest.user_message()
        );
    }

    #[test]
    fn a_blocked_folder_replacement_can_be_retried_after_restart() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let development = extension_directory(INSTALLED_V1);
        let developed = registry.load(&development.path).unwrap();
        let id = &developed.id;
        let storage = registry.storage_directory(&developed.uuid).unwrap();
        std::fs::create_dir_all(storage.parent().unwrap()).unwrap();
        std::fs::write(&storage, "busy").unwrap();
        registry.did_unload(id);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(matches!(
            registry.answer_install(request, true, 1),
            Ok(Some((_, InstalledChange::ReplacementBlocked)))
        ));
        assert!(registry.can_review(id));
        registry.set_allow_unsigned(false);
        assert!(!registry.can_review(id));
        assert!(registry.installed_load_error(id).unwrap().contains("Advanced settings"));
        registry.set_allow_unsigned(true);
        assert!(registry.can_review(id));
        assert_eq!(registry.uuids.as_ref().unwrap().binding(id).unwrap().0, developed.uuid);
        let mut restarted = profile_registry(&profile);
        restarted.set_allow_unsigned(false);
        assert!(matches!(
            restarted.load_installed(id),
            Err(InstallError::Load(LoadError::Unsigned))
        ));
        restarted.set_allow_unsigned(true);
        assert!(restarted.can_review(id));
        assert!(restarted.installed_load_error(id).unwrap().contains("folder copy"));
        assert!(matches!(
            restarted.load_installed(id),
            Err(InstallError::Load(LoadError::IdOfAnotherDirectory { .. }))
        ));
        assert!(restarted.can_review(id));
        let path = restarted
            .installed
            .package_path(restarted.installed.find(id).unwrap())
            .unwrap();
        let mut changed = profile_registry(&profile);
        changed.load_installed(id).unwrap_err();
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, package_of(INSTALLED_V2)).unwrap();
        assert!(matches!(
            changed.begin_reapproval(id),
            Err(InstallError::Load(LoadError::InvalidSignature))
        ));
        assert!(!changed.can_review(id));
        assert_eq!(
            changed.installed_load_error(id),
            Some(LoadError::InvalidSignature.user_message())
        );
        std::fs::write(&path, original).unwrap();
        std::fs::remove_file(storage).unwrap();
        let (request, prompt) = restarted.begin_reapproval(id).unwrap();
        assert!(prompt.replaces_folder_copy);
        assert_eq!(
            restarted.answer_install(request, true, 2).unwrap().unwrap().1,
            InstalledChange::LoadNow
        );
        assert_ne!(restarted.load_installed(id).unwrap().uuid, developed.uuid);
        assert!(!restarted.can_review(id));
    }

    #[test]
    fn a_signed_legacy_package_with_a_folder_binding_can_be_reviewed_without_unsigned_opt_in() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let source = downloads.path.join("signed.xpi");
        std::fs::write(&source, include_bytes!("testdata/signed.xpi")).unwrap();
        signature::with_test_root(|| {
            let mut registry = profile_registry(&profile);
            let (request, _) = registry.begin_install(&source).unwrap();
            let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
            registry.forget(&id).unwrap();
            let folder = extension_directory(
                r#"{"manifest_version":2,"name":"Test","version":"1",
                "browser_specific_settings":{"gecko":{"id":"test@example.com"}}}"#,
            );
            let developed = registry.load(&folder.path).unwrap();
            remove_package_approvals(&profile);
            let mut restarted = profile_registry(&profile);
            restarted.set_allow_unsigned(false);
            assert!(matches!(
                restarted.load_installed(&id),
                Err(InstallError::Load(LoadError::NeedsApproval { signer: Some(_) }))
            ));
            let (_, prompt) = restarted.begin_reapproval(&id).unwrap();
            assert!(prompt.signed && prompt.replaces_folder_copy);
            assert_eq!(
                restarted.uuids.as_ref().unwrap().binding(&id).unwrap().0,
                developed.uuid
            );
        });
    }

    #[test]
    fn incomplete_legacy_packages_do_not_offer_review() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, _, path) = legacy_install_without_id(&profile, &downloads);
        std::fs::write(
            path,
            package_of(r#"{"manifest_version":2,"name":"Test","version":"1","background":{"scripts":["missing.js"]}}"#),
        )
        .unwrap();
        let mut registry = profile_registry(&profile);
        assert!(matches!(
            registry.load_installed(&id),
            Err(InstallError::Load(LoadError::MissingFile { .. }))
        ));
        assert!(!registry.can_review(&id));
        assert_eq!(registry.installed_load_error(&id), Some("The extension is incomplete."));
    }

    #[test]
    fn legacy_identity_mismatches_do_not_offer_review() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let (id, _, path) = legacy_install_without_id(&profile, &downloads);
        std::fs::write(path, package_of(INSTALLED_V1)).unwrap();
        let mut registry = profile_registry(&profile);
        assert!(matches!(
            registry.load_installed(&id),
            Err(InstallError::Load(LoadError::IdNotInstalled { .. }))
        ));
        assert!(!registry.can_review(&id));
    }

    #[test]
    fn a_failed_signed_install_preserves_the_development_copy() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let development = extension_directory(
            r#"{"manifest_version":2, "name":"Test","version":"1",
            "browser_specific_settings":{"gecko":{"id":"test@example.com"}}}"#,
        );
        let developed = registry.load(&development.path).unwrap();
        let storage = registry.storage_directory(&developed.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(storage.join("local.json"), "saved").unwrap();
        let source = downloads.path.join("signed.xpi");
        std::fs::write(&source, include_bytes!("testdata/signed.xpi")).unwrap();
        signature::with_test_root(|| {
            let (request, prompt) = registry.begin_install(&source).unwrap();
            assert!(prompt.replaces_folder_copy);
            assert_eq!(
                registry.answer_install(request, true, 1).unwrap().unwrap().1,
                InstalledChange::UnloadNow
            );
            registry.did_unload(&developed.id);
            registry.installed.fail_list_writes = true;
            assert!(registry.answer_install(request, true, 1).is_err());
            assert_eq!(registry.load_again(&developed.id).unwrap().uuid, developed.uuid);
        });
        let mut restarted = profile_registry(&profile);
        assert!(restarted.installed().is_empty());
        assert_eq!(restarted.load(&development.path).unwrap().uuid, developed.uuid);
        assert_eq!(std::fs::read_to_string(storage.join("local.json")).unwrap(), "saved");
    }

    #[test]
    fn an_install_replaces_an_extension_loaded_from_a_directory_once_accepted() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let development = extension_directory(INSTALLED_V1);
        let developed = registry.load(&development.path).unwrap();
        let storage = registry.storage_directory(&developed.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();

        // Declining changes nothing.
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(prompt.replaces_folder_copy);
        assert_eq!(prompt.installed_version, None);
        assert_eq!(registry.answer_install(request, false, 1).unwrap(), None);
        assert!(storage.is_dir());
        assert!(registry.installed().is_empty());

        // Accepting asks for the extension that is loaded to stop first, and then deletes what was kept for it.
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert_eq!(
            registry.answer_install(request, true, 1).unwrap(),
            Some((id.to_owned(), InstalledChange::UnloadNow))
        );
        registry.did_unload(id);
        assert_eq!(
            registry.answer_install(request, true, 1).unwrap(),
            Some((id.to_owned(), InstalledChange::LoadNow))
        );
        assert!(!storage.exists());
        let installed = registry.load_installed(id).unwrap();
        assert_ne!(installed.uuid, developed.uuid);
        registry.did_unload(id);

        // The directory gave up the ID, so it is refused now.
        assert!(matches!(
            registry.load(&development.path),
            Err(LoadError::IdOfAnotherDirectory { .. })
        ));
    }

    #[test]
    fn an_install_over_a_disabled_extension_whose_id_a_folder_took_updates_it() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 1).unwrap().unwrap();
        registry.load_installed(&id).unwrap();
        registry.set_installed_enabled(&id, false).unwrap();

        // The ID is forgotten and taken by an extension that is developed, which then stops.
        let mut restarted = profile_registry(&profile);
        restarted.prepare_installed_for_start(ProfileOwnership::Owner);
        restarted.forget(&id).unwrap();
        let development = extension_directory(INSTALLED_V1);
        let developed = restarted.load(&development.path).unwrap();
        let storage = restarted.storage_directory(&developed.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        restarted.did_unload(&id);

        let (request, prompt) = restarted
            .begin_install(&write_package(&downloads, "v2.xpi", INSTALLED_V2))
            .unwrap();
        assert!(prompt.replaces_folder_copy);
        assert_eq!(prompt.installed_version.as_deref(), Some("1"));
        assert!(restarted.answer_install(request, true, 2).unwrap().is_some());
        assert!(!storage.exists());
        assert_eq!(restarted.installed()[0].extension.version, "2");
    }

    #[test]
    fn a_stale_prompt_to_replace_a_folder_copy_changes_nothing() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let development = extension_directory(INSTALLED_V1);
        registry.load(&development.path).unwrap();

        // Two prompts for the same file are open, as in two windows. The first one is accepted.
        let package = write_package(&downloads, "v1.xpi", INSTALLED_V1);
        let (first, _) = registry.begin_install(&package).unwrap();
        let (second, prompt) = registry.begin_install(&package).unwrap();
        assert!(prompt.replaces_folder_copy);
        assert_eq!(
            registry.answer_install(first, true, 1).unwrap(),
            Some((id.to_owned(), InstalledChange::UnloadNow))
        );
        registry.did_unload(id);
        assert_eq!(
            registry.answer_install(first, true, 1).unwrap(),
            Some((id.to_owned(), InstalledChange::LoadNow))
        );
        let installed = registry.load_installed(id).unwrap();
        let storage = registry.storage_directory(&installed.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();

        // The second one is stale, so accepting it unloads and deletes nothing.
        assert!(registry.answer_install(second, true, 2).is_err());
        assert!(storage.is_dir());
        assert_eq!(registry.installed().len(), 1);
        let uuids = registry.uuids.as_ref().unwrap();
        assert_eq!(uuids.binding(id).unwrap().0, installed.uuid);
    }

    #[test]
    fn a_prompt_goes_stale_once_another_package_of_its_version_is_installed() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let with_tabs = INSTALLED_V2.replace(r#"["storage"]"#, r#"["storage", "tabs"]"#);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "tabs.xpi", &with_tabs))
            .unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();

        // Two prompts for packages of the installed version are open. Once the first is accepted, the second is stale.
        let (first, _) = registry
            .begin_install(&write_package(&downloads, "storage.xpi", INSTALLED_V2))
            .unwrap();
        let (second, _) = registry
            .begin_install(&write_package(&downloads, "tabs.xpi", &with_tabs))
            .unwrap();
        registry.answer_install(first, true, 20).unwrap().unwrap();
        assert!(matches!(
            registry.answer_install(second, true, 30),
            Err(InstallError::Changed(_))
        ));
        assert_eq!(
            registry.installed_permissions(&id).unwrap()[0].lines,
            ["Save its own data"]
        );

        // NB: What the installed version may do is read again once another package is installed, even in the same
        //     millisecond.
        let (third, prompt) = registry
            .begin_install(&write_package(&downloads, "tabs.xpi", &with_tabs))
            .unwrap();
        assert_eq!(prompt.groups[0].lines, ["See your open tabs"]);
        registry.answer_install(third, true, 20).unwrap().unwrap();
        assert_eq!(
            registry.installed_permissions(&id).unwrap()[0].lines,
            ["See your open tabs"]
        );
    }

    #[test]
    fn a_prompt_goes_stale_once_another_package_is_installed_at_the_same_time() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let with_tabs = INSTALLED_V2.replace(r#"["storage"]"#, r#"["storage", "tabs"]"#);
        let (request, _) = registry
            .begin_install(&write_package(&downloads, "tabs.xpi", &with_tabs))
            .unwrap();
        registry.answer_install(request, true, 20).unwrap().unwrap();

        // NB: The replacement gets the update time that the installed package has.
        let (first, _) = registry
            .begin_install(&write_package(&downloads, "storage.xpi", INSTALLED_V2))
            .unwrap();
        let (second, _) = registry
            .begin_install(&write_package(&downloads, "tabs.xpi", &with_tabs))
            .unwrap();
        registry.answer_install(first, true, 20).unwrap().unwrap();
        assert!(matches!(
            registry.answer_install(second, true, 20),
            Err(InstallError::Changed(_))
        ));
    }

    #[test]
    fn a_folder_copy_is_kept_when_its_toolbar_entry_cannot_be_reset() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let development = extension_directory(INSTALLED_V1);
        let loaded = registry.load(&development.path).unwrap();
        let storage = registry.storage_directory(&loaded.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        registry.set_pinned_to_toolbar(id, false).unwrap();
        registry.did_unload(id);
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(prompt.replaces_folder_copy);

        // NB: A directory where the lock of the toolbar file goes keeps the file from being changed.
        let lock = profile.path.join("Extensions/toolbar.json.lock");
        std::fs::remove_file(&lock).ok();
        std::fs::create_dir_all(&lock).unwrap();
        assert!(matches!(
            registry.answer_install(request, true, 1),
            Err(InstallError::Profile(_))
        ));
        assert!(storage.is_dir());
        assert!(registry.installed().is_empty());
        assert_eq!(registry.uuids.as_ref().unwrap().binding(id).unwrap().0, loaded.uuid);
    }

    #[test]
    fn a_stale_prompt_to_replace_a_folder_copy_does_not_stop_it() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let development = extension_directory(INSTALLED_V1);
        registry.load(&development.path).unwrap();
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(prompt.replaces_folder_copy);

        // Another browser of the profile binds the ID to another directory while the prompt is open.
        let mut other = profile_registry(&profile);
        other.forget(id).unwrap();
        other.load(&extension_directory(INSTALLED_V1).path).unwrap();

        assert!(matches!(
            registry.answer_install(request, true, 1),
            Err(InstallError::Changed(_))
        ));
        assert!(registry.installed().is_empty());
    }

    #[test]
    fn an_extension_is_removed_though_its_toolbar_entry_cannot_be_reset() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let package = write_package(&downloads, "v1.xpi", INSTALLED_V1);
        let (request, _) = registry.begin_install(&package).unwrap();
        let (id, _) = registry.answer_install(request, true, 10).unwrap().unwrap();
        registry.set_pinned_to_toolbar(&id, false).unwrap();

        // NB: A directory where the lock of the toolbar file goes keeps the file from being changed.
        let lock = profile.path.join("Extensions/toolbar.json.lock");
        std::fs::remove_file(&lock).ok();
        std::fs::create_dir_all(&lock).unwrap();
        assert_eq!(registry.remove_installed(&id).unwrap(), InstalledChange::Done);
        assert!(registry.installed().is_empty());

        // The next install of the ID starts in the toolbar, or is not installed.
        let (request, _) = registry.begin_install(&package).unwrap();
        assert!(matches!(
            registry.answer_install(request, true, 20),
            Err(InstallError::Profile(_))
        ));
        assert!(registry.installed().is_empty());
        std::fs::remove_dir(&lock).unwrap();
        let (request, _) = registry.begin_install(&package).unwrap();
        registry.answer_install(request, true, 30).unwrap().unwrap();
        assert!(registry.is_pinned_to_toolbar(&id));
    }

    #[test]
    fn a_prompt_to_replace_a_folder_copy_keeps_what_another_browser_bound_since() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let id = "installed@example.com";
        let first_directory = extension_directory(INSTALLED_V1);
        registry.load(&first_directory.path).unwrap();
        registry.did_unload(id);
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(prompt.replaces_folder_copy);

        // Another browser of the profile binds the ID to another directory while the prompt is open.
        let mut other = profile_registry(&profile);
        other.forget(id).unwrap();
        let second_directory = extension_directory(INSTALLED_V1);
        let second = other.load(&second_directory.path).unwrap();
        let storage = other.storage_directory(&second.uuid).unwrap();
        std::fs::create_dir_all(&storage).unwrap();

        let error = registry.answer_install(request, true, 1).unwrap_err();
        assert!(matches!(error, InstallError::Changed(_)));
        assert!(storage.is_dir());
        assert!(registry.installed().is_empty());
        let reread = profile_registry(&profile);
        assert_eq!(reread.uuids.as_ref().unwrap().binding(id).unwrap().0, second.uuid);
    }

    #[test]
    fn an_install_replaces_the_directory_that_an_id_is_bound_to() {
        let profile = TemporaryDirectory::new("profile");
        let downloads = TemporaryDirectory::new("downloads");
        let mut registry = profile_registry(&profile);
        let development = extension_directory(INSTALLED_V1);
        registry.load(&development.path).unwrap();
        registry.did_unload("installed@example.com");
        let (request, prompt) = registry
            .begin_install(&write_package(&downloads, "v1.xpi", INSTALLED_V1))
            .unwrap();
        assert!(prompt.replaces_folder_copy);
        assert_eq!(
            registry.answer_install(request, true, 1).unwrap(),
            Some(("installed@example.com".to_owned(), InstalledChange::LoadNow))
        );
        registry.load_installed("installed@example.com").unwrap();
    }
}
