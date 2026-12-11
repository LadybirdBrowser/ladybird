/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The extensions that are loaded, each from an unpacked directory or from a packed one.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use liburl_rust::url::{ExtensionFlavor, is_double_dot_path_segment, is_single_dot_path_segment};
use serde_json::{Map, Value};

use super::extension_files::{ExtensionFiles, FileReader, OpenError, ResolvedFile};
use super::extension_uuids::{ExtensionUuids, UuidError};
use super::manifest::{self, Background, ContentScriptEntry, Manifest, ManifestError};
use super::messages::{LocalizedMessages, MessageCatalog, locale_fallback_chain};
use super::resource_path::{self, ResourcePathError};
use super::storage;
use super::ui_text;
use super::web_accessible_resources::{Requester, WebAccessibleResources};
use super::zip_archive::ArchiveError;

/// The path of the page that an extension whose background is a list of scripts gets, which loads those scripts.
pub const GENERATED_BACKGROUND_PAGE_PATH: &str = "/_generated_background_page.html";

/// Why an extension could not be loaded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadError {
    /// There is neither a directory nor a regular file at the path.
    NotFound(String),
    /// The file is not a packed extension that the browser reads.
    InvalidArchive(ArchiveError),
    /// The extension has no manifest.json that can be read.
    NoManifest,
    /// A file of a packed extension has corrupt data.
    CorruptFile(String),
    InvalidManifest(ManifestError),
    /// A file of _locales is missing or not valid.
    InvalidLocale {
        path: String,
        message: String,
    },
    /// A file that the manifest names is missing, or outside of the extension's directory.
    MissingFile {
        key: String,
        path: String,
    },
    /// A file that the manifest names is larger than the browser reads.
    FileTooLarge {
        key: String,
        path: String,
    },
    /// The files of the content scripts are larger together than the browser keeps for an extension.
    ContentScriptsTooLarge {
        key: String,
        path: String,
    },
    /// An extension with the same ID is loaded.
    AlreadyLoaded(String),
    /// The UUID of the extension could not be kept.
    Uuid(String),
    /// The ID belongs to the extension that was first loaded from another directory.
    IdOfAnotherDirectory {
        id: String,
        bound_directory: String,
        directory: String,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
    pub manifest: Manifest,
    /// The manifest as a JSON object, with its messages filled in, for runtime.getManifest().
    pub manifest_json: Map<String, Value>,
    pub messages: LocalizedMessages,
    pub content_scripts: Vec<ContentScript>,
    web_accessible_resources: WebAccessibleResources,
    display_name: String,
    /// Whether the profile had no UUID for the extension before it loaded, as for an extension that was just installed,
    /// or one whose UUID is pinned.
    pub is_new_to_profile: bool,
}

// An ID for an extension whose manifest has none, which stays the same for as long as it is loaded from the same
// directory. It is a 64-bit FNV-1a hash of the directory's path.
fn id_for_directory(root: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in root.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}{}", manifest::UNDECLARED_ID_SUFFIX)
}

// Makes a path that the manifest names into the path of an extension URL, as a URL relative to the extension's root
// resolves it, but with empty segments dropped too. Nothing for a path that leaves the root.
// NB: A file name may have "#" and "?", which in a URL would end its path, so they are percent-encoded. Escapes that the
//     manifest has stay as they are, as they name the same file.
fn url_path_of(manifest_path: &str) -> Option<String> {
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
            return Err(LoadError::InvalidManifest(ManifestError {
                key: "default_locale".to_owned(),
                message: "Required, as the extension has a _locales directory".to_owned(),
            }));
        }
        return Ok(LocalizedMessages::new(Vec::new(), ui_locale, uuid));
    };
    if !has_locales {
        return Err(LoadError::InvalidManifest(ManifestError {
            key: "default_locale".to_owned(),
            message: "Given, but the extension has no _locales directory".to_owned(),
        }));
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

impl Extension {
    /// Loads the extension in the directory or in the packed file, which gets its UUID from the UUIDs given. The messages of the extension
    /// are those of the user's locale, such as "en-US", as far as the extension has them.
    pub fn load(directory: &Path, uuids: &mut ExtensionUuids, ui_locale: &str) -> Result<Self, LoadError> {
        Self::load_attempt(directory, uuids, ui_locale, LoadAttempt::First)
    }

    fn load_attempt(
        directory: &Path,
        uuids: &mut ExtensionUuids,
        ui_locale: &str,
        attempt: LoadAttempt,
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
        let manifest_text = String::from_utf8(manifest_text).map_err(|_| {
            LoadError::InvalidManifest(ManifestError {
                key: String::new(),
                message: "The manifest is not UTF-8".to_owned(),
            })
        })?;
        let object = manifest::parse_json(&manifest_text).map_err(LoadError::InvalidManifest)?;
        let default_locale = manifest::default_locale(&object).map_err(LoadError::InvalidManifest)?;

        // The ID is needed before the messages are, as @@extension_id names the UUID that the ID has.
        // NB: This is the ID that the UUID is stored under, so it is checked here, before anything is stored for it.
        let declared_id = manifest::declared_id(&object).map_err(LoadError::InvalidManifest)?;
        let id = declared_id.unwrap_or_else(|| id_for_directory(&root));
        // NB: The UUID is only kept once the extension has loaded, so that one that fails to load binds nothing.
        let uuid_error = |error| match error {
            UuidError::BoundToAnotherDirectory(bound_directory) => LoadError::IdOfAnotherDirectory {
                id: id.clone(),
                bound_directory,
                directory: root.display().to_string(),
            },
            UuidError::BoundMeanwhile(message) | UuidError::Write(message) => LoadError::Uuid(message),
        };
        let uuid = uuids.lookup(&id, &root).map_err(uuid_error)?;

        let messages = load_messages(&files, default_locale.as_deref(), ui_locale, &uuid)?;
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
                    let resource = resolve_file(&files, path, &key)?;
                    let length = resource.reader.length();
                    total_length = total_length.saturating_add(length);
                    if total_length > MAX_CONTENT_SCRIPT_BYTES {
                        return Err(LoadError::ContentScriptsTooLarge {
                            key,
                            path: path.clone(),
                        });
                    }
                    content_script_files.push((index, kind, key, path, resource));
                }
            }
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
                read_text(&resolve_file(&files, page, "background.page")?, page, "background.page")?;
            }
            Some(Background::Scripts { scripts, .. }) => {
                for (index, script) in scripts.iter().enumerate() {
                    let key = format!("background.scripts[{index}]");
                    read_text(&resolve_file(&files, script, &key)?, script, &key)?;
                }
            }
            None => {}
        }

        let web_accessible_resources = WebAccessibleResources::new(&manifest.web_accessible_resources);
        let is_new_to_profile = !uuids.is_bound(&id);
        match uuids.bind(&id, &root, &uuid) {
            Ok(()) => {}
            // NB: Another process of the profile loaded the extension from this directory meanwhile, and the UUID it
            //     bound is the one the messages have to name, so the extension loads once more with that one.
            Err(UuidError::BoundMeanwhile(_)) if attempt == LoadAttempt::First => {
                return Self::load_attempt(directory, uuids, ui_locale, LoadAttempt::Last);
            }
            Err(error) => return Err(uuid_error(error)),
        }
        let mut display_name = ui_text::sanitize_ui_text(&manifest.name, ui_text::MAX_NAME_LENGTH);
        // NB: A name that shows nothing would leave the user nothing to tell the extension by.
        if display_name.is_empty() {
            display_name = id.clone();
        }
        Ok(Self {
            id,
            uuid,
            // NB: The browser loads only extensions in the format of Firefox.
            flavor: ExtensionFlavor::Firefox,
            root,
            files,
            manifest,
            manifest_json,
            messages,
            content_scripts,
            web_accessible_resources,
            display_name,
            is_new_to_profile,
        })
    }

    /// The name of the extension, in the user's locale.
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
            Background::Page { page, .. } => url_path_of(page),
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
        url_path: &str,
        access: ResourceAccess,
        requester: &Requester,
    ) -> Result<LocatedResource, ResourcePathError> {
        if url_path == GENERATED_BACKGROUND_PAGE_PATH
            && let Some(page) = self.generated_background_page()
        {
            if access != ResourceAccess::All {
                return Err(ResourcePathError::NotFound);
            }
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
        let resource = self.files.resolve(url_path)?;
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

/// The extensions that are loaded, and the UUIDs of the profile's extensions.
#[derive(Debug)]
pub struct ExtensionRegistry {
    // NB: If the file of UUIDs cannot be read, no extension loads, so that nothing is written over what it holds.
    uuids: Result<ExtensionUuids, String>,
    loaded_ids: HashSet<String>,
    ui_locale: String,
    /// The directory with the storage of each extension, by UUID, next to the file of UUIDs.
    storage_root: Option<PathBuf>,
}

impl ExtensionRegistry {
    pub fn new(uuids_path: Option<&Path>, ui_locale: &str) -> Self {
        Self {
            uuids: ExtensionUuids::load(uuids_path),
            loaded_ids: HashSet::new(),
            ui_locale: ui_locale.to_owned(),
            storage_root: uuids_path.and_then(Path::parent).map(|parent| parent.join("Storage")),
        }
    }

    /// The directory that keeps the storage of the extension with the UUID, if the registry keeps its UUIDs in a file.
    pub fn storage_directory(&self, uuid: &str) -> Option<PathBuf> {
        self.storage_root.as_ref().map(|root| root.join(uuid))
    }

    pub fn pin_uuid(&mut self, id: &str, uuid: &str) -> Result<(), String> {
        self.uuids.as_mut().map_err(|error| error.clone())?.pin(id, uuid)
    }

    /// Loads the extension in the directory, unless one with the same ID is loaded.
    pub fn load(&mut self, directory: &Path) -> Result<Extension, LoadError> {
        let uuids = self.uuids.as_mut().map_err(|error| LoadError::Uuid(error.clone()))?;
        let extension = Extension::load(directory, uuids, &self.ui_locale)?;
        if !self.loaded_ids.insert(extension.id.clone()) {
            return Err(LoadError::AlreadyLoaded(extension.id));
        }
        Ok(extension)
    }

    pub fn did_unload(&mut self, id: &str) {
        self.loaded_ids.remove(id);
    }

    /// Forgets the UUID of the extension with the ID and the directory it is bound to, which the user asked for. The
    /// browser deletes the rest of what it kept for the ID, so that nothing passes to the extension that loads with
    /// the ID next. Returns whether there was anything to forget.
    pub fn forget(&mut self, id: &str) -> Result<bool, String> {
        if self.loaded_ids.contains(id) {
            return Err(format!("The extension with the ID {id} is loaded"));
        }
        let uuids = self.uuids.as_mut().map_err(|error| error.clone())?;
        let storage_root = self.storage_root.as_ref();
        let forgotten = uuids.forget(id, |uuid| match storage_root {
            Some(root) => storage::delete_directory(&root.join(uuid)),
            None => Ok(()),
        })?;
        Ok(forgotten.is_some())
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
        assert!(first.is_new_to_profile);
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
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "page": "page#1.html" },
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

        let extension = registry().load(&path).unwrap();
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
}
