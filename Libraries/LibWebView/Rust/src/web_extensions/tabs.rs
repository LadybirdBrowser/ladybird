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

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use liburl_rust::url::ExtensionFlavor;
use liburl_rust::{BasicParseOptions, basic_parse};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use serde_json::{Map, Value, json};

use super::api::{self, MAX_ARGUMENTS_LENGTH};
use super::cookies;
use super::manifest::{ContentScriptWorld, Manifest, RunAt};
use super::parse_url;
use super::sessions;
use super::ui_text::sanitize_ui_text;
use super::window_model::{Window, WindowState};
use super::windows::{self, WINDOW_ID_CURRENT};

/// How a request failed: its message, and the tabs that it named that the Hub knows no such tab for.
#[derive(Debug, PartialEq)]
pub struct RequestError {
    pub message: String,
    pub unknown_tab_ids: Vec<u64>,
}

thread_local! {
    /// The tab IDs of the "Invalid tab ID" errors of the request that runs, each once.
    static UNKNOWN_TAB_IDS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// The error of a request that names a tab that the Hub does not know, which it keeps for the RequestError.
pub(super) fn invalid_tab_id(tab_id: u64) -> String {
    UNKNOWN_TAB_IDS.with_borrow_mut(|ids| {
        // NB: A request names at most MAX_TAB_IDS tabs in a list, and a few more one by one.
        if !ids.contains(&tab_id) && ids.len() < MAX_TAB_IDS {
            ids.push(tab_id);
        }
    });
    format!("Invalid tab ID: {tab_id}")
}

/// The longest URL that an extension may open in a tab.
const MAX_URL_LENGTH: usize = 2 * 1024 * 1024;

/// The most tabs that one call may remove, and the most URL patterns of a query.
const MAX_TAB_IDS: usize = 1024;
const MAX_QUERY_URL_PATTERNS: usize = 1024;

pub(super) const QUERY_KEYS: &[&str] = &[
    "active",
    "attention",
    "audible",
    "autoDiscardable",
    "camera",
    "cookieStoreId",
    "currentWindow",
    "discarded",
    "frozen",
    "groupId",
    "hidden",
    "highlighted",
    "index",
    "lastFocusedWindow",
    "microphone",
    "muted",
    "openerTabId",
    "pinned",
    "screen",
    "splitViewId",
    "status",
    "title",
    "url",
    "windowId",
    "windowType",
];

/// The most characters of the title of a tab that extensions see, and of a pattern that a query matches titles with.
pub const MAX_TITLE_LENGTH: usize = 4096;

/// The title of a page, as extensions see it.
pub fn bounded_title(title: &str) -> &str {
    match title.char_indices().nth(MAX_TITLE_LENGTH) {
        Some((end, _)) => &title[..end],
        None => title,
    }
}

/// What a tab shares of the user's screen, as sharingState.screen and the screen property of a query name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedScreen {
    Screen,
    Window,
}

impl SharedScreen {
    fn name(self) -> &'static str {
        match self {
            Self::Screen => "Screen",
            Self::Window => "Window",
        }
    }
}

/// How a query matches tabs by what they share of the user's screen.
#[derive(Clone, Copy)]
enum ScreenQuery {
    Sharing(bool),
    /// A kind of sharing, of which None is one that the browser never does.
    Kind(Option<SharedScreen>),
}

impl ScreenQuery {
    fn parse(query: &Map<String, Value>) -> Result<Option<Self>, String> {
        Ok(match query.get("screen") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(sharing)) => Some(Self::Sharing(*sharing)),
            Some(Value::String(kind)) => Some(Self::Kind(match kind.as_str() {
                "Screen" => Some(SharedScreen::Screen),
                "Window" => Some(SharedScreen::Window),
                "Application" => None,
                _ => return Err("screen is not a boolean or a screen sharing type".to_owned()),
            })),
            Some(_) => return Err("screen is not a boolean or a screen sharing type".to_owned()),
        })
    }

    fn matches(self, screen: Option<SharedScreen>) -> bool {
        match self {
            Self::Sharing(sharing) => screen.is_some() == sharing,
            Self::Kind(kind) => kind.is_some() && kind == screen,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum MuteReason<'a> {
    User,
    Extension(&'a str),
}

/// A tab, as the Hub describes it.
#[derive(Clone, Debug, Default)]
pub struct Tab<'a> {
    pub id: u64,
    pub opener_tab_id: Option<u64>,
    pub successor_tab_id: Option<u64>,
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
    pub discarded: bool,
    pub auto_discardable: bool,
    pub mute_reason: Option<MuteReason<'a>>,
    pub camera: bool,
    pub microphone: bool,
    pub screen: Option<SharedScreen>,
    pub loading: bool,
    /// The zoom factor of the tab, where 1 is no zoom.
    pub zoom: f64,
    /// The zoom factor that the browser gives a page by default, which tabs.setZoom() with 0 sets.
    pub default_zoom: f64,
    pub zoom_is_per_tab: bool,
    /// When the tab was last active, in milliseconds since the epoch.
    pub last_accessed: i64,
    pub width: i32,
    pub height: i32,
    pub url: &'a str,
    pub title: &'a str,
    pub fav_icon_url: Option<&'a str>,
    /// Whether the tab is in a private window.
    pub incognito: bool,
}

impl Tab<'_> {
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/MutedInfo
    fn muted_info(&self) -> Value {
        match self.mute_reason {
            None => json!({ "muted": self.muted }),
            Some(MuteReason::User) => json!({ "muted": self.muted, "reason": "user" }),
            Some(MuteReason::Extension(id)) => json!({ "muted": self.muted, "reason": "extension", "extensionId": id }),
        }
    }

    fn sharing_state(&self) -> Value {
        let mut state = json!({ "camera": self.camera, "microphone": self.microphone });
        if let Some(screen) = self.screen {
            state["screen"] = json!(screen.name());
        }
        state
    }
}

/// The left, top, width and height of a window, each if it is given.
pub type PartialBounds = [Option<i32>; 4];

/// A move of a tab that the UI does, from the window with one key to the index of the window with another, which may be
/// the same.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabMove {
    pub tab_id: u64,
    pub from_key: u64,
    pub to_key: u64,
    pub index: u32,
}

/// What the Hub asks the UI that reported the windows to do. The call settles once the UI answers, with what the model
/// tells then, after the reports of the change.
#[derive(Debug, PartialEq)]
pub enum UiRequest {
    /// tabs.move(): resolves with the tabs that moved.
    MoveTabs(Vec<TabMove>),
    /// tabs.highlight(): shows the tab in its window, and resolves with the window, with its tabs if `populate`.
    ActivateTab {
        tab_id: u64,
        window_key: u64,
        window_id: u64,
        populate: bool,
    },
    /// windows.create(), from the window that the caller acts from: opens a window with tabs for the URLs, or with the
    /// tab that moves to it, or with a new tab, and resolves with it and its tabs.
    OpenWindow {
        from_key: u64,
        title_preface: Option<String>,
        urls: Vec<String>,
        allow_scripts_to_close: bool,
        tab_id: Option<u64>,
        state: Option<WindowState>,
        is_popup: bool,
        bounds: PartialBounds,
        is_private: bool,
    },
    /// windows.update(): resolves with the window.
    ChangeWindow {
        window_key: u64,
        window_id: u64,
        focused: bool,
        title_preface: Option<String>,
        state: Option<WindowState>,
        bounds: PartialBounds,
        draw_attention: bool,
    },
    /// windows.remove(): closes the window once its pages may close, as a user closes it.
    RemoveWindow { window_key: u64 },
}

/// The page that calls a function of the API: the tab that it is in, or for a page in no tab, such as a popup, the
/// window that it acts from, if that is not the window that had the focus last.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Caller {
    pub tab: Option<u64>,
    pub window: Option<u64>,
}

impl From<Option<u64>> for Caller {
    fn from(tab: Option<u64>) -> Self {
        Self { tab, window: None }
    }
}

/// Where the UI of the window with the key puts a tab that tabs.create() opened, once it is there: pinned, and at the
/// index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CreatedTabPlacement {
    pub window_key: u64,
    pub pinned: bool,
    pub index: Option<u32>,
}

/// The index that the properties name, if any.
fn optional_index(object: &Map<String, Value>) -> Result<Option<u32>, String> {
    match object.get("index") {
        None | Some(Value::Null) => Ok(None),
        Some(index) => Ok(Some(
            index
                .as_u64()
                .ok_or("index is not a position in a window")?
                .min(u64::from(u32::MAX)) as u32,
        )),
    }
}

/// Where a new tab goes in the window. Only a UI pins and moves tabs, so in a window that no UI reported the tab opens
/// as it would without the pin and the index.
// NB: An index past the last tab is the end of the window, which the new tab makes one longer.
fn created_tab_placement(
    window_id: u64,
    pinned: bool,
    index: Option<u32>,
    tabs: &[Tab],
    windows: &[Window],
) -> Option<CreatedTabPlacement> {
    let window_key = windows::key_of(window_id, windows)?;
    let count = tabs.iter().filter(|tab| tab.window_id == window_id).count();
    Some(CreatedTabPlacement {
        window_key,
        pinned,
        index: index.map(|index| index.min(u32::try_from(count).unwrap_or(u32::MAX))),
    })
}

/// A tab that selects the window for a new tab. Only an explicit opener appears in the new tab's openerTabId.
#[derive(Debug, PartialEq)]
pub enum SourceTab {
    Related(u64),
    Opener(u64),
}

#[derive(Debug, PartialEq)]
pub enum RelatedTabChange {
    Set(u64),
    Clear,
}

/// What a request asks the Hub to do.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// The call resolves with the JSON.
    Result(String),
    /// tabs.create() and tabs.duplicate(): opens a tab with the URL, or a blank one, in the window of the tab that it
    /// copies or else of the caller, and resolves with it. With `opens_window`, as windows.create() does from a window
    /// that no UI reported, where each tab is a window of its own, it resolves with the tab's window and its tabs.
    Create {
        url: Option<String>,
        active: bool,
        muted: bool,
        source_tab: Option<SourceTab>,
        /// The title to show in place of loading the page until the tab is selected.
        discarded_title: Option<String>,
        opens_window: bool,
        allow_scripts_to_close: bool,
        placement: Option<CreatedTabPlacement>,
    },
    /// tabs.update(): loads the URL in the tab, makes it active, or mutes it, and has the UI of the window with the key
    /// pin or unpin it, and resolves with it.
    Update {
        tab_id: u64,
        url: Option<String>,
        active: Option<bool>,
        load_replace: bool,
        muted: Option<bool>,
        auto_discardable: Option<bool>,
        opener: Option<RelatedTabChange>,
        successor: Option<RelatedTabChange>,
        pinned: Option<(bool, u64)>,
    },
    Ui(UiRequest),
    /// Change the order in which tabs are selected on close without moving them in the strip.
    MoveInSuccession {
        tab_ids: Vec<u64>,
        reference: Option<u64>,
        append: bool,
        insert: bool,
    },
    /// tabs.remove(): closes the tabs.
    Remove(Vec<u64>),
    /// Drop the documents of background tabs, keeping their places and their IDs.
    Discard(Vec<u64>),
    /// tabs.detectLanguage() asks the page for the language it uses for translation.
    DetectLanguage(u64),
    /// Capture the viewport as a PNG, or as a JPEG with the given quality.
    Capture {
        tab_id: u64,
        jpeg_quality: Option<u8>,
        rect: Option<[i32; 4]>,
        scale: f64,
    },
    /// tabs.reload()
    Reload {
        tab_id: u64,
        bypass_cache: bool,
    },
    /// tabs.goBack() and tabs.goForward(): moves the tab by the delta in its session history.
    Traverse {
        tab_id: u64,
        delta: i32,
    },
    /// tabs.setZoom(): sets the zoom factor of the tab, or its default one for 0.
    SetZoom {
        tab_id: u64,
        zoom: f64,
    },
    /// tabs.setZoomSettings(): whether to keep this document's zoom independent of other tabs.
    SetZoomScope {
        tab_id: u64,
        per_tab: bool,
    },
    /// tabs.sendMessage(): sends the message, as JSON, to the content scripts and the other pages of the extension in the
    /// tab, or in the named frame or document of it, and resolves with the first answer.
    SendMessage {
        tab_id: u64,
        frame_id: Option<u64>,
        document_id: Option<[u64; 2]>,
        message_json: String,
    },
    /// tabs.connect(): opens a port with the name, as JSON, to the content scripts and the other pages of the extension
    /// in the tab, or in the named frame or document of it, and resolves with the ID of the port.
    Connect {
        tab_id: u64,
        frame_id: Option<u64>,
        document_id: Option<[u64; 2]>,
        name_json: String,
    },
    /// tabs.executeScript(), tabs.insertCSS(), tabs.removeCSS() and their scripting counterparts: put the scripts or
    /// the style sheets into the frames of the tab that the injection names, or take the style sheets out of them, if
    /// the extension has the host permission for them.
    Inject {
        tab_id: u64,
        injection: Injection,
    },
    /// search.query() and search.search(): searches for the text with the search engine with the name, or the default
    /// one, in the tab with the ID, or in a new window opened from the window with the key, or in a new tab, and
    /// resolves with nothing. With `opens_window`, as windows.create() does from a window that no UI knows, the
    /// search in a new tab is refused where a UI places tabs in windows.
    Search {
        text: String,
        engine: Option<String>,
        tab_id: Option<u64>,
        opens_window: bool,
        window_key: Option<u64>,
    },
    /// search.get(): resolves with the search engines of the browser.
    ListSearchEngines,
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
    /// The documents that it goes into, instead of naming frames.
    pub document_ids: Vec<[u64; 2]>,
    /// Whether it goes into about:blank and about:srcdoc frames, as the document that they inherit their origin from.
    pub match_about_blank: bool,
    pub run_at: RunAt,
    pub world: ContentScriptWorld,
    /// Whether a style sheet is of the user origin rather than the author origin.
    pub is_user_style_sheet: bool,
    /// Whether it is of the scripting API, which names the frame of each result, and takes a throw as a result.
    pub is_of_scripting_api: bool,
    /// The browser namespace returns a structured clone of the value. The chrome namespace takes JSON.
    pub clone_result: bool,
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
    pub discarded: bool,
    pub auto_discardable: bool,
    pub opener: bool,
    pub sharing_state: bool,
}

/// What an extension may see of tabs and open in them.
#[derive(Debug)]
pub struct TabAccess {
    has_tabs_permission: bool,
    has_tab_hide_permission: bool,
    has_cookies_permission: bool,
    pub(super) has_scripting_permission: bool,
    has_search_permission: bool,
    pub(super) session_values: Option<sessions::Values>,
    host_permissions: MatchPatternSet,
    has_all_urls: bool,
    has_active_tab_permission: bool,
    /// The tabs that the user invoked the extension in, with the activeTab permission, by the origin that each showed
    /// then, see grant_active_tab().
    active_tabs: HashMap<u64, String>,
    uuid: String,
    flavor: ExtensionFlavor,
    own_base_url: String,
    /// Whether the extension runs in private windows, which decides whether it may open them.
    pub private_browsing_allowed: bool,
}

/// The origin of the URL, if it is one of a web page, which is the only kind that activeTab grants.
pub(super) fn web_origin(url: &str) -> Option<String> {
    parse_url(url)
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(|url| url.origin().serialize())
}

/// The details of a call that takes one object.
pub(super) fn details(arguments: &[Value]) -> Result<&Map<String, Value>, String> {
    match arguments {
        [Value::Object(details)] => Ok(details),
        [_] => Err("The details are not an object".to_owned()),
        _ => Err("Wrong number of arguments".to_owned()),
    }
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

/// The namespace and local ID of a document, as serialized by Web::WebExtensions::document_id_for_api().
pub(super) fn parse_document_id(id: &str) -> Option<[u64; 2]> {
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (namespace, local) = id.split_at(16);
    Some([
        u64::from_str_radix(namespace, 16).ok()?,
        u64::from_str_radix(local, 16).ok()?,
    ])
}

/// An invalid document ID can never name a receiver. It must not turn a message into one for the entire tab.
fn optional_document_id(object: Option<&Map<String, Value>>) -> Result<Option<[u64; 2]>, String> {
    match object.and_then(|object| object.get("documentId")) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => parse_document_id(id)
            .map(Some)
            .ok_or_else(|| api::NO_RECEIVER_ERROR.to_owned()),
        Some(_) => Err("documentId is not a string".to_owned()),
    }
}

// Round the requested area out to whole CSS pixels, as Firefox does. Keep both edges within
// the range of CSS pixel coordinates, including when a fractional origin adds a pixel.
fn capture_rect(rect: &Value) -> Result<Option<[i32; 4]>, String> {
    if rect.is_null() {
        return Ok(None);
    }
    // CSSPixels stores a signed 26.6 fixed point number.
    const MAX_COORDINATE: f64 = (i32::MAX >> 6) as f64;
    let invalid = "Invalid capture rectangle";
    let coordinate = |key: &str| rect.get(key).and_then(Value::as_f64).ok_or(invalid);
    let extent = |offset, size| {
        let start = coordinate(offset)?;
        let length = coordinate(size)?;
        let end = (start + length).ceil();
        let start = start.floor();
        if length <= 0.0
            || start < -MAX_COORDINATE
            || end > MAX_COORDINATE
            || !(1.0..=MAX_COORDINATE).contains(&(end - start))
        {
            return Err(invalid);
        }
        Ok((start as i32, (end - start) as i32))
    };
    let (x, width) = extent("x", "width")?;
    let (y, height) = extent("y", "height")?;
    Ok(Some([x, y, width, height]))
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
fn zoom_settings(tab: &Tab) -> Value {
    let scope = if tab.zoom_is_per_tab { "per-tab" } else { "per-origin" };
    json!({ "mode": "automatic", "scope": scope, "defaultZoomFactor": tab.default_zoom })
}

/// The moves that tabs.move() asks the UI for, as other browsers do them: each tab in turn to the index of the window, or
/// of its own window, where -1 is the end, and each tab after the first of a window right after the one before it. A
/// tab that is the only one of its window and stays there does not move, and a pinned tab moves only among the pinned
/// tabs, and the others only after them.
fn move_steps(
    tab_ids: &[u64],
    target: Option<u64>,
    index: i64,
    tabs: &[Tab],
    windows: &[Window],
) -> Result<Vec<TabMove>, String> {
    // The tabs of each window in their order, as the moves before change them.
    let mut strips: Vec<(u64, Vec<u64>)> = Vec::new();
    for tab in tabs {
        match strips.iter_mut().find(|(window_id, _)| *window_id == tab.window_id) {
            Some((_, strip)) => strip.push(tab.id),
            None => strips.push((tab.window_id, vec![tab.id])),
        }
    }
    for window in windows {
        if !strips.iter().any(|(window_id, _)| *window_id == window.id) {
            strips.push((window.id, Vec::new()));
        }
    }
    let pinned_ids: HashSet<u64> = tabs.iter().filter(|tab| tab.pinned).map(|tab| tab.id).collect();
    let pinned = |id: u64| pinned_ids.contains(&id);
    let mut last_insertions: Vec<(u64, usize)> = Vec::new();
    let mut moves = Vec::new();
    for &tab_id in tab_ids {
        let from = strips
            .iter()
            .position(|(_, strip)| strip.contains(&tab_id))
            .ok_or_else(|| invalid_tab_id(tab_id))?;
        let from_window = strips[from].0;
        let to_window = target.unwrap_or(from_window);
        let to = strips
            .iter()
            .position(|(window_id, _)| *window_id == to_window)
            .ok_or_else(|| format!("Invalid window ID: {to_window}"))?;
        let is_same_window = from == to;
        if is_same_window && strips[to].1.len() == 1 {
            last_insertions.retain(|(window_id, _)| *window_id != to_window);
            last_insertions.push((to_window, 0));
            continue;
        }
        // NB: As other browsers do, a tab does not move between a private and a non-private window, and the call goes on.
        let is_private = |window_id: u64| windows.iter().any(|window| window.id == window_id && window.is_private);
        if !is_same_window && is_private(from_window) != is_private(to_window) {
            continue;
        }
        let (Some(from_key), Some(to_key)) = (
            windows::key_of(from_window, windows),
            windows::key_of(to_window, windows),
        ) else {
            return Err(format!("Tab {tab_id} cannot move to window {to_window}"));
        };
        let current_index = strips[from].1.iter().position(|id| *id == tab_id).unwrap_or(0);
        let length = strips[to].1.len();
        let mut insertion = match last_insertions.iter().find(|(window_id, _)| *window_id == to_window) {
            None => {
                let max_index = length - usize::from(is_same_window);
                usize::try_from(index).map_or(max_index, |index| index.min(max_index))
            }
            Some((_, last)) if is_same_window && current_index <= *last => *last,
            Some((_, last)) => last + 1,
        };
        let pinned_count = strips[to].1.iter().filter(|id| pinned(**id)).count();
        // Firefox accepts the boundary for both kinds of tab. A pinned tab
        // moving within its own strip ends up just before that boundary, and
        // the next move is relative to where this one actually ended up.
        if pinned(tab_id) {
            if insertion > pinned_count {
                continue;
            }
            if is_same_window {
                insertion = insertion.min(pinned_count - 1);
            }
        } else if insertion < pinned_count {
            continue;
        }
        strips[from].1.retain(|id| *id != tab_id);
        let insertion = insertion.min(strips[to].1.len());
        strips[to].1.insert(insertion, tab_id);
        last_insertions.retain(|(window_id, _)| *window_id != to_window);
        last_insertions.push((to_window, insertion));
        moves.push(TabMove {
            tab_id,
            from_key,
            to_key,
            index: u32::try_from(insertion).unwrap_or(u32::MAX),
        });
    }
    Ok(moves)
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
        let mut access = Self {
            has_tabs_permission: false,
            has_tab_hide_permission: false,
            has_cookies_permission: false,
            has_scripting_permission: false,
            has_search_permission: false,
            session_values: None,
            host_permissions: MatchPatternSet::default(),
            has_all_urls: false,
            has_active_tab_permission: false,
            active_tabs: HashMap::new(),
            uuid: uuid.to_owned(),
            flavor,
            own_base_url: format!("{}://{uuid}/", flavor.scheme()),
            private_browsing_allowed: false,
        };
        access.permissions_did_change(manifest);
        access
    }

    /// Takes the permissions of the manifest as they are now, as after the user granted or took away some.
    pub fn permissions_did_change(&mut self, manifest: &Manifest) {
        // NB: The manifest parser left out each host permission that is not a valid match pattern.
        self.host_permissions =
            MatchPatternSet::parse(manifest.permissions.hosts.iter().map(String::as_str)).unwrap_or_default();
        self.has_all_urls = manifest.permissions.hosts.iter().any(|host| host == "<all_urls>");
        self.has_tabs_permission = manifest.permissions.has("tabs");
        self.has_tab_hide_permission = manifest.permissions.has("tabHide");
        self.has_cookies_permission = manifest.permissions.has("cookies");
        self.has_scripting_permission = manifest.permissions.has("scripting");
        self.has_search_permission = manifest.permissions.has("search");
        if manifest.permissions.has("sessions") {
            self.session_values.get_or_insert_default();
        } else {
            self.session_values = None;
        }
        self.has_active_tab_permission = manifest.permissions.has("activeTab");
        if !self.has_active_tab_permission {
            self.active_tabs.clear();
        }
    }

    /// Each window uses one store, so a tab can only be opened in the store of its window.
    pub(super) fn check_cookie_store(&self, store: &str, is_private: bool) -> Result<(), String> {
        cookies::check_store(store, is_private, self.has_cookies_permission)
    }

    /// The user acted on the UI of the extension for the tab, which shows a page with the URL, as with its toolbar
    /// button or one of its menu items. With the activeTab permission, the extension then has host access to the origin
    /// of the page in the tab, until the tab shows a page of another origin or goes away. Returns whether it got that.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/permissions#activetab_permission
    // NB: As other browsers do, activeTab covers the tab's own documents of that origin, but no registered content
    //     script, webRequest or cookie.
    pub fn grant_active_tab(&mut self, tab_id: u64, url: &str) -> bool {
        let Some(origin) = web_origin(url).filter(|_| self.has_active_tab_permission) else {
            return false;
        };
        self.active_tabs.insert(tab_id, origin);
        true
    }

    /// Returns whether the tab lost its activeTab grant on navigation or close.
    pub fn tab_did_change(&mut self, tab_id: u64, url: Option<&str>) -> bool {
        // An unannounced tab has no TabRemoved event. Recently closed values have their own target.
        if url.is_none()
            && let Some(values) = &mut self.session_values
        {
            values.forget(sessions::Target::Tab(tab_id));
        }
        if let Some(origin) = self.active_tabs.get(&tab_id)
            && url.and_then(web_origin).as_ref() != Some(origin)
        {
            self.active_tabs.remove(&tab_id);
            return true;
        }
        false
    }

    pub fn active_tab_origins(&self) -> impl Iterator<Item = &String> {
        self.active_tabs.values()
    }

    /// Whether the user granted activeTab for the tab while it shows the page with the URL, see grant_active_tab().
    pub fn has_active_tab(&self, tab_id: u64, page_url: &str) -> bool {
        self.active_tabs
            .get(&tab_id)
            .is_some_and(|origin| web_origin(page_url).as_ref() == Some(origin))
    }

    fn is_own_url(&self, url: &str) -> bool {
        url.starts_with(&self.own_base_url)
    }

    /// Only captureVisibleTab() without a document rectangle accepts activeTab in place of <all_urls>.
    /// Limit <all_urls> to web pages and the extension's own documents.
    pub fn may_capture_tab(&self, tab_id: u64, url: &str, visible_only: bool) -> bool {
        (self.has_all_urls && (self.is_own_url(url) || web_origin(url).is_some()))
            || (visible_only && self.has_active_tab(tab_id, url))
    }

    /// Whether the extension has host access to the URL, in the tab with the ID if it is in one: with a host permission
    /// that grants the host of the URL, or with activeTab for the tab, see grant_active_tab().
    pub fn has_host_access(&self, url: &liburl_rust::Url, tab_id: Option<u64>) -> bool {
        self.host_permissions.grants_host_of(url)
            || tab_id.is_some_and(|tab_id| self.has_active_tab(tab_id, url.as_str()))
    }

    /// Whether the extension may see a page or document with the URL, in the tab with the ID if it is in one: a page of
    /// the extension itself, or one that it has host access to.
    pub fn sees_page(&self, url: &str, tab_id: Option<u64>) -> bool {
        self.is_own_url(url) || parse_url(url).is_some_and(|url| self.has_host_access(&url, tab_id))
    }

    /// Whether the extension sees the URL, the title and the favicon of a tab with the URL: with the tabs permission,
    /// or if it sees the page, see sees_page().
    fn sees_details_of(&self, url: &str, tab_id: u64) -> bool {
        self.has_tabs_permission || self.sees_page(url, Some(tab_id))
    }

    /// Whether the extension sees the URL of a closed tab, as of an open one, see sees_details_of(). A closed tab has no
    /// activeTab grant.
    pub fn sees_closed_tab_url(&self, url: &str) -> bool {
        self.has_tabs_permission || self.sees_page(url, None)
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/Tab
    pub fn tab_json(&self, tab: &Tab) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), json!(tab.id));
        if let Some(opener) = tab.opener_tab_id {
            object.insert("openerTabId".to_owned(), json!(opener));
        }
        object.insert("index".to_owned(), json!(tab.index));
        object.insert("windowId".to_owned(), json!(tab.window_id));
        object.insert("lastAccessed".to_owned(), json!(tab.last_accessed));
        object.insert("width".to_owned(), json!(tab.width));
        object.insert("height".to_owned(), json!(tab.height));
        object.insert("active".to_owned(), json!(tab.active));
        object.insert("highlighted".to_owned(), json!(tab.active));
        object.insert("pinned".to_owned(), json!(tab.pinned));
        object.insert("audible".to_owned(), json!(tab.audible));
        object.insert("mutedInfo".to_owned(), tab.muted_info());
        object.insert("discarded".to_owned(), json!(tab.discarded));
        object.insert("autoDiscardable".to_owned(), json!(tab.auto_discardable));
        object.insert("sharingState".to_owned(), tab.sharing_state());
        for (key, value) in SHARED_TAB_FLAGS {
            object.insert(key.to_owned(), json!(value));
        }
        for key in UNASSIGNED_TAB_IDS {
            object.insert(key.to_owned(), json!(-1));
        }
        // NB: The browser has no reader mode.
        object.insert("isArticle".to_owned(), json!(false));
        object.insert("isInReaderMode".to_owned(), json!(false));
        object.insert(
            "successorTabId".to_owned(),
            tab.successor_tab_id.map_or(json!(-1), Value::from),
        );
        object.insert("incognito".to_owned(), json!(tab.incognito));
        object.insert("cookieStoreId".to_owned(), json!(cookies::store_id(tab.incognito)));
        object.insert(
            "status".to_owned(),
            json!(if tab.loading { "loading" } else { "complete" }),
        );
        if self.sees_details_of(tab.url, tab.id) {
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
            change_info.insert("mutedInfo".to_owned(), tab.muted_info());
        }
        if changes.discarded {
            change_info.insert("discarded".to_owned(), json!(tab.discarded));
        }
        if changes.auto_discardable {
            change_info.insert("autoDiscardable".to_owned(), json!(tab.auto_discardable));
        }
        if changes.opener {
            // When the opener is cleared the field disappears from the tab, and the change gives TAB_ID_NONE.
            change_info.insert(
                "openerTabId".to_owned(),
                tab.opener_tab_id.map_or(json!(-1), |id| json!(id)),
            );
        }
        if changes.sharing_state {
            change_info.insert("sharingState".to_owned(), tab.sharing_state());
        }
        if self.sees_details_of(tab.url, tab.id) {
            if changes.url {
                change_info.insert("url".to_owned(), json!(tab.url));
            }
            if changes.title {
                change_info.insert("title".to_owned(), json!(tab.title));
            }
            if changes.fav_icon_url {
                // Firefox reports a removed icon as null in the change, and omits it from the tab.
                change_info.insert("favIconUrl".to_owned(), json!(tab.fav_icon_url));
            }
        }
        if change_info.is_empty() {
            return None;
        }
        Some(json!([tab.id, change_info, self.tab_json(tab)]).to_string())
    }

    /// The URL that an extension asked to open, relative to the extension's root: an http or https URL, about:blank,
    /// or a page of the extension itself.
    pub(super) fn resolve_url(&self, text: &str) -> Result<String, String> {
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

    /// Whether the extension may put scripts and style sheets into a document with the URL, in the tab with the ID if it
    /// is in one, which it may with host access to the URL, see has_host_access(). An about:blank or about:srcdoc
    /// document counts as the document that it inherits its origin from, whose URL is `principal_url`, if the injection
    /// asks for it with `match_about_blank`.
    pub fn may_inject_into(
        &self,
        url: &str,
        principal_url: Option<&str>,
        match_about_blank: bool,
        tab_id: Option<u64>,
    ) -> bool {
        let Some(url) = parse_url(url) else {
            return false;
        };
        if url.scheme() == "about" {
            return match_about_blank
                && principal_url
                    .and_then(parse_url)
                    .is_some_and(|url| self.has_host_access(&url, tab_id));
        }
        self.has_host_access(&url, tab_id)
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
            document_ids: Vec::new(),
            match_about_blank: optional_bool(details, "matchAboutBlank")?.unwrap_or(false),
            run_at,
            world: ContentScriptWorld::Isolated,
            is_user_style_sheet,
            is_of_scripting_api: false,
            clone_result: optional_bool(details, "cloneResult")?.unwrap_or(false),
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
        &mut self,
        function: &str,
        arguments_json: &str,
        tabs: &[Tab],
        windows: &[Window],
        caller: impl Into<Caller>,
    ) -> Result<Action, RequestError> {
        UNKNOWN_TAB_IDS.take();
        let error = |message: String| RequestError {
            message,
            unknown_tab_ids: UNKNOWN_TAB_IDS.take(),
        };
        if arguments_json.len() > MAX_ARGUMENTS_LENGTH {
            return Err(error("The arguments are too long".to_owned()));
        }
        let Ok(Value::Array(arguments)) = serde_json::from_str::<Value>(arguments_json) else {
            return Err(error("The arguments are not a list".to_owned()));
        };
        if let Some(function) = function.strip_prefix("sessions.") {
            let Some(values) = &mut self.session_values else {
                return Err(error("No sessions permission".to_owned()));
            };
            return values
                .handle(function, &arguments, tabs, windows, caller.into())
                .map(Action::Result)
                .map_err(error);
        }
        self.handle(function, &arguments, tabs, windows, caller).map_err(error)
    }

    /// Runs the function of the tabs API, or of the windows API under its qualified name, that a page of the extension
    /// called, with its arguments, given the tabs, the windows and the tab of the page, if it is in one.
    pub fn handle(
        &self,
        function: &str,
        arguments: &[Value],
        tabs: &[Tab],
        windows: &[Window],
        caller: impl Into<Caller>,
    ) -> Result<Action, String> {
        let caller = caller.into();
        if let Some(function) = function.strip_prefix("scripting.") {
            return self.handle_scripting(function, arguments, tabs);
        }
        if let Some(function) = function.strip_prefix("windows.") {
            return self.handle_windows(function, arguments, tabs, windows, caller);
        }
        let current_window = windows::current_window_id(tabs, windows, caller);
        let find = |id: u64| tabs.iter().find(|tab| tab.id == id).ok_or_else(|| invalid_tab_id(id));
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
        // A repeated ID in tabs.move() is another move, relative to the preceding
        // moves. Other operations such as tabs.remove() handle each tab once.
        let tab_ids_of = |ids: &Value| -> Result<Vec<u64>, String> {
            let ids = match ids {
                Value::Array(ids) if ids.len() <= MAX_TAB_IDS => {
                    ids.iter().map(tab_id_of).collect::<Result<Vec<_>, _>>()?
                }
                Value::Array(_) => return Err("There are too many tab IDs".to_owned()),
                id => vec![tab_id_of(id)?],
            };
            // NB: Every unknown ID is looked up, so that the error names all of them, and the Hub can tell at once
            //     whether each is a tab that is not placed yet.
            let mut tab_ids = Vec::with_capacity(ids.len());
            let mut first_error = None;
            for id in ids {
                if let Err(error) = find(id) {
                    first_error.get_or_insert(error);
                } else if function == "move" || !tab_ids.contains(&id) {
                    tab_ids.push(id);
                }
            }
            first_error.map_or(Ok(tab_ids), Err)
        };
        match (function, arguments) {
            ("query", [query_info]) => {
                let query_info = properties(query_info, "query properties")?;
                let empty = Map::new();
                let matching = self.query(query_info.unwrap_or(&empty), tabs, windows, current_window)?;
                Ok(Action::Result(Value::Array(matching).to_string()))
            }
            ("get", [id]) => Ok(Action::Result(self.tab_json(find(tab_id_of(id)?)?).to_string())),
            ("getCurrent", []) => {
                let tab = caller.tab.and_then(|id| tabs.iter().find(|tab| tab.id == id));
                Ok(Action::Result(
                    tab.map_or(Value::Null, |tab| self.tab_json(tab)).to_string(),
                ))
            }
            // NB: The tab opens from its opener, or from a tab of the window that it goes into, so that it is in that
            //     window. Where no UI reports windows, the pin and the index are left out, and the tab tells so.
            ("create", [create_properties]) => {
                let empty = Map::new();
                let object = properties(create_properties, "create properties")?.unwrap_or(&empty);
                let url = optional_string(object, "url")?
                    .map(|url| self.resolve_url(url))
                    .transpose()?;
                let active = optional_bool(object, "active")?;
                let pinned = optional_bool(object, "pinned")?.unwrap_or(false);
                let discarded = optional_bool(object, "discarded")?.unwrap_or(false);
                let title = optional_string(object, "title")?.filter(|title| !title.is_empty());
                let discarded_title = if discarded {
                    let Some(url) = url.as_deref().filter(|url| !url.starts_with("about:")) else {
                        return Err(r#"Cannot create a discarded new tab or "about" urls."#.to_owned());
                    };
                    if active == Some(true) {
                        return Err("Active tabs cannot be created and discarded.".to_owned());
                    }
                    if pinned {
                        return Err("Pinned tabs cannot be created and discarded.".to_owned());
                    }
                    Some(
                        title
                            .map(|title| sanitize_ui_text(title, MAX_TITLE_LENGTH))
                            .filter(|text| !text.is_empty())
                            .unwrap_or_else(|| bounded_title(url).to_owned()),
                    )
                } else {
                    if title.is_some() {
                        return Err("Title may only be set for discarded tabs.".to_owned());
                    }
                    None
                };
                let opener = match object.get("openerTabId") {
                    None | Some(Value::Null) => None,
                    Some(id) => Some(find(tab_id_of(id)?)?),
                };
                let window = match object.get("windowId") {
                    None | Some(Value::Null) => None,
                    Some(id) => Some(windows::find_window(id, tabs, windows, caller)?),
                };
                if let (Some(opener), Some(window)) = (opener, window)
                    && opener.window_id != window.id
                {
                    return Err(format!("Tab {} is not in window {}", opener.id, window.id));
                }
                let index = optional_index(object)?;
                let store = optional_string(object, "cookieStoreId")?.filter(|id| !id.is_empty());
                let needs_ui = pinned || index.is_some() || opener.is_some() || window.is_some();
                let window_id = match (opener, window) {
                    (Some(opener), _) => Some(opener.window_id),
                    (None, Some(window)) => Some(window.id),
                    (None, None) if needs_ui || store.is_some() => current_window,
                    (None, None) => None,
                };
                if let Some(store) = store {
                    let is_private = windows
                        .iter()
                        .any(|window| Some(window.id) == window_id && window.is_private);
                    self.check_cookie_store(store, is_private)?;
                }
                let source_tab = match (opener, window_id) {
                    (Some(opener), _) => Some(SourceTab::Opener(opener.id)),
                    (None, Some(window_id)) => Some(SourceTab::Related(
                        tabs.iter()
                            .filter(|tab| tab.window_id == window_id)
                            .max_by_key(|tab| tab.active)
                            .ok_or_else(|| format!("Window {window_id} has no tab to open a tab from"))?
                            .id,
                    )),
                    (None, None) => None,
                };
                let placement = window_id
                    .filter(|_| needs_ui)
                    .and_then(|window_id| created_tab_placement(window_id, pinned, index, tabs, windows));
                Ok(Action::Create {
                    url,
                    active: active.unwrap_or(!discarded),
                    muted: optional_bool(object, "muted")?.unwrap_or(false),
                    source_tab,
                    discarded_title,
                    opens_window: false,
                    allow_scripts_to_close: false,
                    placement,
                })
            }
            // NB: The browser highlights no tab but the active one of each window, so a tab that is highlighted is shown,
            //     unless the call asks for it not to be active, which as in other browsers is no error.
            ("update", [id, update_properties]) => {
                let update_properties = properties(update_properties, "update properties")?
                    .ok_or("The update properties are not an object")?;
                let url = optional_string(update_properties, "url")?
                    .map(|url| self.resolve_url(url))
                    .transpose()?;
                let related_tab = |key: &str| match update_properties.get(key) {
                    None | Some(Value::Null) => Ok(None),
                    Some(id) if id.as_i64() == Some(-1) => Ok(Some(RelatedTabChange::Clear)),
                    Some(id) => tab_id_of(id).map(|id| Some(RelatedTabChange::Set(id))),
                };
                let opener = related_tab("openerTabId")?;
                let successor = related_tab("successorTabId")?;

                // Look up all three tabs before propagating an error. The Hub waits for every
                // unknown tab to be placed or closed, then retries the request once.
                let find_related = |change: &Option<RelatedTabChange>| match change {
                    Some(RelatedTabChange::Set(id)) => find(*id).map(Some),
                    _ => Ok(None),
                };
                let tab = tab_or_current(id).and_then(find);
                let opener_tab = find_related(&opener);
                let successor_tab = find_related(&successor);
                let tab = tab?;
                if opener_tab?.is_some_and(|opener| opener.window_id != tab.window_id) {
                    return Err("Opener tab must be in the same window as the tab being updated".to_owned());
                }
                let successor_tab = successor_tab.map_err(|_| "Invalid successorTabId")?;
                if successor_tab.is_some_and(|successor| successor.window_id != tab.window_id) {
                    return Err("Successor tab must be in the same window as the tab being updated".to_owned());
                }
                // NB: Only the UI pins tabs, so a tab in a window that no UI reported cannot be pinned. The UI gets the
                //     request even for a tab that is pinned as asked already, as a pin that it did not report yet may
                //     change that, and it does its requests in order.
                let pinned = match optional_bool(update_properties, "pinned")? {
                    Some(pinned) => match windows::key_of(tab.window_id, windows) {
                        Some(key) => Some((pinned, key)),
                        None if pinned == tab.pinned => None,
                        None => return Err(format!("Tab {} cannot be pinned", tab.id)),
                    },
                    None => None,
                };
                Ok(Action::Update {
                    tab_id: tab.id,
                    url,
                    active: optional_bool(update_properties, "active")?.or(optional_bool(
                        update_properties,
                        "highlighted",
                    )?
                    .filter(|highlighted| *highlighted)),
                    load_replace: optional_bool(update_properties, "loadReplace")?.unwrap_or(false),
                    muted: optional_bool(update_properties, "muted")?,
                    auto_discardable: optional_bool(update_properties, "autoDiscardable")?,
                    opener,
                    successor,
                    pinned,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/moveInSuccession
            ("moveInSuccession", [ids, reference, options]) => {
                let ids = ids
                    .as_array()
                    .filter(|ids| !ids.is_empty())
                    .ok_or("Expected a non-empty list of tab IDs")?;
                if ids.len() > MAX_TAB_IDS {
                    return Err("There are too many tab IDs".to_owned());
                }
                let empty = Map::new();
                let options = properties(options, "options")?.unwrap_or(&empty);
                let append = optional_bool(options, "append")?.unwrap_or(false);
                let insert = optional_bool(options, "insert")?.unwrap_or(false);
                let reference = if reference.is_null() || reference.as_i64() == Some(-1) {
                    None
                } else {
                    Some(tab_id_of(reference)?)
                };

                // Ignore missing tabs and tabs outside the reference window. Without a reference,
                // the first existing tab chooses the window.
                let by_id: HashMap<_, _> = tabs.iter().map(|tab| (tab.id, tab.window_id)).collect();
                let mut window = reference.and_then(|id| by_id.get(&id));
                let mut seen = HashSet::new();
                let mut tab_ids = Vec::new();
                for id in ids {
                    let id = tab_id_of(id)?;
                    if !seen.insert(id) {
                        return Err("IDs must not occur more than once in tabIds".to_owned());
                    }
                    if let Some(tab_window) = by_id.get(&id)
                        && *window.get_or_insert(tab_window) == tab_window
                    {
                        tab_ids.push(id);
                    }
                }
                if (append || insert) && reference.is_some_and(|id| seen.contains(&id)) {
                    return Err("Value of tabId must not occur in tabIds if append or insert is true".to_owned());
                }
                Ok(Action::MoveInSuccession {
                    tab_ids,
                    reference: reference.filter(|id| by_id.contains_key(id)),
                    append,
                    insert,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/move
            ("move", [ids, move_properties]) => {
                let tab_ids = tab_ids_of(ids)?;
                let move_properties =
                    properties(move_properties, "move properties")?.ok_or("The move properties are not an object")?;
                let index = move_properties
                    .get("index")
                    .and_then(Value::as_i64)
                    .filter(|index| *index >= -1)
                    .ok_or("index is not a position in a window")?;
                let target = match move_properties.get("windowId") {
                    None | Some(Value::Null) => None,
                    Some(id) => Some(windows::find_window(id, tabs, windows, caller)?.id),
                };
                let moves = move_steps(&tab_ids, target, index, tabs, windows)?;
                if moves.is_empty() {
                    return Ok(Action::Result("[]".to_owned()));
                }
                Ok(Action::Ui(UiRequest::MoveTabs(moves)))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/highlight
            // NB: The browser highlights no tab but the active one of each window, so it can highlight one tab only.
            ("highlight", [highlight_info]) => {
                let highlight_info =
                    properties(highlight_info, "highlight info")?.ok_or("The highlight info is not an object")?;
                let window_id = highlight_info
                    .get("windowId")
                    .filter(|id| !id.is_null())
                    .cloned()
                    .unwrap_or(json!(WINDOW_ID_CURRENT));
                let window = windows::find_window(&window_id, tabs, windows, caller)?;
                let populate = optional_bool(highlight_info, "populate")?.unwrap_or(true);
                let indices = match highlight_info.get("tabs") {
                    Some(Value::Array(indices)) if indices.is_empty() => return Err("No highlighted tab.".to_owned()),
                    Some(Value::Array(indices)) if indices.len() <= MAX_TAB_IDS => indices.clone(),
                    Some(Value::Array(_)) => return Err("There are too many tabs".to_owned()),
                    Some(index) => vec![index.clone()],
                    None => return Err("tabs is not a tab index or a list of them".to_owned()),
                };
                let mut tab_ids = Vec::new();
                for index in &indices {
                    let tab = index
                        .as_u64()
                        .and_then(|index| {
                            tabs.iter()
                                .find(|tab| tab.window_id == window.id && u64::from(tab.index) == index)
                        })
                        .ok_or_else(|| format!("No tab at index: {index}"))?;
                    if !tab_ids.contains(&tab.id) {
                        tab_ids.push(tab.id);
                    }
                }
                let [tab_id] = tab_ids[..] else {
                    return Err("The browser highlights only one tab in a window".to_owned());
                };
                let active = find(tab_id)?.active;
                match window.key {
                    Some(window_key) if !active => Ok(Action::Ui(UiRequest::ActivateTab {
                        tab_id,
                        window_key,
                        window_id: window.id,
                        populate,
                    })),
                    _ => Ok(Action::Result(self.window_json(window, tabs, populate).to_string())),
                }
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search/query
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search/search
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search/get
            ("search.get", _) => {
                if !self.has_search_permission {
                    return Err("The extension does not have the search permission".to_owned());
                }
                Ok(Action::ListSearchEngines)
            }
            ("search.query" | "search.search", [search_properties]) => {
                if !self.has_search_permission {
                    return Err("The extension does not have the search permission".to_owned());
                }
                let is_query = function == "search.query";
                let object = properties(search_properties, "search properties")?
                    .ok_or("The search properties are not an object")?;
                let text_key = if is_query { "text" } else { "query" };
                let text = optional_string(object, text_key)?.ok_or_else(|| format!("{text_key} is not a string"))?;
                // NB: Each byte of the text may take three in the URL.
                if text.len() > MAX_URL_LENGTH / 3 {
                    return Err("The search text is too long".to_owned());
                }
                let engine = if is_query {
                    None
                } else {
                    optional_string(object, "engine")?.map(str::to_owned)
                };
                let disposition = optional_string(object, "disposition")?;
                let tab_id = match object.get("tabId") {
                    None | Some(Value::Null) => None,
                    Some(_) if disposition.is_some() => {
                        return Err("Cannot set both 'disposition' and 'tabId'".to_owned());
                    }
                    Some(id) => Some(find(tab_id_of(id)?)?.id),
                };
                // NB: As in other browsers, a query goes into the current tab and a search into a new one by default.
                let tab_id = match (tab_id, disposition) {
                    (Some(tab_id), _) => Some(tab_id),
                    (None, None) if is_query => Some(tab_or_current(&Value::Null)?),
                    (None, Some("CURRENT_TAB")) => Some(tab_or_current(&Value::Null)?),
                    (None, None | Some("NEW_TAB" | "NEW_WINDOW")) => None,
                    (None, Some(_)) => return Err("disposition is not CURRENT_TAB, NEW_TAB or NEW_WINDOW".to_owned()),
                };
                // NB: As windows.create() does, a new window opens from the window that the caller acts from. Where no UI
                //     places tabs in windows, a new tab is a window of its own.
                let opens_window = disposition == Some("NEW_WINDOW");
                let window_key = if opens_window {
                    current_window.and_then(|id| windows::key_of(id, windows))
                } else {
                    None
                };
                Ok(Action::Search {
                    text: text.to_owned(),
                    engine,
                    tab_id,
                    opens_window,
                    window_key,
                })
            }
            ("remove", [ids]) => Ok(Action::Remove(tab_ids_of(ids)?)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/hide
            // The browser keeps all tabs visible, so hide() returns an empty list of newly hidden tabs.
            ("hide" | "show", [ids]) => {
                if !self.has_tab_hide_permission {
                    return Err("The extension does not have the tabHide permission".to_owned());
                }
                tab_ids_of(ids)?;
                Ok(Action::Result(
                    if function == "hide" { "[]" } else { "null" }.to_owned(),
                ))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/ungroup
            // All tabs are already ungrouped. As in other browsers, that is a successful no-op for valid IDs.
            ("ungroup", [ids]) => {
                if tab_ids_of(ids)?.is_empty() {
                    return Err("At least one tab ID is required".to_owned());
                }
                Ok(Action::Result("null".to_owned()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/discard
            ("discard", [ids]) => {
                let mut ids = tab_ids_of(ids)?;
                ids.retain(|id| tabs.iter().any(|tab| tab.id == *id && !tab.active && !tab.discarded));
                Ok(Action::Discard(ids))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/duplicate
            // The new tab restores the session history of the original, falling back to loading its current URL.
            // Check that the extension could open that URL, without revealing it in the error.
            ("duplicate", [id, duplicate_properties]) => {
                let tab = find(tab_id_of(id)?)?;
                let (active, index) = match properties(duplicate_properties, "duplicate properties")? {
                    Some(object) => (optional_bool(object, "active")?, optional_index(object)?),
                    None => (None, None),
                };
                let placement =
                    index.and_then(|index| created_tab_placement(tab.window_id, false, Some(index), tabs, windows));
                let url = self
                    .resolve_url(tab.url)
                    .map_err(|_| format!("Tab {} cannot be duplicated", tab.id))?;
                Ok(Action::Create {
                    url: Some(url),
                    active: active.unwrap_or(true),
                    muted: tab.muted,
                    source_tab: Some(SourceTab::Related(tab.id)),
                    discarded_title: None,
                    opens_window: false,
                    allow_scripts_to_close: false,
                    placement,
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
            ("getZoomSettings", [id]) => Ok(Action::Result(zoom_settings(find(tab_or_current(id)?)?).to_string())),
            ("setZoomSettings", [id, settings]) => {
                let tab = find(tab_or_current(id)?)?;
                let options = properties(settings, "zoom settings")?.ok_or("The zoom settings are not an object")?;
                if !options.iter().all(|(key, value)| match key.as_str() {
                    "mode" => value == "automatic",
                    "scope" => value == "per-tab" || value == "per-origin",
                    "defaultZoomFactor" => value
                        .as_f64()
                        .is_some_and(|zoom| (tab.default_zoom - zoom).abs() < 1e-9),
                    _ => false,
                }) {
                    return Err(format!("Unsupported zoom settings: {settings}"));
                }
                // INTEROP: In Chromium an omitted scope restores automatic per-origin zoom.
                let per_tab = options.get("scope").is_some_and(|scope| scope == "per-tab");
                if tab.zoom_is_per_tab == per_tab {
                    return Ok(Action::Result("null".to_owned()));
                }
                Ok(Action::SetZoomScope {
                    tab_id: tab.id,
                    per_tab,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/warmup
            // NB: The browser prepares no tab before the user sees it, so there is nothing to do for a tab that exists.
            ("warmup", [id]) => {
                find(tab_id_of(id)?)?;
                Ok(Action::Result("null".to_owned()))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureVisibleTab
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureTab
            ("captureVisibleTab" | "captureTab", [id, quality, rect, scale]) => {
                let tab_id = if function == "captureTab" || id.is_null() {
                    tab_or_current(id)?
                } else {
                    let window = windows::find_window(id, tabs, windows, caller)?;
                    tabs.iter()
                        .find(|tab| tab.active && tab.window_id == window.id)
                        .ok_or("The window has no active tab")?
                        .id
                };
                let jpeg_quality = if quality.is_null() {
                    None
                } else {
                    Some(
                        quality
                            .as_u64()
                            .filter(|quality| *quality <= 100)
                            .ok_or("Invalid image quality")? as u8,
                    )
                };
                Ok(Action::Capture {
                    tab_id,
                    jpeg_quality,
                    rect: capture_rect(rect)?,
                    scale: scale.as_f64().ok_or("Invalid image scale")?,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/detectLanguage
            ("detectLanguage", [id]) => Ok(Action::DetectLanguage(tab_or_current(id)?)),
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
                let document_id = optional_document_id(options)?;
                let frame_id = optional_frame_id(options)?;
                Ok(Action::SendMessage {
                    tab_id,
                    frame_id,
                    document_id,
                    message_json: api::message_json(message)?,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
            ("connect", [id, connect_info]) => {
                let tab_id = find(tab_id_of(id)?)?.id;
                let connect_info_object = properties(connect_info, "connectInfo")?;
                let document_id = optional_document_id(connect_info_object)?;
                let frame_id = optional_frame_id(connect_info_object)?;
                Ok(Action::Connect {
                    tab_id,
                    frame_id,
                    document_id,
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
                | "getZoom" | "setZoom" | "getZoomSettings" | "setZoomSettings" | "warmup" | "detectLanguage"
                | "captureVisibleTab" | "captureTab" | "move" | "moveInSuccession" | "highlight" | "ungroup" | "hide"
                | "show",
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
        windows: &[Window],
        current_window_id: Option<u64>,
    ) -> Result<Vec<Value>, String> {
        for key in query_info.keys() {
            if !QUERY_KEYS.contains(&key.as_str()) {
                return Err(format!("Unknown tab query property: {key}"));
            }
        }
        let last_focused_window_id = windows::last_focused_window_id(windows);
        let active = optional_bool(query_info, "active")?;
        let highlighted = optional_bool(query_info, "highlighted")?;
        let current_window = optional_bool(query_info, "currentWindow")?;
        let last_focused_window = optional_bool(query_info, "lastFocusedWindow")?;
        let pinned = optional_bool(query_info, "pinned")?;
        let audible = optional_bool(query_info, "audible")?;
        let muted = optional_bool(query_info, "muted")?;
        let discarded = optional_bool(query_info, "discarded")?;
        let auto_discardable = optional_bool(query_info, "autoDiscardable")?;
        let opener_tab_id = query_id(query_info, "openerTabId")?;
        let stores = match query_info.get("cookieStoreId") {
            Some(Value::String(id)) => Some(vec![id.as_str()]),
            _ => optional_strings(query_info, "cookieStoreId")?,
        };
        let matches_store = |private| {
            stores
                .as_ref()
                .is_none_or(|ids| ids.contains(&cookies::store_id(private)))
        };
        let include_normal = matches_store(false);
        let include_private = matches_store(true);
        let camera = optional_bool(query_info, "camera")?;
        let microphone = optional_bool(query_info, "microphone")?;
        let screen = ScreenQuery::parse(query_info)?;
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
            .map(|urls| MatchPatternSet::parse_documents(urls, &self.uuid))
            .transpose()?;

        let window_type = optional_string(query_info, "windowType")?
            .map(windows::window_type)
            .transpose()?;
        if !matches_shared_tab_properties(query_info)? {
            return Ok(Vec::new());
        }
        let matching_windows = window_type.map(|kind| {
            windows
                .iter()
                .filter(|window| windows::type_name(window) == kind)
                .map(|window| window.id)
                .collect::<HashSet<_>>()
        });
        let is_in_current_window = |tab: &Tab| Some(tab.window_id) == current_window_id;
        let is_in_window = |tab: &Tab, id: i64| {
            if id == WINDOW_ID_CURRENT {
                return is_in_current_window(tab);
            }
            u64::try_from(id) == Ok(tab.window_id)
        };

        Ok(tabs
            .iter()
            .filter(|tab| if tab.incognito { include_private } else { include_normal })
            .filter(|tab| active.is_none_or(|active| tab.active == active))
            .filter(|tab| highlighted.is_none_or(|highlighted| tab.active == highlighted))
            .filter(|tab| current_window.is_none_or(|current| is_in_current_window(tab) == current))
            .filter(|tab| {
                last_focused_window.is_none_or(|focused| (Some(tab.window_id) == last_focused_window_id) == focused)
            })
            .filter(|tab| window_id.is_none_or(|id| is_in_window(tab, id)))
            .filter(|tab| matching_windows.as_ref().is_none_or(|ids| ids.contains(&tab.window_id)))
            .filter(|tab| pinned.is_none_or(|pinned| tab.pinned == pinned))
            .filter(|tab| audible.is_none_or(|audible| tab.audible == audible))
            .filter(|tab| muted.is_none_or(|muted| tab.muted == muted))
            .filter(|tab| discarded.is_none_or(|value| tab.discarded == value))
            .filter(|tab| auto_discardable.is_none_or(|value| tab.auto_discardable == value))
            // A tab without an opener has no openerTabId, so even TAB_ID_NONE does not match it.
            .filter(|tab| {
                opener_tab_id.is_none_or(|id| tab.opener_tab_id.is_some_and(|opener| u64::try_from(id) == Ok(opener)))
            })
            .filter(|tab| camera.is_none_or(|camera| tab.camera == camera))
            .filter(|tab| microphone.is_none_or(|microphone| tab.microphone == microphone))
            .filter(|tab| screen.is_none_or(|screen| screen.matches(tab.screen)))
            .filter(|tab| index.is_none_or(|index| u64::from(tab.index) == index))
            .filter(|tab| loading.is_none_or(|loading| tab.loading == loading))
            // NB: A tab whose URL and title the extension does not see matches no query for them.
            .filter(|tab| {
                (urls.is_none() && title.is_none())
                    || (self.sees_details_of(tab.url, tab.id)
                        && urls
                            .as_ref()
                            .is_none_or(|urls| parse_url(tab.url).is_some_and(|url| urls.matches(&url)))
                        && title.is_none_or(|title| title_matches(title, tab.title)))
            })
            .map(|tab| self.tab_json(tab))
            .collect())
    }
}

// These properties have the same value for every tab, both in Tab objects and in tabs.query().
const SHARED_TAB_FLAGS: [(&str, bool); 3] = [("attention", false), ("frozen", false), ("hidden", false)];
const UNASSIGNED_TAB_IDS: [&str; 2] = ["groupId", "splitViewId"];

fn query_id(query: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match query.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .filter(|id| *id >= -1)
            .map(Some)
            .ok_or_else(|| format!("{key} is not an integer of at least -1")),
    }
}

fn matches_shared_tab_properties(query: &Map<String, Value>) -> Result<bool, String> {
    let mut matches = true;
    for (key, value) in SHARED_TAB_FLAGS {
        matches &= optional_bool(query, key)?.is_none_or(|wanted| wanted == value);
    }
    for key in UNASSIGNED_TAB_IDS {
        matches &= query_id(query, key)?.is_none_or(|id| id == -1);
    }
    Ok(matches)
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
                default_zoom: 1.0,
                auto_discardable: true,
                ..Tab::default()
            },
            Tab {
                id: 2,
                index: 1,
                window_id: 1,
                loading: true,
                zoom: 1.5,
                default_zoom: 1.25,
                url: "https://b.example/",
                title: "Page B",
                auto_discardable: true,
                ..Tab::default()
            },
            Tab {
                id: 3,
                index: 0,
                window_id: 2,
                active: true,
                url: "https://a.example/other",
                title: "Other window",
                auto_discardable: true,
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
    fn an_error_names_the_unknown_tab_of_the_request() {
        let mut access = access(&["tabs"]);
        let mut request = |function: &str, arguments: &str| {
            access
                .handle_request(function, arguments, &tabs(), &windows(), None)
                .unwrap_err()
        };
        let unknown = request("get", "[7]");
        assert_eq!(unknown.message, "Invalid tab ID: 7");
        assert_eq!(unknown.unknown_tab_ids, [7]);
        assert_eq!(request("move", "[[1, 9], {\"index\": 0}]").unknown_tab_ids, [9]);
        // NB: A list names each of its unknown tabs, once, though the message names the first.
        let unknown = request("remove", "[[8, 1, 9, 8]]");
        assert_eq!(unknown.message, "Invalid tab ID: 8");
        assert_eq!(unknown.unknown_tab_ids, [8, 9]);
        assert_eq!(request("move", "[[9, 1, 8], {\"index\": 0}]").unknown_tab_ids, [9, 8]);
        // NB: An error of a later request names no tab that an earlier one named.
        assert!(request("get", "[\"one\"]").unknown_tab_ids.is_empty());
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
        assert!(access.may_inject_into("https://a.example/page", None, false, None));
        assert!(access.may_inject_into("about:blank", Some("https://a.example/page"), true, None));
        assert!(!access.may_inject_into("http://a.example/page", None, false, None));
        assert!(!access.may_inject_into("https://b.example/other/", None, false, None));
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
    fn every_query_key_given_to_the_binding_is_checked() {
        let access = access(&[]);
        for &key in QUERY_KEYS {
            assert_eq!(ids(&query(&access, json!({(key): null})).unwrap()), [1, 2, 3], "{key}");
            assert!(query(&access, json!({(key): {}})).is_err(), "{key}");
        }
        assert!(query(&access, json!({"openerId": 5})).is_err());
    }

    #[test]
    fn queries_match_tab_and_window_state() {
        let mut tabs = tabs();
        tabs[0].pinned = true;
        tabs[1].audible = true;
        tabs[2].muted = true;
        tabs[0].camera = true;
        tabs[1].microphone = true;
        tabs[2].camera = true;
        tabs[2].microphone = true;
        tabs[0].screen = Some(SharedScreen::Window);
        tabs[2].screen = Some(SharedScreen::Screen);
        let mut windows = windows();
        windows[1].is_popup = true;
        let access = access(&["tabs"]);
        for (filter, expected) in [
            (json!({"highlighted": false}), vec![2]),
            (json!({"pinned": true}), vec![1]),
            (json!({"audible": true}), vec![2]),
            (json!({"muted": true}), vec![3]),
            (json!({"camera": true}), vec![1, 3]),
            (json!({"microphone": true}), vec![2, 3]),
            (json!({"camera": false, "microphone": true}), vec![2]),
            (json!({"camera": true, "microphone": false}), vec![1]),
            (json!({"camera": true, "microphone": true}), vec![3]),
            (json!({"screen": true}), vec![1, 3]),
            (json!({"screen": false}), vec![2]),
            (json!({"screen": "Screen"}), vec![3]),
            (json!({"screen": "Window"}), vec![1]),
            (json!({"screen": "Application"}), vec![]),
            (json!({"lastFocusedWindow": false}), vec![3]),
            (json!({"windowType": "normal"}), vec![1, 2]),
            (json!({"windowType": "popup"}), vec![3]),
            (json!({"windowType": "popup", "windowId": 1}), vec![]),
            (json!({"windowType": "panel"}), vec![]),
        ] {
            let result = access
                .query(filter.as_object().unwrap(), &tabs, &windows, Some(1))
                .unwrap();
            assert_eq!(ids(&result), expected, "{filter}");
        }
    }

    #[test]
    fn queries_match_properties_shared_by_all_tabs() {
        let access = access(&[]);
        for key in ["attention", "discarded", "frozen", "hidden", "autoDiscardable"] {
            let value = key == "autoDiscardable";
            assert_eq!(ids(&query(&access, json!({(key): value})).unwrap()), [1, 2, 3], "{key}");
            assert!(query(&access, json!({(key): !value})).unwrap().is_empty(), "{key}");
        }
        for key in ["groupId", "splitViewId"] {
            assert_eq!(ids(&query(&access, json!({(key): -1})).unwrap()), [1, 2, 3]);
            assert!(query(&access, json!({(key): 0})).unwrap().is_empty());
            assert!(query(&access, json!({(key): -2})).is_err());
            assert!(query(&access, json!({(key): 1.5})).is_err());
        }
        for stores in [json!("firefox-default"), json!(["other", "firefox-default"])] {
            assert_eq!(
                ids(&query(&access, json!({"cookieStoreId": stores})).unwrap()),
                [1, 2, 3]
            );
        }
        for stores in [json!("other"), json!(["other"]), json!([])] {
            assert!(query(&access, json!({"cookieStoreId": stores})).unwrap().is_empty());
        }
        for invalid in [
            json!({"cookieStoreId": ["firefox-default", 1]}),
            json!({"windowType": "unknown"}),
            json!({"screen": "screen"}),
            json!({"hidden": true, "microphone": 1}),
            json!({"hidden": true, "status": "unknown"}),
            json!({"hidden": true, "windowId": "x"}),
            json!({"hidden": true, "index": "x"}),
            json!({"hidden": true, "url": 1}),
        ] {
            assert!(query(&access, invalid.clone()).is_err(), "{invalid}");
        }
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
                load_replace: false,
                auto_discardable: None,
                opener: None,
                successor: None,
                pinned: None,
            })
        );
        assert_eq!(
            handle("update", json!([2, {"muted": true}])),
            Ok(Action::Update {
                tab_id: 2,
                url: None,
                active: None,
                muted: Some(true),
                load_replace: false,
                auto_discardable: None,
                opener: None,
                successor: None,
                pinned: None,
            })
        );
        assert_eq!(handle("discard", json!([[2, 3, 2]])), Ok(Action::Discard(vec![2])));
        assert!(handle("discard", json!([9])).is_err());
        assert_eq!(
            handle("duplicate", json!([2, {"active": false}])),
            Ok(Action::Create {
                url: Some("https://b.example/".to_owned()),
                active: false,
                muted: false,
                source_tab: Some(SourceTab::Related(2)),
                discarded_title: None,
                opens_window: false,
                allow_scripts_to_close: false,
                placement: None,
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
            handle("getZoomSettings", json!([2])),
            Ok(Action::Result(
                r#"{"mode":"automatic","scope":"per-origin","defaultZoomFactor":1.25}"#.to_owned()
            ))
        );
        assert_eq!(
            handle("setZoomSettings", json!([null, {"defaultZoomFactor": 1}])),
            Ok(Action::Result("null".to_owned()))
        );
        let Ok(Action::Result(settings)) = handle("getZoomSettings", json!([2])) else {
            panic!("getZoomSettings() failed");
        };
        let settings: Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(
            handle("setZoomSettings", json!([2, settings])),
            Ok(Action::Result("null".to_owned()))
        );
        assert!(handle("setZoomSettings", json!([2, {"defaultZoomFactor": 1}])).is_err());
        assert_eq!(
            handle("setZoomSettings", json!([null, {"mode": "manual"}])),
            Err(r#"Unsupported zoom settings: {"mode":"manual"}"#.to_owned())
        );
        assert_eq!(handle("warmup", json!([2])), Ok(Action::Result("null".to_owned())));
        assert!(handle("warmup", json!([9])).is_err());
        assert_eq!(handle("detectLanguage", json!([null])), Ok(Action::DetectLanguage(1)));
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
                muted: false,
                source_tab: None,
                discarded_title: None,
                opens_window: false,
                allow_scripts_to_close: false,
                placement: None,
            })
        );
        assert_eq!(
            create("page.html"),
            Ok(Action::Create {
                url: Some(format!("{SCHEME}://{UUID}/page.html")),
                active: true,
                muted: false,
                source_tab: None,
                discarded_title: None,
                opens_window: false,
                allow_scripts_to_close: false,
                placement: None,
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
                muted: false,
                source_tab: None,
                discarded_title: None,
                opens_window: false,
                allow_scripts_to_close: false,
                placement: None,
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
                document_id: None,
                name_json: r#""port""#.to_owned()
            })
        );
        assert_eq!(
            connect(json!([2, null])),
            Ok(Action::Connect {
                tab_id: 2,
                frame_id: None,
                document_id: None,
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
            send(json!([2, "YWJj", null])),
            Ok(Action::SendMessage {
                tab_id: 2,
                frame_id: None,
                document_id: None,
                message_json: r#""YWJj""#.to_owned()
            })
        );
        assert_eq!(
            send(json!([2, "hi", {"frameId": 0}])),
            Ok(Action::SendMessage {
                tab_id: 2,
                frame_id: Some(0),
                document_id: None,
                message_json: r#""hi""#.to_owned()
            })
        );
        assert!(send(json!([2, {}, null])).is_err());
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
        assert!(access.may_inject_into("https://a.example/page", None, false, None));
        assert!(!access.may_inject_into("https://b.example/page", None, false, None));
        assert!(!access.may_inject_into("about:blank", Some("https://a.example/page"), false, None));
        assert!(access.may_inject_into("about:blank", Some("https://a.example/page"), true, None));
        assert!(access.may_inject_into("about:srcdoc", Some("https://a.example/page"), true, None));
        assert!(!access.may_inject_into("about:blank", Some("https://b.example/page"), true, None));
        assert!(!access.may_inject_into("about:blank", None, true, None));
        assert!(!access.may_inject_into(&format!("{SCHEME}://{UUID}/page.html"), None, true, None));
        assert!(!access.may_inject_into("data:text/html,hi", None, true, None));
        assert!(!access.may_inject_into("not a URL", None, true, None));
        // NB: The tabs permission shows tabs, but lets nothing in.
        assert!(!self::access(&["tabs"]).may_inject_into("https://a.example/page", None, false, None));
    }

    #[test]
    fn active_tab_grants_the_origin_of_the_tab_until_it_changes() {
        let mut access = access(&["activeTab"]);
        let page = "https://a.example/page";
        let tab = |id: u64, url: &'static str| Tab {
            id,
            url,
            ..Tab::default()
        };
        assert!(!access.may_inject_into(page, None, false, Some(1)));
        assert_eq!(access.tab_json(&tab(1, page)).get("url"), None);
        assert!(!access.grant_active_tab(1, "about:settings"));
        assert!(access.grant_active_tab(1, page));
        assert!(access.has_active_tab(1, "https://a.example/other"));
        assert!(!access.has_active_tab(1, "https://b.example/"));
        assert!(!access.has_active_tab(2, page));
        assert!(access.may_inject_into("https://a.example/other", None, false, Some(1)));
        assert!(access.may_inject_into("about:blank", Some(page), true, Some(1)));
        assert_eq!(access.tab_json(&tab(1, page))["url"], page);
        // NB: Only that tab, and only the origin that it showed.
        assert!(!access.may_inject_into(page, None, false, Some(2)));
        assert!(!access.may_inject_into(page, None, false, None));
        assert!(!access.may_inject_into("https://b.example/", None, false, Some(1)));
        access.tab_did_change(1, Some("https://a.example/next"));
        assert!(access.may_inject_into(page, None, false, Some(1)));
        access.tab_did_change(1, Some("https://b.example/"));
        assert!(!access.may_inject_into(page, None, false, Some(1)));
        assert!(access.grant_active_tab(1, page));
        access.tab_did_change(1, None);
        assert!(!access.may_inject_into(page, None, false, Some(1)));
        // NB: Without the permission, a user action grants nothing.
        let mut without = self::access(&[]);
        assert!(!without.grant_active_tab(1, page));
        assert!(!without.may_inject_into(page, None, false, Some(1)));
    }

    #[test]
    fn closing_a_duplicate_before_its_first_window_report_releases_its_session_quota() {
        use super::super::{storage::SESSION_QUOTA_BYTES, window_model::WindowModel};

        let mut access = access(&["sessions"]);
        let reported = &tabs()[..1];
        let values = access.session_values.as_mut().unwrap();
        // Including the key and both JSON quotes, the duplicate fills the remaining half of the quota.
        let value = Value::String("x".repeat(SESSION_QUOTA_BYTES / 2 - 3));
        values
            .handle(
                "setTabValue",
                &[json!(1), json!("k"), value],
                reported,
                &[],
                Caller::default(),
            )
            .unwrap();
        let mut model = WindowModel::default();
        assert!(model.tab_opened(2, false, true, 0).is_empty());
        values.duplicate_tab(1, 2);
        let write = |access: &mut TabAccess| {
            access.handle_request("sessions.setTabValue", r#"[1,"other",1]"#, reported, &windows(), None)
        };
        access.tab_did_change(2, Some("https://a.example/"));
        assert!(write(&mut access).is_err());
        access.tab_did_change(2, None);
        assert!(model.tab_closed(2, true, 1).is_empty());
        write(&mut access).unwrap();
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
                    document_ids: Vec::new(),
                    match_about_blank: false,
                    run_at: RunAt::DocumentIdle,
                    world: ContentScriptWorld::Isolated,
                    is_user_style_sheet: false,
                    is_of_scripting_api: false,
                    clone_result: false,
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
                    document_ids: Vec::new(),
                    match_about_blank: true,
                    run_at: RunAt::DocumentStart,
                    world: ContentScriptWorld::Isolated,
                    is_user_style_sheet: true,
                    is_of_scripting_api: false,
                    clone_result: false,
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

    /// Window 1 (key 10) with tabs 1 (pinned, active), 2 and 3, window 2 (key 20) with tab 4, and window 3, which no UI
    /// reported, with tab 5.
    fn reported_tabs() -> (Vec<Tab<'static>>, Vec<Window>) {
        let tab = |id, window_id, index, pinned| Tab {
            id,
            window_id,
            index,
            pinned,
            active: index == 0,
            ..Tab::default()
        };
        let tabs = vec![
            tab(1, 1, 0, true),
            tab(2, 1, 1, false),
            tab(3, 1, 2, false),
            tab(4, 2, 0, false),
            tab(5, 3, 0, false),
        ];
        let window = |id, key| Window {
            id,
            key,
            is_last_focused: id == 1,
            ..Window::default()
        };
        (tabs, vec![window(1, Some(10)), window(2, Some(20)), window(3, None)])
    }

    #[test]
    fn created_tabs_go_where_the_properties_ask() {
        let access = access(&[]);
        let (tabs, windows) = reported_tabs();
        let create = |properties: Value| access.handle("create", &[properties], &tabs, &windows, Some(2));
        let created = |source_tab, placement| {
            Ok(Action::Create {
                url: None,
                active: true,
                muted: false,
                source_tab: Some(source_tab),
                discarded_title: None,
                opens_window: false,
                allow_scripts_to_close: false,
                placement,
            })
        };
        let in_window_2 = Some(CreatedTabPlacement {
            window_key: 20,
            pinned: false,
            index: None,
        });
        assert_eq!(
            create(json!({ "openerTabId": 4 })),
            created(SourceTab::Opener(4), in_window_2)
        );
        assert_eq!(
            create(json!({ "windowId": 2 })),
            created(SourceTab::Related(4), in_window_2)
        );
        // A window that no UI reported gets the tab, without the pin and the index.
        assert_eq!(
            create(json!({ "windowId": 3, "pinned": true, "index": 0 })),
            created(SourceTab::Related(5), None)
        );
        assert_eq!(
            create(json!({ "windowId": 2, "pinned": true, "index": 0 })),
            created(
                SourceTab::Related(4),
                Some(CreatedTabPlacement {
                    window_key: 20,
                    pinned: true,
                    index: Some(0)
                })
            )
        );
        // An index past the last tab is the end of the window, and the current window is that of the caller.
        assert_eq!(
            create(json!({ "index": 99 })),
            created(
                SourceTab::Related(1),
                Some(CreatedTabPlacement {
                    window_key: 10,
                    pinned: false,
                    index: Some(3)
                })
            )
        );
        assert_eq!(
            create(json!({ "openerTabId": 5, "index": 0 })),
            created(SourceTab::Opener(5), None)
        );
        assert!(create(json!({ "openerTabId": 4, "windowId": 1 })).is_err());
        assert!(create(json!({ "openerTabId": 9 })).is_err());
        assert!(create(json!({ "windowId": 9 })).is_err());
        assert!(create(json!({ "index": -1 })).is_err());

        let duplicate =
            |id: u64, properties: Value| access.handle("duplicate", &[json!(id), properties], &tabs, &windows, Some(2));
        let Ok(Action::Create { placement, .. }) = duplicate(4, json!({ "index": 0 })) else {
            panic!("duplicate() fails");
        };
        assert_eq!(
            placement,
            Some(CreatedTabPlacement {
                window_key: 20,
                pinned: false,
                index: Some(0)
            })
        );
        let Ok(Action::Create { placement, .. }) = duplicate(5, json!({ "index": 0 })) else {
            panic!("duplicate() fails");
        };
        assert_eq!(placement, None);

        let update = |properties: Value| access.handle("update", &[json!(3), properties], &tabs, &windows, Some(2));
        let Ok(Action::Update { active, .. }) = update(json!({ "highlighted": true })) else {
            panic!("update() fails");
        };
        assert_eq!(active, Some(true));
        let Ok(Action::Update { active, .. }) = update(json!({ "highlighted": true, "active": false })) else {
            panic!("update() fails");
        };
        assert_eq!(active, Some(false));
    }

    #[test]
    fn moves_are_asked_of_the_ui_as_other_browsers_make_them() {
        let (tabs, windows) = reported_tabs();
        let access = access(&[]);
        let moves =
            |ids: Value, properties: Value| match access.handle("move", &[ids, properties], &tabs, &windows, None) {
                Ok(Action::Ui(UiRequest::MoveTabs(moves))) => Ok(moves
                    .iter()
                    .map(|step| (step.tab_id, step.to_key, step.index))
                    .collect::<Vec<_>>()),
                Ok(Action::Result(json)) => Err(json),
                Ok(action) => panic!("move() asks for {action:?}"),
                Err(error) => Err(error),
            };
        assert_eq!(moves(json!(3), json!({ "index": 0 })), Err("[]".to_owned()));
        assert_eq!(moves(json!(1), json!({ "index": 1 })), Ok(vec![(1, 10, 0)]));
        assert_eq!(
            moves(json!([3, 2]), json!({ "index": -1 })),
            Ok(vec![(3, 10, 2), (2, 10, 2)])
        );
        assert_eq!(moves(json!([2]), json!({ "index": 1 })), Ok(vec![(2, 10, 1)]));
        assert_eq!(
            moves(json!([2, 3]), json!({ "index": 0, "windowId": 2 })),
            Ok(vec![(2, 20, 0), (3, 20, 1)])
        );
        assert_eq!(
            moves(json!([1]), json!({ "index": 5, "windowId": 2 })),
            Err("[]".to_owned())
        );
        assert_eq!(moves(json!([4]), json!({ "index": 0 })), Err("[]".to_owned()));
        assert_eq!(moves(json!([5]), json!({ "index": 0 })), Err("[]".to_owned()));
        assert_eq!(
            moves(json!([5]), json!({ "index": 0, "windowId": 1 })),
            Err("Tab 5 cannot move to window 1".to_owned())
        );
        assert!(moves(json!([2]), json!({ "index": -2 })).is_err());
        assert!(moves(json!([2]), json!({ "index": 0, "windowId": 9 })).is_err());

        let (mut tabs, mut windows) = reported_tabs();
        tabs.push(Tab {
            id: 6,
            window_id: 4,
            incognito: true,
            ..Tab::default()
        });
        windows.push(Window {
            id: 4,
            key: Some(40),
            is_private: true,
            ..Window::default()
        });
        let moves = |ids: Value, properties: Value| access.handle("move", &[ids, properties], &tabs, &windows, None);
        // NB: A tab never moves between a private and a non-private window.
        assert_eq!(
            moves(json!([2, 6]), json!({ "index": 0, "windowId": 4 })),
            Ok(Action::Result("[]".to_owned()))
        );
        assert_eq!(
            moves(json!([6]), json!({ "index": 0, "windowId": 1 })),
            Ok(Action::Result("[]".to_owned()))
        );
    }

    #[test]
    fn a_tab_is_highlighted_and_pinned_by_the_ui() {
        let (tabs, windows) = reported_tabs();
        let access = access(&[]);
        let handle = |function: &str, arguments: Value| {
            access.handle(function, arguments.as_array().unwrap(), &tabs, &windows, None)
        };
        assert_eq!(
            handle("highlight", json!([{ "tabs": [2, 2], "populate": true }])),
            Ok(Action::Ui(UiRequest::ActivateTab {
                tab_id: 3,
                window_key: 10,
                window_id: 1,
                populate: true
            }))
        );
        assert!(matches!(
            handle("highlight", json!([{ "tabs": 0 }])),
            Ok(Action::Result(_))
        ));
        assert!(matches!(
            handle("highlight", json!([{ "tabs": 0, "windowId": 3 }])),
            Ok(Action::Result(_))
        ));
        assert_eq!(
            handle("highlight", json!([{ "tabs": [] }])),
            Err("No highlighted tab.".to_owned())
        );
        assert_eq!(
            handle("highlight", json!([{ "tabs": [7] }])),
            Err("No tab at index: 7".to_owned())
        );
        assert!(handle("highlight", json!([{ "tabs": [0, 1] }])).is_err());
        let pinned = |id: u64, pinned: bool| match handle("update", json!([id, { "pinned": pinned }])) {
            Ok(Action::Update { pinned, .. }) => Ok(pinned),
            Ok(action) => panic!("update() asks for {action:?}"),
            Err(error) => Err(error),
        };
        assert_eq!(pinned(2, true), Ok(Some((true, 10))));
        assert_eq!(pinned(1, true), Ok(Some((true, 10))));
        assert_eq!(pinned(5, false), Ok(None));
        assert_eq!(pinned(5, true), Err("Tab 5 cannot be pinned".to_owned()));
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

    #[test]
    fn the_sharing_state_names_the_shared_screen_while_there_is_one() {
        let sharing_state = |screen| {
            let tab = Tab {
                screen,
                ..tabs()[0].clone()
            };
            let changes = Changes {
                sharing_state: true,
                ..Changes::default()
            };
            let arguments = access(&[]).updated_event_arguments(&tab, changes).unwrap();
            let arguments: Value = serde_json::from_str(&arguments).unwrap();
            assert_eq!(arguments[1]["sharingState"], arguments[2]["sharingState"]);
            arguments[1]["sharingState"].clone()
        };
        assert_eq!(sharing_state(None), json!({"camera": false, "microphone": false}));
        assert_eq!(
            sharing_state(Some(SharedScreen::Screen)),
            json!({"camera": false, "microphone": false, "screen": "Screen"})
        );
        assert_eq!(
            sharing_state(Some(SharedScreen::Window)),
            json!({"camera": false, "microphone": false, "screen": "Window"})
        );
    }
}
