/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The content scripts that an extension registers as it runs, with scripting.registerContentScripts() or the
//! contentScripts.register() of Manifest V2, which go into the documents that are created later as those of
//! content_scripts do, in the documents that the extension has the host permission for. Those of the scripting API that
//! persist across sessions are kept in a file in the extension's storage directory, and those of contentScripts go away
//! with the page that registered them. The user scripts of userScripts.register() of Manifest V2 are kept with those of
//! contentScripts, and go away with their pages too.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/registerContentScripts
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts/register
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/register

mod user_scripts;
pub use user_scripts::UserScripts;

use std::path::{Path, PathBuf};

use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use serde_json::{Map, Value, json};

use super::content_scripts::{ContentScriptInjection, ContentScripts, matcher_of};
use super::manifest::{ContentScriptEntry, ContentScriptWorld, RunAt};
use super::profile_files::{self, MissingDirectory};
use super::registry::{ContentScript, ContentScriptFile, ProfileOwnership};
use super::resource_path::{self, ResourcePathError};
use super::tabs::{optional_bool, optional_is_user_style_sheet, optional_run_at, optional_string, optional_strings};
use super::web_request::DocumentKey;

/// The most content scripts that an extension may register, and the most bytes of their files.
pub const MAX_REGISTERED_CONTENT_SCRIPTS: usize = 1024;
const MAX_FILES_LENGTH: u64 = 64 * 1024 * 1024;

/// The most bytes of the IDs, match patterns, globs and names of files of the registered content scripts, which is far
/// more than an extension needs.
const MAX_REGISTRATIONS_LENGTH: u64 = 1024 * 1024;

/// The most scripts of one user script.
const MAX_FILES_PER_USER_SCRIPT: usize = 256;

/// What each script of a user script counts as, at the least, against the most bytes of the files, so that the files
/// that a document gets are few enough, however short each one is.
const MIN_USER_SCRIPT_FILE_LENGTH: u64 = 1024;

/// What registers a script: the content scripts of scripting and contentScripts, whose limits stay as they were for
/// what is saved, or userScripts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Registrar {
    ContentScripts,
    UserScripts,
}

fn counted_length(contents: &str, registrar: Registrar) -> u64 {
    let length = contents.len() as u64;
    match registrar {
        Registrar::ContentScripts => length,
        Registrar::UserScripts => length.max(MIN_USER_SCRIPT_FILE_LENGTH),
    }
}

/// The most bytes of the JSON of the metadata of a user script.
const MAX_USER_SCRIPT_METADATA_LENGTH: usize = 1024 * 1024;

/// The most bytes of the file that keeps the content scripts that persist across sessions.
const MAX_SAVED_LENGTH: u64 = 16 * 1024 * 1024;

const FILE_NAME: &str = "registered-content-scripts.json";

/// The scripts that a file keeps, and the configuration of the world of user scripts, if it has one.
type SavedScripts = (Vec<Value>, Option<Value>);

/// What the file keeps for the version: Some(None) for a file of another version, and None if there is no file.
fn read_version(file: &Path, version: &str) -> Option<Option<SavedScripts>> {
    let text = resource_path::read_at_most(file, MAX_SAVED_LENGTH).ok()?;
    let Ok(Value::Object(mut object)) = serde_json::from_slice::<Value>(&text) else {
        return Some(None);
    };
    if object.get("version") != Some(&json!(version)) {
        return Some(None);
    }
    match object.remove("scripts") {
        Some(Value::Array(saved)) => Some(Some((saved, object.remove("world")))),
        _ => Some(None),
    }
}

/// The registrations in the file, if it keeps those of the version. The browser that owns the profile marks a file of
/// another version as one of this version with none, so that a change back to that version does not bring them back.
/// NB: A file that cannot be marked stays as it is, and the next load of another version by the owner tries again.
fn read_saved(file: &Path, version: &str, ownership: ProfileOwnership) -> Option<SavedScripts> {
    // NB: No file is nothing to forget.
    if let Some(saved) = read_version(file, version)? {
        return Some(saved);
    }
    if ownership != ProfileOwnership::Owner {
        return None;
    }
    let _lock = profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Fail).ok()?;
    // NB: Another browser of the profile may have saved those of this version meanwhile.
    if let Some(saved) = read_version(file, version)? {
        return Some(saved);
    }
    let marked = json!({ "version": version, "scripts": [] }).to_string();
    let _ = profile_files::replace(file, marked.as_bytes(), MissingDirectory::Fail);
    None
}

/// Forgets the content scripts that the extension with the storage directory kept at another version than this one,
/// see read_saved(), for a version that registers none to persist.
pub fn forget_other_versions(storage_directory: &Path, version: &str, ownership: ProfileOwnership) {
    read_saved(&storage_directory.join(FILE_NAME), version, ownership);
}

/// The files of the extension, as the content scripts that it registers name them.
pub trait ExtensionFileSource {
    /// The path of the extension URL of the file that the text names, relative to the extension's root, if it names one.
    fn url_path_of(&self, text: &str) -> Option<String>;
    /// The text of the file with the path of an extension URL, if it is at most `max_length` bytes long.
    fn read(&self, url_path: &str, max_length: u64) -> Result<String, ResourcePathError>;
}

/// A content script as the extension registered it.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/RegisteredContentScript
#[derive(Clone, Debug, PartialEq)]
struct Registration {
    id: String,
    matches: Vec<String>,
    exclude_matches: Vec<String>,
    /// The files as the extension named them.
    js: Vec<String>,
    css: Vec<String>,
    all_frames: bool,
    match_origin_as_fallback: bool,
    run_at: RunAt,
    world: ContentScriptWorld,
    persist_across_sessions: bool,
    is_user_style_sheet: bool,
}

/// The strings of the array in the object, if it has one, as owned strings.
fn optional_owned_strings(object: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, String> {
    Ok(optional_strings(object, key)?.map(|strings| strings.into_iter().map(str::to_owned).collect()))
}

fn optional_world(object: &Map<String, Value>) -> Result<Option<ContentScriptWorld>, String> {
    match optional_string(object, "world")? {
        None => Ok(None),
        Some("ISOLATED") => Ok(Some(ContentScriptWorld::Isolated)),
        Some("MAIN") => Ok(Some(ContentScriptWorld::Main)),
        Some(world) => Err(format!("{world} is not a value of world")),
    }
}

fn id_of(object: &Map<String, Value>) -> Result<&str, String> {
    let id = optional_string(object, "id")?.ok_or("id is not a string")?;
    ensure_valid_id(id)?;
    Ok(id)
}

fn ensure_valid_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.starts_with('_') {
        return Err("Invalid content script id.".to_owned());
    }
    Ok(())
}

impl Registration {
    /// The registration that the object describes, with the values of the registration that it updates where it has
    /// none.
    fn parse(object: &Map<String, Value>, updated: Option<&Registration>) -> Result<Self, String> {
        let id = id_of(object)?.to_owned();
        let run_at = optional_run_at(object)?.unwrap_or(updated.map_or(RunAt::DocumentIdle, |updated| updated.run_at));
        let world =
            optional_world(object)?.unwrap_or(updated.map_or(ContentScriptWorld::Isolated, |updated| updated.world));
        let is_user_style_sheet =
            optional_is_user_style_sheet(object)?.unwrap_or(updated.is_some_and(|updated| updated.is_user_style_sheet));
        let strings = |key: &str, of_updated: fn(&Registration) -> &Vec<String>| -> Result<Vec<String>, String> {
            Ok(optional_owned_strings(object, key)?
                .or_else(|| updated.map(|updated| of_updated(updated).clone()))
                .unwrap_or_default())
        };
        let bool = |key: &str, of_updated: fn(&Registration) -> bool, default: bool| -> Result<bool, String> {
            Ok(optional_bool(object, key)?.unwrap_or_else(|| updated.map_or(default, of_updated)))
        };
        Ok(Self {
            id,
            matches: strings("matches", |updated| &updated.matches)?,
            exclude_matches: strings("excludeMatches", |updated| &updated.exclude_matches)?,
            js: strings("js", |updated| &updated.js)?,
            css: strings("css", |updated| &updated.css)?,
            all_frames: bool("allFrames", |updated| updated.all_frames, false)?,
            match_origin_as_fallback: bool(
                "matchOriginAsFallback",
                |updated| updated.match_origin_as_fallback,
                false,
            )?,
            run_at,
            world,
            persist_across_sessions: bool("persistAcrossSessions", |updated| updated.persist_across_sessions, true)?,
            is_user_style_sheet,
        })
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/RegisteredContentScript
    fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), json!(self.id));
        object.insert("allFrames".to_owned(), json!(self.all_frames));
        object.insert("matches".to_owned(), json!(self.matches));
        object.insert("matchOriginAsFallback".to_owned(), json!(self.match_origin_as_fallback));
        let run_at = match self.run_at {
            RunAt::DocumentStart => "document_start",
            RunAt::DocumentEnd => "document_end",
            RunAt::DocumentIdle => "document_idle",
        };
        object.insert("runAt".to_owned(), json!(run_at));
        let world = match self.world {
            ContentScriptWorld::Isolated => "ISOLATED",
            ContentScriptWorld::Main => "MAIN",
        };
        object.insert("world".to_owned(), json!(world));
        object.insert("persistAcrossSessions".to_owned(), json!(self.persist_across_sessions));
        let css_origin = if self.is_user_style_sheet { "user" } else { "author" };
        object.insert("cssOrigin".to_owned(), json!(css_origin));
        if !self.css.is_empty() {
            object.insert("css".to_owned(), json!(self.css));
        }
        if !self.exclude_matches.is_empty() {
            object.insert("excludeMatches".to_owned(), json!(self.exclude_matches));
        }
        if !self.js.is_empty() {
            object.insert("js".to_owned(), json!(self.js));
        }
        Value::Object(object)
    }

    /// The content script of the registration, with its files read within the budget, after the checks that registering
    /// it makes.
    fn content_script(&self, files: &dyn ExtensionFileSource, budget: &mut u64) -> Result<ContentScript, String> {
        if self.js.is_empty() && self.css.is_empty() {
            return Err("At least one js or css must be specified.".to_owned());
        }
        if self.matches.is_empty() {
            return Err("matches must be specified.".to_owned());
        }
        MatchPatternSet::parse_naming_invalid(self.matches.iter().map(String::as_str))?;
        MatchPatternSet::parse_naming_invalid(self.exclude_matches.iter().map(String::as_str))?;
        let mut read = |paths: &[String]| -> Result<Vec<ContentScriptFile>, String> {
            paths
                .iter()
                .map(|text| read_file(files, text, budget, Registrar::ContentScripts))
                .collect()
        };
        Ok(ContentScript {
            entry: ContentScriptEntry {
                matches: self.matches.clone(),
                exclude_matches: self.exclude_matches.clone(),
                include_globs: None,
                exclude_globs: None,
                js: self.js.clone(),
                css: self.css.clone(),
                run_at: self.run_at,
                world: self.world,
                all_frames: self.all_frames,
                match_about_blank: false,
                match_origin_as_fallback: self.match_origin_as_fallback,
            },
            js: read(&self.js)?,
            css: read(&self.css)?,
        })
    }
}

const FILES_TOO_LONG: &str = "The files of the registered content scripts are too long";

/// The file of the extension that the text names, with its path relative to the extension's root, if it fits in the
/// budget, which it then takes from.
fn read_file(
    files: &dyn ExtensionFileSource,
    text: &str,
    budget: &mut u64,
    registrar: Registrar,
) -> Result<ContentScriptFile, String> {
    let url_path = files
        .url_path_of(text)
        .ok_or_else(|| format!("{text} is not a file of the extension"))?;
    let contents = files.read(&url_path, *budget).map_err(|error| match error {
        ResourcePathError::TooLarge => FILES_TOO_LONG.to_owned(),
        _ => format!("The file {text} could not be read"),
    })?;
    *budget = budget
        .checked_sub(counted_length(&contents, registrar))
        .ok_or_else(|| FILES_TOO_LONG.to_owned())?;
    let path = url_path.strip_prefix('/').unwrap_or(&url_path).to_owned();
    Ok(ContentScriptFile { path, contents })
}

/// The bytes of the ID of the registered content script, and of its match patterns, globs and names of files.
fn registration_length(id: &str, entry: &ContentScriptEntry) -> u64 {
    let strings = entry
        .matches
        .iter()
        .chain(&entry.exclude_matches)
        .chain(entry.include_globs.iter().flatten())
        .chain(entry.exclude_globs.iter().flatten())
        .chain(&entry.js)
        .chain(&entry.css);
    strings.fold(id.len() as u64, |length, string| {
        length.saturating_add(string.len() as u64)
    })
}

/// The bytes of the files of the registered content script, and of the metadata of a user script.
fn files_length(entry: &Entry) -> u64 {
    let script = &entry.content_script;
    let registrar = if entry.user_script.is_some() {
        Registrar::UserScripts
    } else {
        Registrar::ContentScripts
    };
    let metadata_length = entry
        .user_script
        .as_ref()
        .map_or(0, |user_script| user_script.metadata_json.len() as u64);
    script
        .js
        .iter()
        .chain(&script.css)
        .map(|file| counted_length(&file.contents, registrar))
        .sum::<u64>()
        + metadata_length
}

fn registrations_of(entries: &[Entry]) -> impl Iterator<Item = &Registration> {
    entries.iter().filter_map(|entry| entry.registration.as_ref())
}

/// The registrations of the scripting API that persist across sessions.
fn persisting(entries: &[Entry]) -> impl Iterator<Item = &Registration> {
    registrations_of(entries).filter(|registration| registration.persist_across_sessions)
}

/// A registered content script.
#[derive(Clone)]
struct Entry {
    /// The ID that the scripting API names it with, or one that starts with "_" for a script of contentScripts.
    id: String,
    /// The page that registered it with contentScripts.register(), which it goes away with.
    owner: Option<DocumentKey>,
    /// The registration of the scripting API, if it is of that API.
    registration: Option<Registration>,
    is_user_style_sheet: bool,
    content_script: ContentScript,
    /// What a user script of userScripts.register() has of its own.
    user_script: Option<UserScript>,
}

/// A user script, which runs in a world of its own rather than in the world of the content scripts of its extension.
#[derive(Clone, Debug, PartialEq)]
pub struct UserScript {
    /// The number of its registration, which names its world.
    pub number: u64,
    /// The scriptMetadata that it was registered with, as JSON, or nothing if it has none.
    pub metadata_json: String,
}

/// The content scripts that an extension registered.
pub struct RegisteredContentScripts {
    entries: Vec<Entry>,
    matchers: ContentScripts,
    /// The file that keeps those that persist across sessions, if they are kept.
    file: Option<PathBuf>,
    /// The version of the extension, which the file keeps with them.
    version: String,
    /// The number of the next script of contentScripts.
    next_owned_id: u64,
    /// Whether the extension may register scripts with the scripting API, which those of contentScripts do not need.
    has_scripting: bool,
}

impl RegisteredContentScripts {
    /// The content scripts that the extension with the storage directory, at the version, registered in an earlier
    /// session, and that persist across sessions, if it may keep them. One whose files went away since is left out.
    // INTEROP: An extension whose version changed starts without the content scripts that it registered before, as in
    //          other browsers. One that was installed again starts without them too, as it gets a new storage directory.
    //          The browser that owns the profile deletes those of another version, so that they do not come back as the
    //          version changes back. Another browser leaves them to the owner.
    pub fn load(
        storage_directory: Option<PathBuf>,
        version: &str,
        ownership: ProfileOwnership,
        files: &dyn ExtensionFileSource,
    ) -> Self {
        let file = storage_directory.map(|directory| directory.join(FILE_NAME));
        let mut scripts = Self {
            entries: Vec::new(),
            matchers: ContentScripts::new([]),
            file,
            version: version.to_owned(),
            next_owned_id: 1,
            has_scripting: true,
        };
        let Some(file) = &scripts.file else {
            return scripts;
        };
        let Some((saved, _)) = read_saved(file, version, ownership) else {
            return scripts;
        };
        let mut budget = MAX_FILES_LENGTH;
        let mut registrations_length = 0u64;
        for object in saved.iter().filter_map(Value::as_object) {
            if scripts.entries.len() >= MAX_REGISTERED_CONTENT_SCRIPTS {
                break;
            }
            let Ok(registration) = Registration::parse(object, None) else {
                continue;
            };
            if scripts.position_of(&registration.id).is_some() {
                continue;
            }
            let Ok(content_script) = registration.content_script(files, &mut budget) else {
                continue;
            };
            registrations_length += registration_length(&registration.id, &content_script.entry);
            if registrations_length > MAX_REGISTRATIONS_LENGTH {
                break;
            }
            scripts.entries.push(Entry {
                id: registration.id.clone(),
                owner: None,
                is_user_style_sheet: registration.is_user_style_sheet,
                registration: Some(registration),
                content_script,
                user_script: None,
            });
        }
        scripts.matchers = ContentScripts::new(scripts.entries.iter().map(|entry| &entry.content_script.entry));
        scripts
    }

    /// Runs the function of the scripting API that registers, gets, updates or unregisters content scripts, with its
    /// arguments, and answers the JSON of its result.
    pub fn handle(
        &mut self,
        function: &str,
        arguments: &[Value],
        files: &dyn ExtensionFileSource,
    ) -> Result<String, String> {
        let argument = arguments.first().unwrap_or(&Value::Null);
        if arguments.len() > 1 {
            return Err("Wrong number of arguments".to_owned());
        }
        match function {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/registerContentScripts
            "registerContentScripts" => {
                let mut entries = self.entries.clone();
                let mut budget = self.files_budget();
                let first_added = entries.len();
                for object in Self::objects_of(argument)? {
                    let registration = Registration::parse(object, None)?;
                    if self.position_of(&registration.id).is_some() {
                        return Err(format!(
                            "Content script with id \"{}\" is already registered.",
                            registration.id
                        ));
                    }
                    if entries[first_added..].iter().any(|entry| entry.id == registration.id) {
                        return Err(format!(
                            "Script ID \"{}\" found more than once in 'scripts' array.",
                            registration.id
                        ));
                    }
                    let content_script = registration.content_script(files, &mut budget)?;
                    entries.push(Entry {
                        id: registration.id.clone(),
                        owner: None,
                        is_user_style_sheet: registration.is_user_style_sheet,
                        registration: Some(registration),
                        content_script,
                        user_script: None,
                    });
                }
                self.replace(entries)?;
                Ok("null".to_owned())
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/getRegisteredContentScripts
            "getRegisteredContentScripts" => {
                let ids = Self::ids_of(argument)?;
                let scripts: Vec<Value> = self
                    .registrations()
                    .filter(|registration| ids.as_ref().is_none_or(|ids| ids.contains(&registration.id)))
                    .map(Registration::to_json)
                    .collect();
                Ok(Value::Array(scripts).to_string())
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/updateContentScripts
            "updateContentScripts" => {
                let mut entries = self.entries.clone();
                let mut budget = self.files_budget();
                let mut updated_ids = Vec::new();
                for object in Self::objects_of(argument)? {
                    let id = id_of(object)?;
                    let (position, updated) = self
                        .position_of(id)
                        .and_then(|position| Some((position, self.entries[position].registration.as_ref()?)))
                        .ok_or_else(|| format!("Content script with id \"{id}\" does not exist."))?;
                    if updated_ids.contains(&id) {
                        return Err(format!("Script ID \"{id}\" found more than once in 'scripts' array."));
                    }
                    updated_ids.push(id);
                    let registration = Registration::parse(object, Some(updated))?;
                    let entry = &mut entries[position];
                    // NB: The files of the script that the update replaces no longer count.
                    budget = budget.saturating_add(files_length(entry));
                    entry.content_script = registration.content_script(files, &mut budget)?;
                    entry.is_user_style_sheet = registration.is_user_style_sheet;
                    entry.registration = Some(registration);
                }
                self.replace(entries)?;
                Ok("null".to_owned())
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/unregisterContentScripts
            "unregisterContentScripts" => {
                let ids = Self::ids_of(argument)?;
                if let Some(ids) = &ids {
                    for id in ids {
                        ensure_valid_id(id)?;
                        if self.position_of(id).is_none() {
                            return Err(format!("Content script with id \"{id}\" does not exist."));
                        }
                    }
                }
                let mut entries = self.entries.clone();
                entries.retain(|entry| {
                    entry.registration.is_none() || ids.as_ref().is_some_and(|ids| !ids.contains(&entry.id))
                });
                self.replace(entries)?;
                Ok("null".to_owned())
            }
            _ => Err(format!("scripting.{function}() is not supported")),
        }
    }

    /// Runs the function of contentScripts that the page of the extension called, with its arguments, given whether the
    /// host permissions of the extension grant the hosts of a match pattern, and answers the JSON of its result.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts
    pub fn handle_content_scripts(
        &mut self,
        owner: DocumentKey,
        function: &str,
        arguments: &[Value],
        files: &dyn ExtensionFileSource,
        grants_hosts_of: impl Fn(&str) -> bool,
    ) -> Result<String, String> {
        match (function, arguments) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts/register
            ("register", [Value::Object(options)]) => {
                let mut budget = self.files_budget();
                let (content_script, is_user_style_sheet) =
                    Self::content_script_of_options(options, files, &mut budget, Registrar::ContentScripts)?;
                for pattern in &content_script.entry.matches {
                    if !grants_hosts_of(pattern) {
                        return Err(format!("Permission denied to register a content script for {pattern}"));
                    }
                }
                let id = format!("_contentScripts.{}", self.next_owned_id);
                let mut entries = self.entries.clone();
                entries.push(Entry {
                    id: id.clone(),
                    owner: Some(owner),
                    registration: None,
                    is_user_style_sheet,
                    content_script,
                    user_script: None,
                });
                self.replace(entries)?;
                self.next_owned_id += 1;
                Ok(json!(id).to_string())
            }
            ("register", [_]) => Err("The options are not an object".to_owned()),
            // NB: A script that is gone, or of another page, is not there to be unregistered.
            ("unregister", [Value::String(id)]) => {
                if let Some(position) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == *id && entry.owner == Some(owner) && entry.user_script.is_none())
                {
                    let mut entries = self.entries.clone();
                    entries.remove(position);
                    self.replace(entries)?;
                }
                Ok("null".to_owned())
            }
            ("register" | "unregister", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("contentScripts.{function}() is not supported")),
        }
    }

    /// Runs the function of userScripts of Manifest V2 that a page of the extension called, which registers user
    /// scripts that go away with the page, and answers the JSON of its result.
    pub fn handle_user_scripts(
        &mut self,
        owner: DocumentKey,
        function: &str,
        arguments: &[Value],
        files: &dyn ExtensionFileSource,
        grants_hosts_of: impl Fn(&str) -> bool,
    ) -> Result<String, String> {
        match (function, arguments) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/register
            ("register", [Value::Object(options)]) => {
                if !options
                    .get("js")
                    .and_then(Value::as_array)
                    .is_some_and(|js| !js.is_empty())
                {
                    return Err("js must be a list of at least one script".to_owned());
                }
                if !options
                    .get("matches")
                    .and_then(Value::as_array)
                    .is_some_and(|matches| !matches.is_empty())
                {
                    return Err("matches must be a list of at least one match pattern".to_owned());
                }
                // NB: A user script has no style sheets, and runs in a world of its own.
                let mut known_options = Map::new();
                for key in [
                    "js",
                    "matches",
                    "excludeMatches",
                    "includeGlobs",
                    "excludeGlobs",
                    "allFrames",
                    "matchAboutBlank",
                    "runAt",
                    "cookieStoreId",
                ] {
                    if let Some(value) = options.get(key) {
                        known_options.insert(key.to_owned(), value.clone());
                    }
                }
                // NB: A script without metadata has none, rather than null.
                let metadata_json = options.get("scriptMetadata").map_or_else(String::new, Value::to_string);
                if metadata_json.len() > MAX_USER_SCRIPT_METADATA_LENGTH {
                    return Err("scriptMetadata is too long".to_owned());
                }
                let mut budget = self
                    .files_budget()
                    .checked_sub(metadata_json.len() as u64)
                    .ok_or_else(|| FILES_TOO_LONG.to_owned())?;
                let (content_script, _) =
                    Self::content_script_of_options(&known_options, files, &mut budget, Registrar::UserScripts)?;
                for pattern in &content_script.entry.matches {
                    if !grants_hosts_of(pattern) {
                        return Err(format!("Permission denied to register a user script for {pattern}"));
                    }
                }
                let number = self.next_owned_id;
                let id = format!("_userScripts.{number}");
                let mut entries = self.entries.clone();
                entries.push(Entry {
                    id: id.clone(),
                    owner: Some(owner),
                    registration: None,
                    is_user_style_sheet: false,
                    content_script,
                    user_script: Some(UserScript { number, metadata_json }),
                });
                self.replace(entries)?;
                self.next_owned_id += 1;
                Ok(json!(id).to_string())
            }
            ("register", [_]) => Err("The options are not an object".to_owned()),
            // NB: A script that is gone, or of another page, is not there to be unregistered.
            ("unregister", [Value::String(id)]) => {
                if let Some(position) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == *id && entry.owner == Some(owner) && entry.user_script.is_some())
                {
                    let mut entries = self.entries.clone();
                    entries.remove(position);
                    self.replace(entries)?;
                }
                Ok("null".to_owned())
            }
            ("register" | "unregister", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("userScripts.{function}() is not supported")),
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts/RegisteredContentScriptOptions
    fn content_script_of_options(
        options: &Map<String, Value>,
        files: &dyn ExtensionFileSource,
        budget: &mut u64,
        registrar: Registrar,
    ) -> Result<(ContentScript, bool), String> {
        let matches = optional_owned_strings(options, "matches")?.ok_or("matches is not a list of strings")?;
        let run_at = optional_run_at(options)?.unwrap_or(RunAt::DocumentIdle);
        let world = optional_world(options)?.unwrap_or(ContentScriptWorld::Isolated);
        let is_user_style_sheet = optional_is_user_style_sheet(options)?.unwrap_or(false);
        // NB: The browser has no containers, so the only cookie store is the default one.
        match options.get("cookieStoreId") {
            None | Some(Value::Null) => {}
            Some(Value::String(id)) if id == "firefox-default" => {}
            Some(Value::Array(ids)) if ids.iter().all(|id| id == "firefox-default") => {}
            Some(_) => return Err("Invalid cookieStoreId".to_owned()),
        }
        // NB: Each script and style sheet is a file of the extension or code, whose URL is that of the extension.
        let mut sources = |key: &str| -> Result<(Vec<String>, Vec<ContentScriptFile>), String> {
            let Some(values) = options.get(key).filter(|value| !value.is_null()) else {
                return Ok(Default::default());
            };
            let values = values.as_array().ok_or_else(|| format!("{key} is not a list"))?;
            if registrar == Registrar::UserScripts && values.len() > MAX_FILES_PER_USER_SCRIPT {
                return Err(format!("{key} has too many entries"));
            }
            let mut names = Vec::new();
            let mut read = Vec::new();
            for value in values {
                let object = value
                    .as_object()
                    .ok_or_else(|| format!("{key} is not a list of objects"))?;
                match (optional_string(object, "file")?, optional_string(object, "code")?) {
                    (Some(file), None) => {
                        names.push(file.to_owned());
                        read.push(read_file(files, file, budget, registrar)?);
                    }
                    (None, Some(code)) => {
                        *budget = budget
                            .checked_sub(counted_length(code, registrar))
                            .ok_or_else(|| FILES_TOO_LONG.to_owned())?;
                        names.push(String::new());
                        read.push(ContentScriptFile {
                            path: String::new(),
                            contents: code.to_owned(),
                        });
                    }
                    _ => return Err(format!("Each entry of {key} must have either file or code")),
                }
            }
            Ok((names, read))
        };
        let (js_names, js) = sources("js")?;
        let (css_names, css) = sources("css")?;
        let entry = ContentScriptEntry {
            matches,
            exclude_matches: optional_owned_strings(options, "excludeMatches")?.unwrap_or_default(),
            include_globs: optional_owned_strings(options, "includeGlobs")?,
            exclude_globs: optional_owned_strings(options, "excludeGlobs")?,
            js: js_names,
            css: css_names,
            run_at,
            world,
            all_frames: optional_bool(options, "allFrames")?.unwrap_or(false),
            match_about_blank: optional_bool(options, "matchAboutBlank")?.unwrap_or(false),
            match_origin_as_fallback: optional_bool(options, "matchOriginAsFallback")?.unwrap_or(false),
        };
        matcher_of(&entry)?;
        Ok((ContentScript { entry, js, css }, is_user_style_sheet))
    }

    /// Forgets the scripts of contentScripts whose pages are not among the documents.
    pub fn retain_owners(&mut self, documents: &[DocumentKey]) {
        self.retain_owners_where(|entry| entry.owner.is_none_or(|owner| documents.contains(&owner)));
    }

    fn retain_owners_where(&mut self, is_kept: impl Fn(&Entry) -> bool) {
        if self.entries.iter().all(&is_kept) {
            return;
        }
        self.entries.retain(is_kept);
        self.matchers = ContentScripts::new(self.entries.iter().map(|entry| &entry.content_script.entry));
    }

    pub fn has_scripting(&self) -> bool {
        self.has_scripting
    }

    /// Makes the scripts follow the scripting permission, which the extension was granted or gave up, as if the store
    /// were loaded now: with `loaded`, as load() makes it with the permission, those of the scripting API come back as
    /// they were kept; without it, they go away. The scripts of contentScripts stay.
    pub fn scripting_permission_did_change(&mut self, loaded: Option<Self>) {
        self.has_scripting = loaded.is_some();
        let Some(loaded) = loaded else {
            self.file = None;
            self.retain_owners_where(|entry| entry.owner.is_some());
            return;
        };
        let mut entries = loaded.entries;
        entries.extend(self.entries.iter().filter(|entry| entry.owner.is_some()).cloned());
        // NB: Those kept in the file are left out if they do not fit with those of the pages, as those are in use. They
        //     are as the file has them, so they come back without a write, which could fail.
        self.file = None;
        let _ = self.replace(entries);
        self.file = loaded.file;
    }

    /// Whether a page of the extension registered a script with contentScripts.register() that is still there.
    pub fn has_scripts_of_pages(&self) -> bool {
        self.entries.iter().any(|entry| entry.owner.is_some())
    }

    fn registrations(&self) -> impl Iterator<Item = &Registration> {
        registrations_of(&self.entries)
    }

    fn position_of(&self, id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.registration.is_some() && entry.id == id)
    }

    fn objects_of(argument: &Value) -> Result<Vec<&Map<String, Value>>, String> {
        let Value::Array(scripts) = argument else {
            return Err("The scripts are not a list".to_owned());
        };
        if scripts.len() > MAX_REGISTERED_CONTENT_SCRIPTS {
            return Err("Too many content scripts are registered".to_owned());
        }
        scripts
            .iter()
            .map(|script| script.as_object().ok_or_else(|| "A script is not an object".to_owned()))
            .collect()
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/ContentScriptFilter
    fn ids_of(filter: &Value) -> Result<Option<Vec<String>>, String> {
        match filter {
            Value::Null => Ok(None),
            Value::Object(filter) => optional_owned_strings(filter, "ids"),
            _ => Err("The filter is not an object".to_owned()),
        }
    }

    /// The bytes that the files of more content scripts may have.
    fn files_budget(&self) -> u64 {
        let length: u64 = self.entries.iter().map(files_length).sum();
        MAX_FILES_LENGTH.saturating_sub(length)
    }

    /// Takes the content scripts over, if they are not too many and their files not too long, and keeps those that
    /// persist across sessions.
    fn replace(&mut self, entries: Vec<Entry>) -> Result<(), String> {
        if entries.len() > MAX_REGISTERED_CONTENT_SCRIPTS {
            return Err("Too many content scripts are registered".to_owned());
        }
        if entries.iter().map(files_length).sum::<u64>() > MAX_FILES_LENGTH {
            return Err(FILES_TOO_LONG.to_owned());
        }
        if entries
            .iter()
            .map(|entry| registration_length(&entry.id, &entry.content_script.entry))
            .sum::<u64>()
            > MAX_REGISTRATIONS_LENGTH
        {
            return Err("The registered content scripts are too long".to_owned());
        }
        // NB: Only a change of those that persist across sessions writes the file, so that no other change fails as the
        //     file cannot be written.
        if let Some(file) = &self.file
            && !persisting(&entries).eq(persisting(&self.entries))
        {
            let saved = json!({
                "version": self.version,
                "scripts": Value::Array(persisting(&entries).map(Registration::to_json).collect()),
            })
            .to_string();
            // NB: What is kept must load again, which a file longer than load() reads would not.
            if saved.len() as u64 > MAX_SAVED_LENGTH {
                return Err("The registered content scripts are too long".to_owned());
            }
            let lock_path = file.with_extension("json.lock");
            let _lock = profile_files::lock(&lock_path, MissingDirectory::Create)?;
            profile_files::replace(file, saved.as_bytes(), MissingDirectory::Create)
                .map_err(|error| format!("The content scripts could not be kept: {error}"))?;
        }
        self.matchers = ContentScripts::new(entries.iter().map(|entry| &entry.content_script.entry));
        self.entries = entries;
        Ok(())
    }

    pub fn for_each_file_of_document<'a>(
        &'a self,
        url: &str,
        principal_url: Option<&str>,
        fallback_url: Option<&str>,
        is_top_level: bool,
        may_go_into: impl Fn(&str, bool) -> bool,
        mut on_file: impl FnMut(ContentScriptInjection, ContentScriptWorld, Option<&'a UserScript>, &'a ContentScriptFile),
    ) {
        let matching = self.matchers.matching_entries(url, principal_url, is_top_level);
        let matching_fallback = fallback_url.map(|fallback_url| {
            (
                fallback_url,
                self.matchers.matching_entries(fallback_url, None, is_top_level),
            )
        });
        for (index, (entry, matches)) in self.entries.iter().zip(matching).enumerate() {
            let script = &entry.content_script;
            let match_about_blank = script.entry.match_about_blank || script.entry.match_origin_as_fallback;
            let goes_in = matches && may_go_into(url, match_about_blank);
            let goes_in_by_fallback = || {
                script.entry.match_origin_as_fallback
                    && matching_fallback.as_ref().is_some_and(|(fallback_url, matching)| {
                        matching[index] && may_go_into(fallback_url, match_about_blank)
                    })
            };
            if !goes_in && !goes_in_by_fallback() {
                continue;
            }
            let style_sheet = if entry.is_user_style_sheet {
                ContentScriptInjection::UserStyleSheet
            } else {
                ContentScriptInjection::StyleSheet
            };
            for file in &script.css {
                on_file(style_sheet, script.entry.world, None, file);
            }
            let injection = match script.entry.run_at {
                RunAt::DocumentStart => ContentScriptInjection::DocumentStart,
                RunAt::DocumentEnd => ContentScriptInjection::DocumentEnd,
                RunAt::DocumentIdle => ContentScriptInjection::DocumentIdle,
            };
            for file in &script.js {
                on_file(injection, script.entry.world, entry.user_script.as_ref(), file);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_scripts_and_their_world_last_for_one_extension_version() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("user-scripts");
        let load = |version| UserScripts::load(Some(directory.path.clone()), version, ProfileOwnership::Owner, &Files);
        let mut scripts = load("1");
        let script = json!({"id":"shared","matches":["<all_urls>"],"js":[{"file":"one.js"},{"code":"void 0"}]});
        let world = json!({"csp":"script-src 'unsafe-eval'","messaging":true});
        scripts.handle("register", &[json!([script])], &Files).unwrap();
        scripts
            .handle("configureWorld", std::slice::from_ref(&world), &Files)
            .unwrap();
        let mut restored = load("1");
        assert_eq!(restored.world, world);
        let listed: Value = serde_json::from_str(&restored.handle("getScripts", &[], &Files).unwrap()).unwrap();
        assert_eq!(listed[0]["id"], "shared");
        assert_eq!(listed[0]["js"], script["js"]);
        for version in ["2", "1"] {
            let mut next = load(version);
            assert_eq!(next.handle("getScripts", &[], &Files).unwrap(), "[]");
            assert_eq!(next.world, json!({}));
        }
    }

    #[test]
    fn user_scripts_of_two_browsers_of_a_profile_are_all_kept() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("user-scripts");
        let load = |ownership| UserScripts::load(Some(directory.path.clone()), "1", ownership, &Files);
        let script = |id| json!([{"id":id,"matches":["<all_urls>"],"js":[{"file":"one.js"}]}]);
        let ids = |scripts: &mut UserScripts| -> Vec<String> {
            let listed = scripts.handle("getScripts", &[], &Files).unwrap();
            let listed: Vec<Value> = serde_json::from_str(&listed).unwrap();
            listed
                .iter()
                .map(|entry| entry["id"].as_str().unwrap().to_owned())
                .collect()
        };
        let mut owner = load(ProfileOwnership::Owner);
        owner.handle("register", &[script("removed")], &Files).unwrap();
        let mut other = load(ProfileOwnership::NotOwner);
        owner.handle("unregister", &[], &Files).unwrap();
        owner.handle("register", &[script("added")], &Files).unwrap();
        other
            .handle("configureWorld", &[json!({"messaging":true})], &Files)
            .unwrap();
        assert_eq!(ids(&mut other), ["added"]);
        owner.handle("register", &[script("last")], &Files).unwrap();
        assert_eq!(owner.world, json!({"messaging":true}));

        let mut restarted = load(ProfileOwnership::Owner);
        assert_eq!(ids(&mut restarted), ["added", "last"]);
        assert_eq!(restarted.world, json!({"messaging":true}));
        assert!(other.handle("register", &[script("last")], &Files).is_err());
    }

    #[test]
    fn user_scripts_of_another_version_in_another_browser_are_kept() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("user-scripts");
        let load = |version, ownership| UserScripts::load(Some(directory.path.clone()), version, ownership, &Files);
        let script = |id| json!([{"id":id,"matches":["<all_urls>"],"js":[{"file":"one.js"}]}]);
        let ids = |scripts: &mut UserScripts| {
            let listed = scripts.handle("getScripts", &[], &Files).unwrap();
            let listed: Value = serde_json::from_str(&listed).unwrap();
            listed
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["id"].clone())
                .collect::<Vec<_>>()
        };
        load("1", ProfileOwnership::Owner)
            .handle("register", &[script("old")], &Files)
            .unwrap();
        let mut other = load("1", ProfileOwnership::NotOwner);
        load("2", ProfileOwnership::Owner)
            .handle("register", &[script("new")], &Files)
            .unwrap();

        other.handle("register", &[script("late")], &Files).unwrap();
        other
            .handle("configureWorld", &[json!({"messaging":true})], &Files)
            .unwrap();
        other.handle("unregister", &[json!({"ids":["old"]})], &Files).unwrap();
        assert_eq!(ids(&mut other), ["late"]);

        let mut restarted = load("2", ProfileOwnership::Owner);
        assert_eq!(ids(&mut restarted), ["new"]);
        assert_eq!(restarted.world, json!({}));
    }

    #[test]
    fn user_scripts_are_kept_after_those_of_another_version_could_not_be_forgotten() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("user-scripts");
        let load = |version| UserScripts::load(Some(directory.path.clone()), version, ProfileOwnership::Owner, &Files);
        let script = |id| json!([{"id":id,"matches":["<all_urls>"],"js":[{"file":"one.js"}]}]);
        load("1").handle("register", &[script("old")], &Files).unwrap();

        let lock_path = directory.path.join("user-scripts.json.lock");
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::create_dir(&lock_path).unwrap();
        let mut updated = load("2");
        std::fs::remove_dir(&lock_path).unwrap();
        updated.handle("register", &[script("new")], &Files).unwrap();

        let listed = load("2").handle("getScripts", &[], &Files).unwrap();
        let listed: Value = serde_json::from_str(&listed).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["id"], "new");
    }

    #[test]
    fn user_scripts_go_into_documents_that_matches_or_include_globs_match() {
        let mut scripts = UserScripts::load(None, "1", ProfileOwnership::Owner, &Files);
        let js = json!([{"file":"one.js"}]);
        let mut register = |script: Value| scripts.handle("register", &[json!([script])], &Files);
        assert!(register(json!({"id":"none","js":js})).is_err());
        assert!(register(json!({"id":"empty","matches":[],"includeGlobs":[],"js":js})).is_err());
        assert!(register(json!({"id":"no-js","includeGlobs":["*"]})).is_err());
        register(json!({
            "id":"both","matches":["https://a.example/*"],"includeGlobs":["https://b.example/*"],
            "excludeMatches":["*://*/private/*"],"excludeGlobs":["*skip*"],"js":js,
        }))
        .unwrap();
        register(json!({"id":"globs","includeGlobs":["*c.example*"],"js":js})).unwrap();
        register(json!({"id":"matches","matches":["https://d.example/*"],"includeGlobs":[],"js":js})).unwrap();
        for (url, expected) in [
            ("https://a.example/", 1),
            ("https://b.example/", 1),
            ("https://a.example/private/", 0),
            ("https://b.example/private/", 0),
            ("https://a.example/skip", 0),
            ("https://b.example/skip", 0),
            ("https://c.example/", 1),
            ("https://d.example/", 1),
            ("https://e.example/", 0),
            ("data:text/html,c.example", 0),
            ("moz-extension://c.example/", 0),
        ] {
            let mut count = 0;
            scripts.for_each_file_of_document(url, true, |_, _, _| count += 1);
            assert_eq!(count, expected, "{url}");
        }
    }

    #[test]
    fn a_saved_user_script_whose_file_is_missing_is_left_out() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("user-scripts");
        let load = || UserScripts::load(Some(directory.path.clone()), "1", ProfileOwnership::Owner, &Files);
        let script = |id, file| json!({"id":id,"matches":["<all_urls>"],"js":[{"file":file}]});
        load()
            .handle(
                "register",
                &[json!([
                    script("first", "one.js"),
                    script("gone", "gone.js"),
                    script("last", "two.js")
                ])],
                &Files,
            )
            .unwrap();
        let saved = directory.path.join("user-scripts.json");
        let contents = std::fs::read_to_string(&saved).unwrap();
        std::fs::write(&saved, contents.replace("gone.js", "missing.js")).unwrap();
        let listed: Value = serde_json::from_str(&load().handle("getScripts", &[], &Files).unwrap()).unwrap();
        let ids: Vec<_> = listed.as_array().unwrap().iter().map(|entry| &entry["id"]).collect();
        assert_eq!(ids, ["first", "last"]);
    }

    struct Files;

    impl ExtensionFileSource for Files {
        fn url_path_of(&self, text: &str) -> Option<String> {
            if text.contains("://") {
                return None;
            }
            Some(format!("/{}", text.trim_start_matches('/')))
        }
        fn read(&self, url_path: &str, max_length: u64) -> Result<String, ResourcePathError> {
            if url_path == "/missing.js" {
                return Err(ResourcePathError::NotFound);
            }
            // NB: The file /long.js is 4 MiB long.
            let contents = if url_path == "/long.js" {
                " ".repeat(4 * 1024 * 1024)
            } else {
                format!("// {url_path}")
            };
            if contents.len() as u64 > max_length {
                return Err(ResourcePathError::TooLarge);
            }
            Ok(contents)
        }
    }

    fn scripts() -> RegisteredContentScripts {
        RegisteredContentScripts::load(None, "1", ProfileOwnership::Owner, &Files)
    }

    fn call(scripts: &mut RegisteredContentScripts, function: &str, argument: Value) -> Result<String, String> {
        scripts.handle(function, &[argument], &Files)
    }

    fn files_of(scripts: &RegisteredContentScripts, url: &str) -> Vec<String> {
        let mut files = Vec::new();
        scripts.for_each_file_of_document(
            url,
            None,
            None,
            true,
            |_, _| true,
            |injection, world, user_script, file| {
                let user_script = user_script.map_or(String::new(), |user_script| {
                    format!(" user script {} {}", user_script.number, user_script.metadata_json)
                });
                files.push(format!("{injection:?} {world:?} {}{user_script}", file.path));
            },
        );
        files
    }

    #[test]
    fn registered_scripts_go_into_matching_documents() {
        let mut scripts = scripts();
        let registered = call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "a", "matches": ["https://a.example/*"], "excludeMatches": ["https://a.example/no/*"],
                    "js": ["a.js", "/b.js"], "css": ["a.css"], "cssOrigin": "user", "runAt": "document_start",
                    "world": "MAIN", "persistAcrossSessions": false}]),
        );
        assert_eq!(registered, Ok("null".to_owned()));
        assert_eq!(
            files_of(&scripts, "https://a.example/page"),
            vec![
                "UserStyleSheet Main a.css",
                "DocumentStart Main a.js",
                "DocumentStart Main b.js"
            ]
        );
        assert!(files_of(&scripts, "https://a.example/no/page").is_empty());
        assert!(files_of(&scripts, "https://b.example/").is_empty());
        let got: Value =
            serde_json::from_str(&call(&mut scripts, "getRegisteredContentScripts", Value::Null).unwrap()).unwrap();
        assert_eq!(
            got,
            json!([{"id": "a", "allFrames": false, "matches": ["https://a.example/*"],
                       "excludeMatches": ["https://a.example/no/*"], "matchOriginAsFallback": false,
                       "runAt": "document_start", "world": "MAIN", "persistAcrossSessions": false,
                       "cssOrigin": "user", "js": ["a.js", "/b.js"], "css": ["a.css"]}])
        );
    }

    #[test]
    fn registrations_are_bounded_in_length() {
        let mut scripts = scripts();
        let patterns = |count: usize| -> Vec<String> {
            (0..count)
                .map(|index| format!("https://a.example/{index}/{}", "a".repeat(4000)))
                .collect()
        };
        let register = |scripts: &mut RegisteredContentScripts, id: &str, count: usize| {
            call(
                scripts,
                "registerContentScripts",
                json!([{"id": id, "matches": patterns(count), "js": ["a.js"]}]),
            )
        };
        let too_long = Err("The registered content scripts are too long".to_owned());
        assert_eq!(register(&mut scripts, "a", 300), too_long);
        // NB: Each call fits, but together they do not.
        assert_eq!(register(&mut scripts, "a", 150), Ok("null".to_owned()));
        assert_eq!(register(&mut scripts, "b", 150), too_long);
        assert_eq!(
            call(&mut scripts, "getRegisteredContentScripts", json!({"ids": ["b"]})),
            Ok("[]".to_owned())
        );
    }

    #[test]
    fn registered_scripts_distinguish_blank_matching_from_origin_fallback() {
        let mut scripts = scripts();
        for (option, file) in [("matchAboutBlank", "blank.js"), ("matchOriginAsFallback", "origin.js")] {
            let options =
                json!({"matches": ["https://a.example/*"], "js": [{"file": file}], "allFrames": true, (option): true});
            scripts
                .handle_content_scripts((1, 1), "register", &[options], &Files, |_| true)
                .unwrap();
        }
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{
                "id": "fallback", "matches": ["https://a.example/*"], "js": ["registered.js"],
                "allFrames": true, "matchOriginAsFallback": true
            }]),
        )
        .unwrap();
        let files = |url, principal_url, fallback_url| {
            let mut paths = vec![];
            scripts.for_each_file_of_document(
                url,
                principal_url,
                fallback_url,
                false,
                |effective, _| effective == url || Some(effective) == fallback_url,
                |_, _, _, file| paths.push(file.path.as_str()),
            );
            paths
        };
        for url in ["about:blank", "about:srcdoc"] {
            assert_eq!(
                files(url, Some("https://a.example/page"), None),
                ["blank.js", "origin.js", "registered.js"]
            );
            assert_eq!(
                files(url, Some("https://a.example/page"), Some("https://a.example/")),
                ["blank.js", "origin.js", "registered.js"]
            );
            assert_eq!(
                files(url, Some("blob:https://a.example/id"), Some("https://a.example/")),
                ["origin.js", "registered.js"]
            );
            assert_eq!(
                files(url, None, Some("https://a.example/")),
                ["origin.js", "registered.js"]
            );
        }
        for url in ["data:text/html,hello", "blob:https://a.example/id"] {
            assert!(files_of(&scripts, url).is_empty());
            assert!(files(url, None, Some("https://b.example/")).is_empty());
            assert_eq!(
                files(url, None, Some("https://a.example/")),
                ["origin.js", "registered.js"]
            );
        }
    }

    #[test]
    fn scripts_of_pages_go_away_with_their_pages() {
        const PAGE: DocumentKey = (1, 1);
        const OTHER_PAGE: DocumentKey = (1, 2);
        let mut scripts = scripts();
        let register = |scripts: &mut RegisteredContentScripts, page, options: Value| {
            scripts.handle_content_scripts(page, "register", &[options], &Files, |pattern| {
                pattern.starts_with("https://a.example/")
            })
        };
        let id = register(
            &mut scripts,
            PAGE,
            json!({"matches": ["https://a.example/*"], "js": [{"code": "1"}, {"file": "a.js"}]}),
        )
        .unwrap();
        register(
            &mut scripts,
            OTHER_PAGE,
            json!({"matches": ["https://a.example/*"], "css": [{"file": "a.css"}], "cssOrigin": "user"}),
        )
        .unwrap();
        assert_eq!(
            register(
                &mut scripts,
                PAGE,
                json!({"matches": ["https://b.example/*"], "js": [{"code": "1"}]})
            ),
            Err("Permission denied to register a content script for https://b.example/*".to_owned())
        );
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec![
                "DocumentIdle Isolated ",
                "DocumentIdle Isolated a.js",
                "UserStyleSheet Isolated a.css"
            ]
        );
        // NB: The scripting API neither lists nor unregisters them.
        assert_eq!(
            call(&mut scripts, "getRegisteredContentScripts", Value::Null),
            Ok("[]".to_owned())
        );
        call(&mut scripts, "unregisterContentScripts", Value::Null).unwrap();
        assert!(scripts.has_scripts_of_pages());

        // A page unregisters only its own scripts.
        let id: Value = serde_json::from_str(&id).unwrap();
        scripts
            .handle_content_scripts(OTHER_PAGE, "unregister", &[id.clone()], &Files, |_| true)
            .unwrap();
        assert_eq!(files_of(&scripts, "https://a.example/").len(), 3);
        scripts
            .handle_content_scripts(PAGE, "unregister", &[id], &Files, |_| true)
            .unwrap();
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec!["UserStyleSheet Isolated a.css"]
        );

        scripts.retain_owners(&[PAGE]);
        assert!(files_of(&scripts, "https://a.example/").is_empty());
        assert!(!scripts.has_scripts_of_pages());
    }

    #[test]
    fn content_scripts_keep_their_limits_on_files() {
        let mut scripts = scripts();
        let code = vec![json!({"code": ""}); MAX_FILES_PER_USER_SCRIPT + 1];
        let options = json!({"matches": ["https://a.example/*"], "js": code});
        assert!(
            scripts
                .handle_content_scripts((1, 1), "register", &[options], &Files, |_| true)
                .is_ok()
        );
    }

    #[test]
    fn user_scripts_count_each_entry_against_the_length_of_the_files() {
        let mut scripts = scripts();
        let call = |scripts: &mut RegisteredContentScripts, function, argument: Value| {
            scripts.handle_user_scripts((1, 1), function, &[argument], &Files, |_| true)
        };
        // NB: Each entry counts, however short, so that what a document gets stays small.
        let empty_code = |count: usize| vec![json!({"code": ""}); count];
        assert_eq!(
            call(
                &mut scripts,
                "register",
                json!({"matches": ["https://a.example/*"], "js": empty_code(MAX_FILES_PER_USER_SCRIPT + 1)})
            ),
            Err("js has too many entries".to_owned())
        );
        let metadata = "x".repeat(MAX_USER_SCRIPT_METADATA_LENGTH - 2);
        let mut registered: u64 = 0;
        while call(
            &mut scripts,
            "register",
            json!({"matches": ["https://a.example/*"], "js": empty_code(MAX_FILES_PER_USER_SCRIPT),
                   "scriptMetadata": metadata}),
        )
        .is_ok()
        {
            registered += 1;
        }
        let per_script =
            MAX_FILES_PER_USER_SCRIPT as u64 * MIN_USER_SCRIPT_FILE_LENGTH + MAX_USER_SCRIPT_METADATA_LENGTH as u64;
        assert_eq!(registered, MAX_FILES_LENGTH / per_script);
    }

    #[test]
    fn user_scripts_go_away_with_their_pages() {
        const PAGE: DocumentKey = (1, 1);
        let mut scripts = scripts();
        let call = |scripts: &mut RegisteredContentScripts, function, argument: Value| {
            scripts.handle_user_scripts(PAGE, function, &[argument], &Files, |pattern| {
                pattern.starts_with("https://a.example/")
            })
        };
        let id = call(
            &mut scripts,
            "register",
            json!({"matches": ["https://a.example/*"], "excludeMatches": ["https://a.example/no/*"],
                   "js": [{"code": "1"}, {"file": "a.js"}], "css": [{"file": "a.css"}], "runAt": "document_start",
                   "scriptMetadata": {"name": "a", "list": [1, null]}}),
        )
        .unwrap();
        assert_eq!(id, r#""_userScripts.1""#);
        let metadata = r#"{"name":"a","list":[1,null]}"#;
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec![
                format!("DocumentStart Isolated  user script 1 {metadata}"),
                format!("DocumentStart Isolated a.js user script 1 {metadata}"),
            ]
        );
        assert!(files_of(&scripts, "https://a.example/no/").is_empty());
        assert_eq!(
            call(
                &mut scripts,
                "register",
                json!({"matches": ["https://b.example/*"], "js": [{"code": "1"}]})
            ),
            Err("Permission denied to register a user script for https://b.example/*".to_owned())
        );
        assert!(
            call(
                &mut scripts,
                "register",
                json!({"matches": ["https://a.example/*"], "js": []})
            )
            .is_err()
        );
        assert!(call(&mut scripts, "register", json!({"matches": [], "js": [{"code": "1"}]})).is_err());
        assert_eq!(
            call(
                &mut scripts,
                "register",
                json!({"matches": ["https://a.example/*"], "js": [{"code": "1"}],
                       "scriptMetadata": "x".repeat(MAX_USER_SCRIPT_METADATA_LENGTH)})
            ),
            Err("scriptMetadata is too long".to_owned())
        );

        // NB: contentScripts does not unregister it.
        let id: Value = serde_json::from_str(&id).unwrap();
        scripts
            .handle_content_scripts(PAGE, "unregister", &[id.clone()], &Files, |_| true)
            .unwrap();
        assert_eq!(files_of(&scripts, "https://a.example/").len(), 2);
        call(&mut scripts, "unregister", id).unwrap();
        assert!(files_of(&scripts, "https://a.example/").is_empty());

        call(
            &mut scripts,
            "register",
            json!({"matches": ["https://a.example/*"], "js": [{"code": "1"}]}),
        )
        .unwrap();
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec!["DocumentIdle Isolated  user script 2 "]
        );
        scripts.retain_owners(&[]);
        assert!(files_of(&scripts, "https://a.example/").is_empty());
    }

    #[test]
    fn updates_keep_what_they_do_not_name() {
        let mut scripts = scripts();
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "a", "matches": ["https://a.example/*"], "js": ["a.js"], "allFrames": true}]),
        )
        .unwrap();
        call(
            &mut scripts,
            "updateContentScripts",
            json!([{"id": "a", "matches": ["https://b.example/*"]}]),
        )
        .unwrap();
        assert!(files_of(&scripts, "https://a.example/").is_empty());
        assert_eq!(
            files_of(&scripts, "https://b.example/"),
            vec!["DocumentIdle Isolated a.js"]
        );
        let got: Value =
            serde_json::from_str(&call(&mut scripts, "getRegisteredContentScripts", json!({"ids": ["a"]})).unwrap())
                .unwrap();
        assert_eq!(got[0]["allFrames"], json!(true));
        assert_eq!(got[0]["persistAcrossSessions"], json!(true));
    }

    #[test]
    fn unregistering_removes_the_named_scripts_or_all() {
        let mut scripts = scripts();
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "a", "matches": ["https://a.example/*"], "js": ["a.js"]},
                   {"id": "b", "matches": ["https://a.example/*"], "js": ["b.js"]}]),
        )
        .unwrap();
        assert_eq!(
            call(&mut scripts, "unregisterContentScripts", json!({"ids": ["c"]})),
            Err("Content script with id \"c\" does not exist.".to_owned())
        );
        call(&mut scripts, "unregisterContentScripts", json!({"ids": ["a"]})).unwrap();
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec!["DocumentIdle Isolated b.js"]
        );
        call(&mut scripts, "unregisterContentScripts", Value::Null).unwrap();
        assert!(files_of(&scripts, "https://a.example/").is_empty());
    }

    #[test]
    fn wrong_registrations_change_nothing() {
        let mut scripts = scripts();
        let script = |id: &str| json!({"id": id, "matches": ["https://a.example/*"], "js": ["a.js"]});
        call(&mut scripts, "registerContentScripts", json!([script("a")])).unwrap();
        let mut refusal = |function: &str, argument: Value| call(&mut scripts, function, argument).unwrap_err();
        assert_eq!(
            refusal("registerContentScripts", json!([script("b"), script("a")])),
            "Content script with id \"a\" is already registered."
        );
        assert_eq!(
            refusal("registerContentScripts", json!([script("b"), script("b")])),
            "Script ID \"b\" found more than once in 'scripts' array."
        );
        assert_eq!(
            refusal("registerContentScripts", json!([script("_b")])),
            "Invalid content script id."
        );
        assert_eq!(
            refusal(
                "registerContentScripts",
                json!([{"id": "b", "matches": ["https://a.example/*"]}])
            ),
            "At least one js or css must be specified."
        );
        assert_eq!(
            refusal("registerContentScripts", json!([{"id": "b", "js": ["a.js"]}])),
            "matches must be specified."
        );
        assert_eq!(
            refusal("updateContentScripts", json!([{"id": "b"}])),
            "Content script with id \"b\" does not exist."
        );
        assert!(
            !refusal(
                "registerContentScripts",
                json!([{"id": "b", "matches": ["nope"], "js": ["a.js"]}])
            )
            .is_empty()
        );
        assert!(
            !refusal(
                "registerContentScripts",
                json!([{"id": "b", "matches": ["https://a.example/*"], "js": ["missing.js"]}])
            )
            .is_empty()
        );
        assert!(
            !refusal(
                "registerContentScripts",
                json!([{"id": "b", "matches": ["https://a.example/*"], "js": ["https://a.example/a.js"]}])
            )
            .is_empty()
        );
        assert!(!refusal("updateContentScripts", json!([{"id": "a", "runAt": "later"}])).is_empty());
        let ids: Vec<String> =
            serde_json::from_str::<Value>(&call(&mut scripts, "getRegisteredContentScripts", Value::Null).unwrap())
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|script| script["id"].as_str().unwrap().to_owned())
                .collect();
        assert_eq!(ids, vec!["a"]);
    }

    #[test]
    fn files_are_read_only_up_to_their_total_length() {
        let mut scripts = scripts();
        let too_long = Err(FILES_TOO_LONG.to_owned());
        let long_files = |count: usize| vec!["long.js"; count];
        assert_eq!(
            call(
                &mut scripts,
                "registerContentScripts",
                json!([{"id": "a", "matches": ["https://a.example/*"], "js": long_files(32)}]),
            ),
            too_long
        );
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "a", "matches": ["https://a.example/*"], "js": long_files(15)}]),
        )
        .unwrap();
        assert_eq!(
            call(
                &mut scripts,
                "registerContentScripts",
                json!([{"id": "b", "matches": ["https://a.example/*"], "js": long_files(2)}]),
            ),
            too_long
        );
        // NB: The files of a script that an update replaces make room for those of the update.
        call(
            &mut scripts,
            "updateContentScripts",
            json!([{"id": "a", "js": long_files(16)}]),
        )
        .unwrap();
        let register_page_script = |scripts: &mut RegisteredContentScripts, js: Value| {
            scripts.handle_content_scripts(
                (1, 1),
                "register",
                &[json!({"matches": ["https://a.example/*"], "js": js})],
                &Files,
                |_| true,
            )
        };
        assert_eq!(
            register_page_script(&mut scripts, json!([{"file": "long.js"}])),
            too_long
        );
        assert_eq!(register_page_script(&mut scripts, json!([{"code": "1"}])), too_long);
    }

    #[test]
    fn only_changes_of_persisting_scripts_write_the_file() {
        // NB: The storage directory cannot be made, as a regular file is where its parent would be.
        let file = std::env::temp_dir().join(format!(
            "ladybird-registered-content-scripts-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::write(&file, "").unwrap();
        let mut scripts =
            RegisteredContentScripts::load(Some(file.join("storage")), "1", ProfileOwnership::Owner, &Files);
        assert!(
            call(
                &mut scripts,
                "registerContentScripts",
                json!([{"id": "kept", "matches": ["https://a.example/*"], "js": ["a.js"]}]),
            )
            .is_err()
        );
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "session", "matches": ["https://a.example/*"], "js": ["a.js"], "persistAcrossSessions": false}]),
        )
        .unwrap();
        scripts
            .handle_content_scripts(
                (1, 1),
                "register",
                &[json!({"matches": ["https://a.example/*"], "js": [{"code": "1"}]})],
                &Files,
                |_| true,
            )
            .unwrap();
        call(&mut scripts, "unregisterContentScripts", Value::Null).unwrap();
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn persisting_scripts_are_kept_across_sessions() {
        let directory = std::env::temp_dir().join(format!(
            "ladybird-registered-content-scripts-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let load = |version: &str, ownership: ProfileOwnership| {
            RegisteredContentScripts::load(Some(directory.clone()), version, ownership, &Files)
        };
        let register = |scripts: &mut RegisteredContentScripts| {
            call(
                scripts,
                "registerContentScripts",
                json!([{"id": "kept", "matches": ["https://a.example/*"], "js": ["a.js"]},
                       {"id": "dropped", "matches": ["https://a.example/*"], "js": ["b.js"], "persistAcrossSessions": false}]),
            )
            .unwrap();
        };
        let kept = || vec!["DocumentIdle Isolated a.js"];
        register(&mut load("1", ProfileOwnership::Owner));
        assert_eq!(
            files_of(&load("1", ProfileOwnership::Owner), "https://a.example/"),
            kept()
        );

        // NB: A browser that does not own the profile ignores the scripts of another version, but leaves them.
        assert!(files_of(&load("2", ProfileOwnership::NotOwner), "https://a.example/").is_empty());
        assert_eq!(
            files_of(&load("1", ProfileOwnership::Owner), "https://a.example/"),
            kept()
        );

        // NB: The owner forgets them once the version changed, also as it changes back.
        assert!(files_of(&load("2", ProfileOwnership::Owner), "https://a.example/").is_empty());
        assert!(files_of(&load("1", ProfileOwnership::Owner), "https://a.example/").is_empty());

        // NB: A version that keeps no content scripts forgets them too.
        register(&mut load("1", ProfileOwnership::Owner));
        forget_other_versions(&directory, "3", ProfileOwnership::NotOwner);
        assert_eq!(
            files_of(&load("1", ProfileOwnership::Owner), "https://a.example/"),
            kept()
        );
        forget_other_versions(&directory, "3", ProfileOwnership::Owner);
        assert!(files_of(&load("1", ProfileOwnership::Owner), "https://a.example/").is_empty());

        // NB: What the new version registers stays, however often it loads.
        register(&mut load("2", ProfileOwnership::Owner));
        assert_eq!(
            files_of(&load("2", ProfileOwnership::Owner), "https://a.example/"),
            kept()
        );
        assert_eq!(
            files_of(&load("2", ProfileOwnership::Owner), "https://a.example/"),
            kept()
        );

        // NB: Without the scripting permission, only the scripts of contentScripts stay, and with it again, those that
        //     were kept come back, and new ones are kept.
        let mut scripts = load("2", ProfileOwnership::Owner);
        scripts.scripting_permission_did_change(None);
        assert!(!scripts.has_scripting());
        assert!(files_of(&scripts, "https://a.example/").is_empty());
        scripts
            .handle_content_scripts(
                (1, 1),
                "register",
                &[json!({"matches": ["https://a.example/*"], "js": [{"code": "1"}]})],
                &Files,
                |_| true,
            )
            .unwrap();
        scripts.scripting_permission_did_change(Some(load("2", ProfileOwnership::Owner)));
        assert_eq!(
            files_of(&scripts, "https://a.example/"),
            vec!["DocumentIdle Isolated a.js", "DocumentIdle Isolated "]
        );
        call(
            &mut scripts,
            "registerContentScripts",
            json!([{"id": "new", "matches": ["https://a.example/*"], "js": ["b.js"]}]),
        )
        .unwrap();
        assert_eq!(
            files_of(&load("2", ProfileOwnership::Owner), "https://a.example/"),
            vec!["DocumentIdle Isolated a.js", "DocumentIdle Isolated b.js"]
        );
        scripts.scripting_permission_did_change(None);
        assert_eq!(files_of(&scripts, "https://a.example/"), vec!["DocumentIdle Isolated "]);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
