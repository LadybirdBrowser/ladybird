/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the tabs API: what an extension sees of the browser's tabs, and what it asks the Hub to do with
//! them. The Hub describes its tabs to each request, and does what the request asks for itself.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
//!
//! An extension sees the URL, the title and the favicon of a tab only if it has the tabs permission or the host
//! permission for the tab's URL.

use liburl_rust::url::ExtensionFlavor;
use liburl_rust::{BasicParseOptions, basic_parse};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use serde_json::{Map, Value, json};

use super::api::{self, MAX_ARGUMENTS_LENGTH};
use super::manifest::{ContentScriptWorld, Manifest, RunAt};
use super::parse_url;
use super::window_model::Window;
use super::windows::{self, WINDOW_ID_CURRENT};

/// The longest URL that an extension may open in a tab.
const MAX_URL_LENGTH: usize = 2 * 1024 * 1024;

/// The most tabs that one call may remove, and the most URL patterns of a query.
const MAX_TAB_IDS: usize = 1024;
const MAX_QUERY_URL_PATTERNS: usize = 1024;

/// The most characters of the title of a tab that extensions see, and of a pattern that a query matches titles with.
pub const MAX_TITLE_LENGTH: usize = 4096;

/// The title of a page, as extensions see it.
pub fn bounded_title(title: &str) -> &str {
    match title.char_indices().nth(MAX_TITLE_LENGTH) {
        Some((end, _)) => &title[..end],
        None => title,
    }
}

/// A tab, as the Hub describes it.
#[derive(Clone, Debug, Default)]
pub struct Tab<'a> {
    pub id: u64,
    /// The position of the tab in its window.
    pub index: u32,
    pub window_id: u64,
    /// Whether the tab is the one that its window shows.
    pub active: bool,
    /// Whether the tab is the one that the user works in, which is the active tab of the window that has the focus.
    pub focused: bool,
    pub pinned: bool,
    pub audible: bool,
    pub muted: bool,
    pub loading: bool,
    /// The zoom factor of the tab, where 1 is no zoom.
    pub zoom: f64,
    pub url: &'a str,
    pub title: &'a str,
    pub fav_icon_url: Option<&'a str>,
}

/// What a request asks the Hub to do.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// The call resolves with the JSON.
    Result(String),
    /// tabs.create() and tabs.duplicate(): opens a tab with the URL, or a blank one, in the window of the tab that it
    /// copies or else of the caller, and resolves with it.
    Create {
        url: Option<String>,
        active: bool,
        source_tab: Option<u64>,
    },
    /// tabs.update(): loads the URL in the tab, makes it active, or mutes it, and resolves with it.
    Update {
        tab_id: u64,
        url: Option<String>,
        active: Option<bool>,
        muted: Option<bool>,
    },
    /// tabs.remove(): closes the tabs.
    Remove(Vec<u64>),
    /// tabs.reload()
    Reload { tab_id: u64, bypass_cache: bool },
    /// tabs.goBack() and tabs.goForward(): moves the tab by the delta in its session history.
    Traverse { tab_id: u64, delta: i32 },
    /// tabs.setZoom(): sets the zoom factor of the tab, or its default one for 0.
    SetZoom { tab_id: u64, zoom: f64 },
    /// tabs.sendMessage(): sends the message, as JSON, to the content scripts of the extension in the tab, or in the
    /// frame of the tab with the ID, and resolves with the first answer.
    SendMessage {
        tab_id: u64,
        frame_id: Option<u64>,
        message_json: String,
    },
    /// tabs.connect(): opens a port with the name, as JSON, to the content scripts of the extension in the tab, or in
    /// the frame of the tab with the ID, and resolves with the ID of the port.
    Connect {
        tab_id: u64,
        frame_id: Option<u64>,
        name_json: String,
    },
    /// tabs.executeScript(), tabs.insertCSS(), tabs.removeCSS() and their scripting counterparts: put the scripts or
    /// the style sheets into the frames of the tab that the injection names, or take the style sheets out of them, if
    /// the extension has the host permission for them.
    Inject { tab_id: u64, injection: Injection },
}

/// What an injection does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InjectionKind {
    /// Runs the scripts in order, and resolves with the result of the last one in each frame.
    Script,
    InsertStyleSheet,
    /// Takes out the style sheets with the same text that an insertion put in.
    RemoveStyleSheet,
}

/// The text of a script or a style sheet of an injection.
#[derive(Debug, PartialEq)]
pub enum InjectionSource {
    Code(String),
    /// A file of the extension, with its URL and the path of that URL.
    File {
        url: String,
        path: String,
    },
}

/// The details of an injection.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extensionTypes/InjectDetails
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
#[derive(Debug, PartialEq)]
pub struct Injection {
    pub kind: InjectionKind,
    pub sources: Vec<InjectionSource>,
    /// Whether it goes into every frame of the tab that the extension has the host permission for.
    pub all_frames: bool,
    /// The frames that it goes into. With all_frames, the frame that it needs the host permission for, if any.
    pub frame_ids: Vec<u64>,
    /// Whether it goes into about:blank and about:srcdoc frames, as the document that they inherit their origin from.
    pub match_about_blank: bool,
    pub run_at: RunAt,
    pub world: ContentScriptWorld,
    /// Whether a style sheet is of the user origin rather than the author origin.
    pub is_user_style_sheet: bool,
    /// Whether it is of the scripting API, which names the frame of each result, and takes a throw as a result.
    pub is_of_scripting_api: bool,
}

/// Which parts of a tab changed, for tabs.onUpdated.
#[derive(Clone, Copy, Debug, Default)]
pub struct Changes {
    pub status: bool,
    pub url: bool,
    pub title: bool,
    pub fav_icon_url: bool,
    pub pinned: bool,
    pub audible: bool,
    pub muted: bool,
}

/// What an extension may see of tabs and open in them.
#[derive(Debug)]
pub struct TabAccess {
    has_tabs_permission: bool,
    pub(super) has_scripting_permission: bool,
    host_permissions: MatchPatternSet,
    uuid: String,
    flavor: ExtensionFlavor,
    own_base_url: String,
}

pub(super) fn optional_bool(object: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} is not a boolean")),
    }
}

pub(super) fn optional_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("{key} is not a string")),
    }
}

/// The strings of the array in the object, if it has one.
pub(super) fn optional_strings<'a>(object: &'a Map<String, Value>, key: &str) -> Result<Option<Vec<&'a str>>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| value.as_str().ok_or_else(|| format!("{key} is not a list of strings")))
            .collect::<Result<_, _>>()
            .map(Some),
        Some(_) => Err(format!("{key} is not a list of strings")),
    }
}

pub(super) fn optional_run_at(object: &Map<String, Value>) -> Result<Option<RunAt>, String> {
    match optional_string(object, "runAt")? {
        None => Ok(None),
        Some("document_start") => Ok(Some(RunAt::DocumentStart)),
        Some("document_end") => Ok(Some(RunAt::DocumentEnd)),
        Some("document_idle") => Ok(Some(RunAt::DocumentIdle)),
        Some(run_at) => Err(format!("{run_at} is not a value of runAt")),
    }
}

/// Whether the cssOrigin of the object is "user" rather than "author", if it has one.
pub(super) fn optional_is_user_style_sheet(object: &Map<String, Value>) -> Result<Option<bool>, String> {
    match optional_string(object, "cssOrigin")? {
        None => Ok(None),
        Some("author") => Ok(Some(false)),
        Some("user") => Ok(Some(true)),
        Some(origin) => Err(format!("{origin} is not a value of cssOrigin")),
    }
}

/// The object of properties that a function takes, which may be left out.
pub(super) fn properties<'a>(value: &'a Value, name: &str) -> Result<Option<&'a Map<String, Value>>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Object(object) => Ok(Some(object)),
        _ => Err(format!("The {name} are not an object")),
    }
}

/// FIXME: Send messages and connect ports to the document that a documentId names. Until then, what is for one document
///        goes to none rather than to the others.
fn refuse_document_id(object: Option<&Map<String, Value>>) -> Result<(), String> {
    match object.and_then(|object| object.get("documentId")) {
        None | Some(Value::Null) => Ok(()),
        Some(_) => Err("documentId is not supported".to_owned()),
    }
}

/// The frameId of the object, if it has one.
fn optional_frame_id(object: Option<&Map<String, Value>>) -> Result<Option<u64>, String> {
    match object.and_then(|object| object.get("frameId")) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => Ok(Some(
            value
                .as_u64()
                .filter(|id| *id <= (1 << 53))
                .ok_or_else(|| format!("{value} is not a frame ID"))?,
        )),
    }
}

pub(super) fn tab_id_of(value: &Value) -> Result<u64, String> {
    value
        .as_u64()
        .filter(|id| *id <= (1 << 53))
        .ok_or_else(|| format!("{value} is not a tab ID"))
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/ZoomSettings
fn zoom_settings() -> Value {
    json!({ "mode": "automatic", "scope": "per-origin", "defaultZoomFactor": 1 })
}

/// Whether the title matches the pattern, in which `*` stands for any text and `?` for any character.
fn title_matches(pattern: &str, title: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let title: Vec<char> = title.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Where the last `*` was, and the position in the title that it matched up to.
    let mut backtrack: Option<(usize, usize)> = None;
    while t < title.len() {
        // NB: A `*` of the pattern is a wildcard even where the title has a `*`.
        if p < pattern.len() && pattern[p] == '*' {
            backtrack = Some((p, t));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == title[t]) {
            p += 1;
            t += 1;
        } else if let Some((star, matched)) = backtrack {
            p = star + 1;
            t = matched + 1;
            backtrack = Some((star, matched + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

impl TabAccess {
    /// What the extension with the manifest, the flavor and the UUID may do with tabs.
    pub fn new(manifest: &Manifest, flavor: ExtensionFlavor, uuid: &str) -> Self {
        // NB: The manifest parser left out each host permission that is not a valid match pattern.
        let host_permissions =
            MatchPatternSet::parse(manifest.permissions.hosts.iter().map(String::as_str)).unwrap_or_default();
        Self {
            has_tabs_permission: manifest.permissions.api.iter().any(|name| name == "tabs"),
            has_scripting_permission: manifest.permissions.api.iter().any(|name| name == "scripting"),
            host_permissions,
            uuid: uuid.to_owned(),
            flavor,
            own_base_url: format!("{}://{uuid}/", flavor.scheme()),
        }
    }

    /// Whether the extension sees the URL, the title and the favicon of a tab with the URL: with the tabs permission,
    /// with the host permission for the URL, or if the tab shows a page of the extension itself.
    fn sees_details_of(&self, url: &str) -> bool {
        self.has_tabs_permission
            || url.starts_with(&self.own_base_url)
            || parse_url(url).is_some_and(|url| self.host_permissions.grants_host_of(&url))
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/Tab
    pub fn tab_json(&self, tab: &Tab) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), json!(tab.id));
        object.insert("index".to_owned(), json!(tab.index));
        object.insert("windowId".to_owned(), json!(tab.window_id));
        object.insert("active".to_owned(), json!(tab.active));
        object.insert("highlighted".to_owned(), json!(tab.active));
        object.insert("pinned".to_owned(), json!(tab.pinned));
        object.insert("audible".to_owned(), json!(tab.audible));
        object.insert("mutedInfo".to_owned(), json!({ "muted": tab.muted }));
        // NB: The browser hides no tab, has no reader mode, draws no attention to a tab, and keeps no successor of one.
        object.insert("hidden".to_owned(), json!(false));
        object.insert("isArticle".to_owned(), json!(false));
        object.insert("isInReaderMode".to_owned(), json!(false));
        object.insert("attention".to_owned(), json!(false));
        object.insert("successorTabId".to_owned(), json!(-1));
        object.insert("discarded".to_owned(), json!(false));
        object.insert("incognito".to_owned(), json!(false));
        object.insert(
            "status".to_owned(),
            json!(if tab.loading { "loading" } else { "complete" }),
        );
        if self.sees_details_of(tab.url) {
            object.insert("url".to_owned(), json!(tab.url));
            object.insert("title".to_owned(), json!(tab.title));
            if let Some(fav_icon_url) = tab.fav_icon_url {
                object.insert("favIconUrl".to_owned(), json!(fav_icon_url));
            }
        }
        Value::Object(object)
    }

    /// The JSON of the arguments of tabs.onUpdated for the changes of the tab, if the extension sees any of them.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onUpdated
    pub fn updated_event_arguments(&self, tab: &Tab, changes: Changes) -> Option<String> {
        let mut change_info = Map::new();
        if changes.status {
            change_info.insert(
                "status".to_owned(),
                json!(if tab.loading { "loading" } else { "complete" }),
            );
        }
        if changes.pinned {
            change_info.insert("pinned".to_owned(), json!(tab.pinned));
        }
        if changes.audible {
            change_info.insert("audible".to_owned(), json!(tab.audible));
        }
        if changes.muted {
            change_info.insert("mutedInfo".to_owned(), json!({ "muted": tab.muted }));
        }
        if self.sees_details_of(tab.url) {
            if changes.url {
                change_info.insert("url".to_owned(), json!(tab.url));
            }
            if changes.title {
                change_info.insert("title".to_owned(), json!(tab.title));
            }
            if changes.fav_icon_url
                && let Some(fav_icon_url) = tab.fav_icon_url
            {
                change_info.insert("favIconUrl".to_owned(), json!(fav_icon_url));
            }
        }
        if change_info.is_empty() {
            return None;
        }
        Some(json!([tab.id, change_info, self.tab_json(tab)]).to_string())
    }

    /// The URL that an extension asked to open, relative to the extension's root: an http or https URL, about:blank,
    /// or a page of the extension itself.
    fn resolve_url(&self, text: &str) -> Result<String, String> {
        if text.len() > MAX_URL_LENGTH {
            return Err("The URL is too long".to_owned());
        }
        let base = parse_url(&self.own_base_url).ok_or("The extension has no URL")?;
        let url = basic_parse(text, BasicParseOptions::new().base_url(&base)).ok_or("The URL is not valid")?;
        let is_allowed = match url.scheme() {
            "http" | "https" => true,
            "about" => url.as_str() == "about:blank",
            scheme if scheme == self.flavor.scheme() => url.serialized_host() == Some(self.uuid.as_str()),
            _ => false,
        };
        if !is_allowed {
            return Err(format!("The extension may not open {}", url.as_str()));
        }
        Ok(url.as_str().to_owned())
    }

    /// Whether the extension may put scripts and style sheets into a document with the URL, which it may with a host
    /// permission that grants the host of the URL. An about:blank or about:srcdoc document counts as the document that it inherits its
    /// origin from, whose URL is `principal_url`, if the injection asks for it with `match_about_blank`.
    // FIXME: Let an extension with the activeTab permission inject into the tab that the user invoked it in, once
    //        something grants activeTab.
    pub fn may_inject_into(&self, url: &str, principal_url: Option<&str>, match_about_blank: bool) -> bool {
        let Some(url) = parse_url(url) else {
            return false;
        };
        if url.scheme() == "about" {
            return match_about_blank
                && principal_url
                    .and_then(parse_url)
                    .is_some_and(|url| self.host_permissions.grants_host_of(&url));
        }
        self.host_permissions.grants_host_of(&url)
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extensionTypes/InjectDetails
    fn injection(&self, kind: InjectionKind, details: &Value) -> Result<Injection, String> {
        let details = properties(details, "details")?.ok_or("The details are not an object")?;
        let source = match (optional_string(details, "code")?, optional_string(details, "file")?) {
            (Some(code), None) => InjectionSource::Code(code.to_owned()),
            (None, Some(file)) => self
                .file_of_extension(file)
                .ok_or_else(|| format!("{file} is not a file of the extension"))?,
            _ => return Err("The details must have either code or file".to_owned()),
        };
        let all_frames = optional_bool(details, "allFrames")?.unwrap_or(false);
        let frame_id = optional_frame_id(Some(details))?;
        if all_frames && frame_id.is_some() {
            return Err("allFrames and frameId may not both be given".to_owned());
        }
        let run_at = optional_run_at(details)?.unwrap_or(RunAt::DocumentIdle);
        let is_user_style_sheet = optional_is_user_style_sheet(details)?.unwrap_or(false);
        Ok(Injection {
            kind,
            sources: vec![source],
            all_frames,
            // NB: The injection needs the host permission for the top-level frame, also when it goes into every frame.
            frame_ids: vec![frame_id.unwrap_or(0)],
            match_about_blank: optional_bool(details, "matchAboutBlank")?.unwrap_or(false),
            run_at,
            world: ContentScriptWorld::Isolated,
            is_user_style_sheet,
            is_of_scripting_api: false,
        })
    }

    /// The file of the extension that the URL, relative to the extension's root, names.
    pub(super) fn file_of_extension(&self, text: &str) -> Option<InjectionSource> {
        let url = self.resolve_url(text).ok()?;
        let parsed = parse_url(&url)?;
        if parsed.scheme() != self.flavor.scheme() {
            return None;
        }
        Some(InjectionSource::File {
            path: parsed.serialize_path().to_owned(),
            url,
        })
    }

    /// Runs the function of the tabs API, or of the windows API under its qualified name, that a page of the extension
    /// called, with its arguments as a JSON array, given the tabs in the order of their windows and places, the windows,
    /// and the tab of the page, if it is in one.
    pub fn handle_request(
        &self,
        function: &str,
        arguments_json: &str,
        tabs: &[Tab],
        windows: &[Window],
        sender_tab: Option<u64>,
    ) -> Result<Action, String> {
        if arguments_json.len() > MAX_ARGUMENTS_LENGTH {
            return Err("The arguments are too long".to_owned());
        }
        let Ok(Value::Array(arguments)) = serde_json::from_str::<Value>(arguments_json) else {
            return Err("The arguments are not a list".to_owned());
        };
        self.handle(function, &arguments, tabs, windows, sender_tab)
    }

    /// Runs the function of the tabs API, or of the windows API under its qualified name, that a page of the extension
    /// called, with its arguments, given the tabs, the windows and the tab of the page, if it is in one.
    pub fn handle(
        &self,
        function: &str,
        arguments: &[Value],
        tabs: &[Tab],
        windows: &[Window],
        sender_tab: Option<u64>,
    ) -> Result<Action, String> {
        if let Some(function) = function.strip_prefix("scripting.") {
            return self.handle_scripting(function, arguments, tabs);
        }
        if let Some(function) = function.strip_prefix("windows.") {
            return Ok(Action::Result(
                self.handle_windows(function, arguments, tabs, windows, sender_tab)?
                    .to_string(),
            ));
        }
        let current_window = windows::current_window_id(tabs, windows, sender_tab);
        let find = |id: u64| {
            tabs.iter()
                .find(|tab| tab.id == id)
                .ok_or_else(|| format!("Invalid tab ID: {id}"))
        };
        // NB: A function that takes an optional tab ID acts on the active tab of the current window without one.
        let tab_or_current = |id: &Value| -> Result<u64, String> {
            if id.is_null() {
                let current = tabs
                    .iter()
                    .find(|tab| tab.active && Some(tab.window_id) == current_window);
                return current
                    .map(|tab| tab.id)
                    .ok_or_else(|| "There is no current tab".to_owned());
            }
            Ok(find(tab_id_of(id)?)?.id)
        };
        // The tabs that a function names with an ID or with a list of IDs, each once.
        let tab_ids_of = |ids: &Value| -> Result<Vec<u64>, String> {
            let ids = match ids {
                Value::Array(ids) if ids.len() <= MAX_TAB_IDS => {
                    ids.iter().map(tab_id_of).collect::<Result<Vec<_>, _>>()?
                }
                Value::Array(_) => return Err("There are too many tab IDs".to_owned()),
                id => vec![tab_id_of(id)?],
            };
            let mut tab_ids = Vec::with_capacity(ids.len());
            for id in ids {
                find(id)?;
                if !tab_ids.contains(&id) {
                    tab_ids.push(id);
                }
            }
            Ok(tab_ids)
        };
        match (function, arguments) {
            ("query", [query_info]) => {
                let query_info = properties(query_info, "query properties")?;
                let empty = Map::new();
                let last_focused_window = windows::last_focused_window_id(windows);
                let matching = self.query(query_info.unwrap_or(&empty), tabs, current_window, last_focused_window)?;
                Ok(Action::Result(Value::Array(matching).to_string()))
            }
            ("get", [id]) => Ok(Action::Result(self.tab_json(find(tab_id_of(id)?)?).to_string())),
            ("getCurrent", []) => {
                let tab = sender_tab.and_then(|id| tabs.iter().find(|tab| tab.id == id));
                Ok(Action::Result(
                    tab.map_or(Value::Null, |tab| self.tab_json(tab)).to_string(),
                ))
            }
            // FIXME: Open the tab at the index, pinned, in the window, or with the opener that the properties name.
            ("create", [create_properties]) => {
                let create_properties = properties(create_properties, "create properties")?;
                let (url, active) = match create_properties {
                    Some(object) => (optional_string(object, "url")?, optional_bool(object, "active")?),
                    None => (None, None),
                };
                Ok(Action::Create {
                    url: url.map(|url| self.resolve_url(url)).transpose()?,
                    active: active.unwrap_or(true),
                    source_tab: None,
                })
            }
            // FIXME: Pin or highlight the tab if the properties ask for it.
            ("update", [id, update_properties]) => {
                let tab_id = tab_or_current(id)?;
                let update_properties = properties(update_properties, "update properties")?
                    .ok_or("The update properties are not an object")?;
                let url = optional_string(update_properties, "url")?
                    .map(|url| self.resolve_url(url))
                    .transpose()?;
                Ok(Action::Update {
                    tab_id,
                    url,
                    active: optional_bool(update_properties, "active")?,
                    muted: optional_bool(update_properties, "muted")?,
                })
            }
            ("remove", [ids]) => Ok(Action::Remove(tab_ids_of(ids)?)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/discard
            // FIXME: Unload the tabs once a tab that the browser unloaded keeps its ID, rather than being replaced by one
            //        that loads later as a new tab.
            ("discard", [ids]) => {
                tab_ids_of(ids)?;
                Err("tabs.discard() is not supported".to_owned())
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/duplicate
            // NB: The new tab loads the URL that the tab shows, which is not one that the extension chose, so it may be
            //     only a URL that the extension could open itself. The error does not tell the URL, which the extension
            //     may not see.
            // FIXME: Give the new tab the session history of the tab, and open it at the index that the properties name.
            ("duplicate", [id, duplicate_properties]) => {
                let tab = find(tab_id_of(id)?)?;
                let active = match properties(duplicate_properties, "duplicate properties")? {
                    Some(object) => optional_bool(object, "active")?,
                    None => None,
                };
                let url = self
                    .resolve_url(tab.url)
                    .map_err(|_| format!("Tab {} cannot be duplicated", tab.id))?;
                Ok(Action::Create {
                    url: Some(url),
                    active: active.unwrap_or(true),
                    source_tab: Some(tab.id),
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goBack
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goForward
            ("goBack" | "goForward", [id]) => Ok(Action::Traverse {
                tab_id: tab_or_current(id)?,
                delta: if function == "goBack" { -1 } else { 1 },
            }),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/getZoom
            ("getZoom", [id]) => Ok(Action::Result(json!(find(tab_or_current(id)?)?.zoom).to_string())),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoom
            ("setZoom", [id, zoom]) => {
                let tab_id = tab_or_current(id)?;
                let zoom = zoom
                    .as_f64()
                    .filter(|zoom| *zoom >= 0.0)
                    .ok_or_else(|| format!("{zoom} is not a zoom factor"))?;
                Ok(Action::SetZoom { tab_id, zoom })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/getZoomSettings
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoomSettings
            // NB: The browser zooms the pages of a host alike, and has no other way to zoom, so only the settings
            //     that it has can be set.
            ("getZoomSettings", [id]) => {
                tab_or_current(id)?;
                Ok(Action::Result(zoom_settings().to_string()))
            }
            ("setZoomSettings", [id, settings]) => {
                tab_or_current(id)?;
                let current = zoom_settings();
                let is_current = properties(settings, "zoom settings")?
                    .ok_or("The zoom settings are not an object")?
                    .iter()
                    .all(|(key, value)| current.get(key) == Some(value));
                if !is_current {
                    return Err(format!("Unsupported zoom settings: {settings}"));
                }
                Ok(Action::Result("null".to_owned()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/warmup
            // NB: The browser prepares no tab before the user sees it, so there is nothing to do for a tab that exists.
            ("warmup", [id]) => {
                find(tab_id_of(id)?)?;
                Ok(Action::Result("null".to_owned()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/detectLanguage
            // FIXME: Tell the language of the page, which the browser detects for its translations. Until then, it is
            //        undetermined.
            ("detectLanguage", [id]) => {
                tab_or_current(id)?;
                Ok(Action::Result("\"und\"".to_owned()))
            }
            ("reload", [id, reload_properties]) => {
                let tab_id = tab_or_current(id)?;
                let bypass_cache = match properties(reload_properties, "reload properties")? {
                    Some(object) => optional_bool(object, "bypassCache")?.unwrap_or(false),
                    None => false,
                };
                Ok(Action::Reload { tab_id, bypass_cache })
            }
            ("sendMessage", [id, message, options]) => {
                let tab_id = find(tab_id_of(id)?)?.id;
                let options = properties(options, "options")?;
                refuse_document_id(options)?;
                let frame_id = optional_frame_id(options)?;
                Ok(Action::SendMessage {
                    tab_id,
                    frame_id,
                    message_json: message.to_string(),
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
            ("connect", [id, connect_info]) => {
                let tab_id = find(tab_id_of(id)?)?.id;
                let connect_info_object = properties(connect_info, "connectInfo")?;
                refuse_document_id(connect_info_object)?;
                let frame_id = optional_frame_id(connect_info_object)?;
                Ok(Action::Connect {
                    tab_id,
                    frame_id,
                    name_json: api::port_name_of(connect_info)?,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/insertCSS
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/removeCSS
            ("executeScript" | "insertCSS" | "removeCSS", [id, details]) => {
                let kind = match function {
                    "executeScript" => InjectionKind::Script,
                    "insertCSS" => InjectionKind::InsertStyleSheet,
                    _ => InjectionKind::RemoveStyleSheet,
                };
                let tab_id = tab_or_current(id)?;
                Ok(Action::Inject {
                    tab_id,
                    injection: self.injection(kind, details)?,
                })
            }
            (
                "query" | "get" | "getCurrent" | "create" | "update" | "remove" | "reload" | "sendMessage"
                | "executeScript" | "insertCSS" | "removeCSS" | "discard" | "duplicate" | "goBack" | "goForward"
                | "getZoom" | "setZoom" | "getZoomSettings" | "setZoomSettings" | "warmup" | "detectLanguage",
                _,
            ) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("tabs.{function}() is not supported")),
        }
    }

    /// The tabs that match the query, given the window that the caller acts from and the window that had the focus last.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/query
    fn query(
        &self,
        query_info: &Map<String, Value>,
        tabs: &[Tab],
        current_window_id: Option<u64>,
        last_focused_window_id: Option<u64>,
    ) -> Result<Vec<Value>, String> {
        let active = optional_bool(query_info, "active")?;
        let highlighted = optional_bool(query_info, "highlighted")?;
        let current_window = optional_bool(query_info, "currentWindow")?;
        let last_focused_window = optional_bool(query_info, "lastFocusedWindow")?;
        let pinned = optional_bool(query_info, "pinned")?;
        let audible = optional_bool(query_info, "audible")?;
        let muted = optional_bool(query_info, "muted")?;
        let discarded = optional_bool(query_info, "discarded")?;
        let title = optional_string(query_info, "title")?;
        if title.is_some_and(|title| title.chars().nth(MAX_TITLE_LENGTH).is_some()) {
            return Err("title is too long".to_owned());
        }
        let window_id = match query_info.get("windowId") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_i64().ok_or("windowId is not an integer")?),
        };
        let index = match query_info.get("index") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_u64().ok_or("index is not an integer")?),
        };
        let loading = match optional_string(query_info, "status")? {
            None => None,
            Some("loading") => Some(true),
            Some("complete") => Some(false),
            Some(status) => return Err(format!("{status} is not a status")),
        };
        let urls = match query_info.get("url") {
            None | Some(Value::Null) => None,
            Some(Value::String(pattern)) => Some(vec![pattern.as_str()]),
            Some(Value::Array(patterns)) if patterns.len() <= MAX_QUERY_URL_PATTERNS => Some(
                patterns
                    .iter()
                    .map(|pattern| pattern.as_str().ok_or("A URL pattern is not a string"))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => return Err("url is not a URL pattern or a list of them".to_owned()),
        };
        let urls = urls
            .map(|urls| MatchPatternSet::parse_tab_query(urls, &self.uuid))
            .transpose()?;

        let is_in_current_window = |tab: &Tab| Some(tab.window_id) == current_window_id;
        let is_in_window = |tab: &Tab, id: i64| {
            if id == WINDOW_ID_CURRENT {
                return is_in_current_window(tab);
            }
            u64::try_from(id) == Ok(tab.window_id)
        };

        Ok(tabs
            .iter()
            .filter(|tab| active.is_none_or(|active| tab.active == active))
            .filter(|tab| highlighted.is_none_or(|highlighted| tab.active == highlighted))
            .filter(|tab| current_window.is_none_or(|current| is_in_current_window(tab) == current))
            .filter(|tab| {
                last_focused_window.is_none_or(|focused| (Some(tab.window_id) == last_focused_window_id) == focused)
            })
            .filter(|tab| window_id.is_none_or(|id| is_in_window(tab, id)))
            .filter(|tab| pinned.is_none_or(|pinned| tab.pinned == pinned))
            .filter(|tab| audible.is_none_or(|audible| tab.audible == audible))
            .filter(|tab| muted.is_none_or(|muted| tab.muted == muted))
            // FIXME: Tell extensions which tabs are discarded.
            .filter(|_| discarded.is_none_or(|discarded| !discarded))
            .filter(|tab| index.is_none_or(|index| u64::from(tab.index) == index))
            .filter(|tab| loading.is_none_or(|loading| tab.loading == loading))
            // NB: A tab whose URL and title the extension does not see matches no query for them.
            .filter(|tab| {
                (urls.is_none() && title.is_none())
                    || (self.sees_details_of(tab.url)
                        && urls
                            .as_ref()
                            .is_none_or(|urls| parse_url(tab.url).is_some_and(|url| urls.matches(&url)))
                        && title.is_none_or(|title| title_matches(title, tab.title)))
            })
            .map(|tab| self.tab_json(tab))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEME: &str = ExtensionFlavor::Firefox.scheme();
    const UUID: &str = "0b0c3e4a-5f6d-4e7a-8b9c-0d1e2f3a4b5c";

    fn access(permissions: &[&str]) -> TabAccess {
        let mut manifest = Manifest::default();
        for permission in permissions {
            if permission.contains(':') || *permission == "<all_urls>" {
                manifest.permissions.hosts.push((*permission).to_owned());
            } else {
                manifest.permissions.api.push((*permission).to_owned());
            }
        }
        TabAccess::new(&manifest, ExtensionFlavor::Firefox, UUID)
    }

    fn tabs() -> Vec<Tab<'static>> {
        vec![
            Tab {
                id: 1,
                index: 0,
                window_id: 1,
                active: true,
                focused: true,
                url: "https://a.example/page",
                title: "Page A",
                fav_icon_url: Some("https://a.example/favicon.ico"),
                ..Tab::default()
            },
            Tab {
                id: 2,
                index: 1,
                window_id: 1,
                loading: true,
                zoom: 1.5,
                url: "https://b.example/",
                title: "Page B",
                ..Tab::default()
            },
            Tab {
                id: 3,
                index: 0,
                window_id: 2,
                active: true,
                url: "https://a.example/other",
                title: "Other window",
                ..Tab::default()
            },
        ]
    }

    fn windows() -> Vec<Window> {
        vec![
            Window {
                id: 1,
                focused: true,
                is_last_focused: true,
                ..Window::default()
            },
            Window {
                id: 2,
                ..Window::default()
            },
        ]
    }

    fn query(access: &TabAccess, query_info: Value) -> Result<Vec<Value>, String> {
        match access.handle("query", &[query_info], &tabs(), &windows(), None)? {
            Action::Result(json) => Ok(serde_json::from_str::<Vec<Value>>(&json).unwrap()),
            action => panic!("query() asks for {action:?}"),
        }
    }

    fn ids(tabs: &[Value]) -> Vec<u64> {
        tabs.iter().map(|tab| tab["id"].as_u64().unwrap()).collect()
    }

    #[test]
    fn details_need_the_tabs_permission_or_a_host_permission() {
        let tab = &tabs()[0];
        let without = access(&[]).tab_json(tab);
        assert_eq!(without["id"], 1);
        assert_eq!(without["status"], "complete");
        assert!(without.get("url").is_none());
        assert!(without.get("title").is_none());
        assert!(without.get("favIconUrl").is_none());
        for permissions in [&["tabs"][..], &["*://a.example/*"][..]] {
            let with = access(permissions).tab_json(tab);
            assert_eq!(with["url"], "https://a.example/page");
            assert_eq!(with["title"], "Page A");
            assert_eq!(with["favIconUrl"], "https://a.example/favicon.ico");
        }
        assert!(access(&["*://b.example/*"]).tab_json(tab).get("url").is_none());
    }

    #[test]
    fn host_permissions_grant_every_path_of_their_hosts() {
        let access = access(&["https://a.example/other/*"]);
        let tab = &tabs()[0];
        assert_eq!(access.tab_json(tab)["url"], "https://a.example/page");
        assert!(access.may_inject_into("https://a.example/page", None, false));
        assert!(access.may_inject_into("about:blank", Some("https://a.example/page"), true));
        assert!(!access.may_inject_into("http://a.example/page", None, false));
        assert!(!access.may_inject_into("https://b.example/other/", None, false));
    }

    #[test]
    fn queries_match_what_the_extension_sees() {
        let with_tabs = access(&["tabs"]);
        assert_eq!(ids(&query(&with_tabs, Value::Null).unwrap()), [1, 2, 3]);
        assert_eq!(
            ids(&query(&with_tabs, json!({"active": true, "currentWindow": true})).unwrap()),
            [1]
        );
        assert_eq!(ids(&query(&with_tabs, json!({"active": true})).unwrap()), [1, 3]);
        assert_eq!(ids(&query(&with_tabs, json!({"status": "loading"})).unwrap()), [2]);
        assert_eq!(
            ids(&query(&with_tabs, json!({"url": "*://a.example/*"})).unwrap()),
            [1, 3]
        );
        assert_eq!(
            ids(&query(
                &with_tabs,
                json!({"url": ["*://b.example/*", "https://a.example/page"]})
            )
            .unwrap()),
            [1, 2]
        );
        assert_eq!(ids(&query(&with_tabs, json!({"title": "Page ?"})).unwrap()), [1, 2]);
        assert_eq!(ids(&query(&with_tabs, json!({"title": "*window"})).unwrap()), [3]);
        assert_eq!(ids(&query(&with_tabs, json!({"index": 1})).unwrap()), [2]);
        assert_eq!(
            ids(&query(&with_tabs, json!({"windowId": -2, "active": true})).unwrap()),
            [1]
        );
        assert_eq!(ids(&query(&with_tabs, json!({"windowId": 1})).unwrap()), [1, 2]);
        assert_eq!(ids(&query(&with_tabs, json!({"currentWindow": true})).unwrap()), [1, 2]);

        // NB: Without the permission, no tab matches a query for its URL or its title.
        let without = access(&[]);
        assert_eq!(
            ids(&query(&without, json!({"url": "<all_urls>"})).unwrap()),
            Vec::<u64>::new()
        );
        assert_eq!(ids(&query(&without, json!({"title": "*"})).unwrap()), Vec::<u64>::new());
        assert_eq!(ids(&query(&without, json!({"active": false})).unwrap()), [2]);

        assert!(query(&with_tabs, json!({"url": "not a pattern"})).is_err());
        assert!(query(&with_tabs, json!({"status": "done"})).is_err());
        assert!(query(&with_tabs, json!({"active": 1})).is_err());
        assert!(query(&with_tabs, json!([])).is_err());
    }

    #[test]
    fn queries_find_the_pages_of_the_extension_only() {
        const OTHER_UUID: &str = "11111111-2222-4333-8444-555555555555";
        let own_page = format!("{SCHEME}://{UUID}/app/app.html");
        let other_page = format!("{SCHEME}://{OTHER_UUID}/app/app.html");
        let tabs = [
            Tab {
                id: 1,
                url: &own_page,
                ..Tab::default()
            },
            Tab {
                id: 2,
                url: &other_page,
                ..Tab::default()
            },
        ];
        let query = |access: &TabAccess, url: &str| match access.handle(
            "query",
            &[json!({ "url": url })],
            &tabs,
            &windows(),
            None,
        ) {
            Ok(Action::Result(json)) => Ok(ids(&serde_json::from_str::<Vec<Value>>(&json).unwrap())),
            Ok(action) => panic!("query() asks for {action:?}"),
            Err(error) => Err(error),
        };
        for access in [access(&[]), access(&["tabs", "<all_urls>"])] {
            assert_eq!(query(&access, &own_page), Ok(vec![1]));
            assert_eq!(query(&access, &format!("{SCHEME}://{UUID}/*")), Ok(vec![1]));
            assert_eq!(query(&access, &format!("{SCHEME}://*/app/*")), Ok(vec![1]));
            assert_eq!(query(&access, &other_page), Ok(vec![]));
            assert_eq!(query(&access, &format!("{SCHEME}://*.{UUID}/*")), Ok(vec![]));
            assert_eq!(query(&access, &format!("{SCHEME}://{UUID}:1/*")), Ok(vec![]));
            assert!(query(&access, &format!("{SCHEME}:/{UUID}/*")).is_err());
        }
    }

    #[test]
    fn titles_match_patterns() {
        assert!(title_matches("*", ""));
        assert!(title_matches("a*c", "abbbc"));
        assert!(title_matches("a*b*c", "a-b-b-c"));
        assert!(title_matches("?b", "ab"));
        assert!(!title_matches("a*c", "abcd"));
        assert!(!title_matches("abc", "ab"));
        assert!(title_matches("*a", "*ba"));
    }

    #[test]
    fn titles_and_title_patterns_are_bounded() {
        let long = "a".repeat(MAX_TITLE_LENGTH + 1);
        assert_eq!(bounded_title(&long).len(), MAX_TITLE_LENGTH);
        assert_eq!(bounded_title("äb"), "äb");
        let error = query(&access(&["tabs"]), json!({ "title": long })).unwrap_err();
        assert_eq!(error, "title is too long");
        assert!(query(&access(&["tabs"]), json!({ "title": "a".repeat(MAX_TITLE_LENGTH) })).is_ok());
    }

    #[test]
    fn functions_name_existing_tabs() {
        let access = access(&["tabs"]);
        let handle = |function: &str, arguments: Value| {
            access.handle(function, arguments.as_array().unwrap(), &tabs(), &windows(), Some(2))
        };
        let Ok(Action::Result(tab)) = handle("get", json!([3])) else {
            panic!("get() fails");
        };
        assert_eq!(serde_json::from_str::<Value>(&tab).unwrap()["id"], 3);
        assert!(handle("get", json!([4])).is_err());
        assert!(handle("get", json!(["1"])).is_err());
        assert!(handle("get", json!([-1])).is_err());
        let Ok(Action::Result(tab)) = handle("getCurrent", json!([])) else {
            panic!("getCurrent() fails");
        };
        assert_eq!(serde_json::from_str::<Value>(&tab).unwrap()["id"], 2);
        assert_eq!(
            access.handle("getCurrent", &[], &tabs(), &windows(), None),
            Ok(Action::Result("null".to_owned()))
        );
        assert_eq!(handle("remove", json!([[3, 1, 3]])), Ok(Action::Remove(vec![3, 1])));
        assert_eq!(handle("remove", json!([2])), Ok(Action::Remove(vec![2])));
        assert!(handle("remove", json!([[1, 4]])).is_err());
        assert_eq!(
            handle("reload", json!([null, {"bypassCache": true}])),
            Ok(Action::Reload {
                tab_id: 1,
                bypass_cache: true
            })
        );
        assert_eq!(
            handle("update", json!([2, {"active": true}])),
            Ok(Action::Update {
                tab_id: 2,
                url: None,
                active: Some(true),
                muted: None,
            })
        );
        assert_eq!(
            handle("update", json!([2, {"muted": true}])),
            Ok(Action::Update {
                tab_id: 2,
                url: None,
                active: None,
                muted: Some(true),
            })
        );
        assert_eq!(
            handle("discard", json!([[2, 3, 2]])),
            Err("tabs.discard() is not supported".to_owned())
        );
        assert!(handle("discard", json!([9])).is_err());
        assert_eq!(
            handle("duplicate", json!([2, {"active": false}])),
            Ok(Action::Create {
                url: Some("https://b.example/".to_owned()),
                active: false,
                source_tab: Some(2),
            })
        );
        let file_tab = [Tab {
            id: 7,
            url: "file:///home/user/notes.txt",
            ..Tab::default()
        }];
        assert_eq!(
            access.handle("duplicate", &[json!(7), Value::Null], &file_tab, &[], None),
            Err("Tab 7 cannot be duplicated".to_owned())
        );
        assert_eq!(
            handle("goBack", json!([null])),
            Ok(Action::Traverse { tab_id: 1, delta: -1 })
        );
        assert_eq!(
            handle("goForward", json!([2])),
            Ok(Action::Traverse { tab_id: 2, delta: 1 })
        );
        assert_eq!(handle("getZoom", json!([2])), Ok(Action::Result("1.5".to_owned())));
        assert_eq!(
            handle("setZoom", json!([null, 2])),
            Ok(Action::SetZoom { tab_id: 1, zoom: 2.0 })
        );
        assert!(handle("setZoom", json!([null, -1])).is_err());
        assert!(handle("setZoom", json!([null, "2"])).is_err());
        assert_eq!(
            handle(
                "setZoomSettings",
                json!([null, {"mode": "automatic", "scope": "per-origin"}])
            ),
            Ok(Action::Result("null".to_owned()))
        );
        assert_eq!(
            handle("setZoomSettings", json!([null, {"mode": "manual"}])),
            Err(r#"Unsupported zoom settings: {"mode":"manual"}"#.to_owned())
        );
        assert_eq!(handle("warmup", json!([2])), Ok(Action::Result("null".to_owned())));
        assert!(handle("warmup", json!([9])).is_err());
        assert_eq!(
            handle("detectLanguage", json!([null])),
            Ok(Action::Result(r#""und""#.to_owned()))
        );
        assert!(handle("update", json!([2, null])).is_err());
        assert!(handle("nothing", json!([])).is_err());
        assert!(handle("get", json!([])).is_err());
    }

    #[test]
    fn tabs_open_only_web_pages_and_the_extensions_own() {
        let access = access(&[]);
        let create = |url: &str| access.handle("create", &[json!({ "url": url })], &[], &[], None);
        assert_eq!(
            create("https://example.org/"),
            Ok(Action::Create {
                url: Some("https://example.org/".to_owned()),
                active: true,
                source_tab: None,
            })
        );
        assert_eq!(
            create("page.html"),
            Ok(Action::Create {
                url: Some(format!("{SCHEME}://{UUID}/page.html")),
                active: true,
                source_tab: None,
            })
        );
        assert!(create("about:blank").is_ok());
        assert!(create("javascript:alert(1)").is_err());
        assert!(create("file:///etc/passwd").is_err());
        assert!(create("data:text/html,hi").is_err());
        assert!(create(&format!("{SCHEME}://other/page.html")).is_err());
        assert!(create(&format!("https://example.org/{}", "a".repeat(MAX_URL_LENGTH))).is_err());
        assert_eq!(
            access.handle("create", &[json!({ "active": false })], &[], &[], None),
            Ok(Action::Create {
                url: None,
                active: false,
                source_tab: None,
            })
        );
    }

    #[test]
    fn ports_connect_to_a_tab_that_exists_and_to_a_frame_of_it() {
        let connect = |arguments: Value| {
            let Value::Array(arguments) = arguments else {
                unreachable!()
            };
            access(&[]).handle("connect", &arguments, &tabs(), &windows(), None)
        };
        assert_eq!(
            connect(json!([2, {"name": "port", "frameId": 0}])),
            Ok(Action::Connect {
                tab_id: 2,
                frame_id: Some(0),
                name_json: r#""port""#.to_owned()
            })
        );
        assert_eq!(
            connect(json!([2, null])),
            Ok(Action::Connect {
                tab_id: 2,
                frame_id: None,
                name_json: "\"\"".to_owned()
            })
        );
        assert!(connect(json!([1000, null])).is_err());
        assert!(connect(json!([2, {"name": 1}])).is_err());
    }

    #[test]
    fn messages_go_to_a_tab_that_exists_and_to_a_frame_of_it() {
        let send = |arguments: Value| {
            let Value::Array(arguments) = arguments else {
                unreachable!()
            };
            access(&[]).handle("sendMessage", &arguments, &tabs(), &windows(), None)
        };
        assert_eq!(
            send(json!([2, {"a": [1]}, null])),
            Ok(Action::SendMessage {
                tab_id: 2,
                frame_id: None,
                message_json: r#"{"a":[1]}"#.to_owned()
            })
        );
        assert_eq!(
            send(json!([2, "hi", {"frameId": 0}])),
            Ok(Action::SendMessage {
                tab_id: 2,
                frame_id: Some(0),
                message_json: r#""hi""#.to_owned()
            })
        );
        assert!(send(json!([7, "hi", null])).is_err());
        assert!(send(json!([2, "hi", {"frameId": -1}])).is_err());
        assert!(send(json!([2, "hi", {"documentId": "A"}])).is_err());
        assert!(send(json!([2, "hi", {"documentId": null}])).is_ok());
        assert!(send(json!([2, "hi", "frame"])).is_err());
        assert!(send(json!([2, "hi"])).is_err());
    }

    #[test]
    fn injections_go_into_frames_with_host_permission() {
        let access = access(&["*://a.example/*"]);
        assert!(access.may_inject_into("https://a.example/page", None, false));
        assert!(!access.may_inject_into("https://b.example/page", None, false));
        assert!(!access.may_inject_into("about:blank", Some("https://a.example/page"), false));
        assert!(access.may_inject_into("about:blank", Some("https://a.example/page"), true));
        assert!(access.may_inject_into("about:srcdoc", Some("https://a.example/page"), true));
        assert!(!access.may_inject_into("about:blank", Some("https://b.example/page"), true));
        assert!(!access.may_inject_into("about:blank", None, true));
        assert!(!access.may_inject_into(&format!("{SCHEME}://{UUID}/page.html"), None, true));
        assert!(!access.may_inject_into("data:text/html,hi", None, true));
        assert!(!access.may_inject_into("not a URL", None, true));
        // NB: The tabs permission shows tabs, but lets nothing in.
        assert!(!self::access(&["tabs"]).may_inject_into("https://a.example/page", None, false));
    }

    #[test]
    fn injection_details_are_checked() {
        let access = access(&[]);
        let inject = |function: &str, arguments: Value| {
            let Value::Array(arguments) = arguments else {
                unreachable!()
            };
            access.handle(function, &arguments, &tabs(), &windows(), None)
        };
        assert_eq!(
            inject("executeScript", json!([null, {"code": "1"}])),
            Ok(Action::Inject {
                tab_id: 1,
                injection: Injection {
                    kind: InjectionKind::Script,
                    sources: vec![InjectionSource::Code("1".to_owned())],
                    all_frames: false,
                    frame_ids: vec![0],
                    match_about_blank: false,
                    run_at: RunAt::DocumentIdle,
                    world: ContentScriptWorld::Isolated,
                    is_user_style_sheet: false,
                    is_of_scripting_api: false,
                }
            })
        );
        assert_eq!(
            inject(
                "insertCSS",
                json!([2, {"file": "/a/../b.css", "frameId": 3, "runAt": "document_start", "cssOrigin": "user", "matchAboutBlank": true}])
            ),
            Ok(Action::Inject {
                tab_id: 2,
                injection: Injection {
                    kind: InjectionKind::InsertStyleSheet,
                    sources: vec![InjectionSource::File {
                        url: format!("{SCHEME}://{UUID}/b.css"),
                        path: "/b.css".to_owned()
                    }],
                    all_frames: false,
                    frame_ids: vec![3],
                    match_about_blank: true,
                    run_at: RunAt::DocumentStart,
                    world: ContentScriptWorld::Isolated,
                    is_user_style_sheet: true,
                    is_of_scripting_api: false,
                }
            })
        );
        let Ok(Action::Inject { injection, .. }) = inject("removeCSS", json!([1, {"code": "", "allFrames": true}]))
        else {
            panic!("removeCSS() fails");
        };
        assert_eq!(injection.kind, InjectionKind::RemoveStyleSheet);
        assert!(injection.all_frames);
        assert_eq!(injection.frame_ids, vec![0]);

        assert!(inject("executeScript", json!([7, {"code": "1"}])).is_err());
        assert!(inject("executeScript", json!([1, {}])).is_err());
        assert!(inject("executeScript", json!([1, {"code": "1", "file": "a.js"}])).is_err());
        assert!(
            inject(
                "executeScript",
                json!([1, {"code": "1", "allFrames": true, "frameId": 0}])
            )
            .is_err()
        );
        assert!(inject("executeScript", json!([1, {"code": "1", "runAt": "later"}])).is_err());
        assert!(inject("insertCSS", json!([1, {"code": "", "cssOrigin": "agent"}])).is_err());
        assert!(inject("executeScript", json!([1, {"file": "https://a.example/a.js"}])).is_err());
        assert!(inject("executeScript", json!([1, {"file": format!("{SCHEME}://other/a.js")}])).is_err());
        assert!(inject("executeScript", json!([1, null])).is_err());
        assert!(inject("executeScript", json!([1])).is_err());
    }

    #[test]
    fn updates_show_only_what_the_extension_sees() {
        let tab = &tabs()[0];
        let changes = Changes {
            title: true,
            ..Changes::default()
        };
        assert_eq!(access(&[]).updated_event_arguments(tab, changes), None);
        let arguments = access(&["tabs"]).updated_event_arguments(tab, changes).unwrap();
        let arguments: Value = serde_json::from_str(&arguments).unwrap();
        assert_eq!(arguments[0], 1);
        assert_eq!(arguments[1], json!({"title": "Page A"}));
        assert_eq!(arguments[2]["title"], "Page A");
        let status = Changes {
            status: true,
            title: true,
            ..Changes::default()
        };
        let arguments = access(&[]).updated_event_arguments(tab, status).unwrap();
        let arguments: Value = serde_json::from_str(&arguments).unwrap();
        assert_eq!(arguments[1], json!({"status": "complete"}));

        // NB: Whether the tab is pinned or audible needs no permission.
        let pinned = Changes {
            pinned: true,
            audible: true,
            ..Changes::default()
        };
        let arguments = access(&[]).updated_event_arguments(tab, pinned).unwrap();
        let arguments: Value = serde_json::from_str(&arguments).unwrap();
        assert_eq!(arguments[1], json!({"pinned": false, "audible": false}));
    }
}
