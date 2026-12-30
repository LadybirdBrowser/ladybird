/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The sessions API. The Hub keeps each extension's values for tabs and windows.
//! The UI keeps the tabs that were closed outside private windows, so the Hub checks
//! a call here, asks the UI, and builds the answer here from what the UI gave.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::storage::SESSION_QUOTA_BYTES;
use super::tabs::{self, Caller, Tab};
use super::window_model::{Window, WindowModel};
use super::windows;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Target {
    Tab(u64),
    // A closed tab has no API ID. The UI holds its previous view ID until the entry is reopened or discarded.
    ClosedTab(u64),
    Window(u64),
    ClosedWindow(u64),
}

impl Target {
    fn is_saved(self) -> bool {
        matches!(self, Self::ClosedTab(_) | Self::ClosedWindow(_))
    }
}

/// Charge both open and recently closed tabs and windows to the same quota, independent of storage.session.
/// FIXME: Persist values across restarts.
#[derive(Debug, Default)]
pub(super) struct Values {
    items: HashMap<Target, HashMap<String, String>>,
    bytes: usize,
}

impl Values {
    // The UI can keep the values before the Hub stops reporting the tab or window.
    // Use the saved entry for all accesses until it is restored or forgotten.
    fn tab_target(&self, id: u64) -> Target {
        if self.items.contains_key(&Target::ClosedTab(id)) {
            Target::ClosedTab(id)
        } else {
            Target::Tab(id)
        }
    }

    pub(super) fn duplicate_tab(&mut self, source: u64, destination: u64) {
        let Some(items) = self.items.get(&self.tab_target(source)) else {
            return;
        };
        // Do not partially copy an extension's values if the copy would put it over quota.
        let bytes = items.iter().map(|(key, value)| key.len() + value.len()).sum::<usize>();
        if !items.is_empty() && self.bytes + bytes <= SESSION_QUOTA_BYTES {
            self.items.insert(Target::Tab(destination), items.clone());
            self.bytes += bytes;
        }
    }

    pub(super) fn transfer(&mut self, from: Target, to: Target) {
        if let Some(items) = self.items.remove(&from).filter(|items| !items.is_empty()) {
            self.forget(to);
            self.items.insert(to, items);
        } else if to.is_saved() {
            // Even the first key may be set between saving the values and closing the view.
            self.items.entry(to).or_default();
        }
    }

    pub(super) fn forget(&mut self, target: Target) {
        if let Some(items) = self.items.remove(&target) {
            for (key, value) in items {
                self.bytes -= key.len() + value.len();
            }
        }
    }

    pub(super) fn handle(
        &mut self,
        function: &str,
        arguments: &[Value],
        tabs: &[Tab],
        windows: &[Window],
        caller: Caller,
    ) -> Result<String, String> {
        let invalid = || format!("Incorrect argument types for sessions.{function}.");
        let [id, Value::String(key), rest @ ..] = arguments else {
            return Err(invalid());
        };
        let target = match function {
            "getTabValue" | "setTabValue" | "removeTabValue" => {
                let id = tabs::tab_id_of(id)?;
                if !tabs.iter().any(|tab| tab.id == id) {
                    return Err(tabs::invalid_tab_id(id));
                }
                self.tab_target(id)
            }
            "getWindowValue" | "setWindowValue" | "removeWindowValue" => {
                let window = windows::find_window(id, tabs, windows, caller)?;
                window
                    .key
                    .map(Target::ClosedWindow)
                    .filter(|target| self.items.contains_key(target))
                    .unwrap_or(Target::Window(window.id))
            }
            _ => return Err(invalid()),
        };
        let previous = self.items.get(&target).and_then(|items| items.get(key));
        match (function, rest) {
            ("getTabValue" | "getWindowValue", []) => {
                // NB: An empty list means undefined, as the extension may have stored null.
                Ok(previous.map_or_else(|| "[]".to_owned(), |value| format!("[{value}]")))
            }
            ("setTabValue" | "setWindowValue", [value]) => {
                let value = value.to_string();
                let bytes = self.bytes - previous.map_or(0, |old| key.len() + old.len()) + key.len() + value.len();
                if bytes > SESSION_QUOTA_BYTES {
                    return Err("The session values are too large".to_owned());
                }
                self.items.entry(target).or_default().insert(key.clone(), value);
                self.bytes = bytes;
                Ok("null".to_owned())
            }
            ("removeTabValue" | "removeWindowValue", []) => {
                if let Some(items) = self.items.get_mut(&target) {
                    if let Some(value) = items.remove(key) {
                        self.bytes -= key.len() + value.len();
                    }
                    if items.is_empty() && !target.is_saved() {
                        self.items.remove(&target);
                    }
                }
                Ok("null".to_owned())
            }
            _ => Err(invalid()),
        }
    }
}

/// The most sessions that sessions.getRecentlyClosed() answers with, and its default, as in the other browser.
pub const MAX_SESSION_RESULTS: u64 = 25;

/// The longest JSON of closed sessions that the Hub reads from the UI.
pub const MAX_CLOSED_SESSIONS_JSON_LENGTH: usize = 4 * 1024 * 1024;

/// The most session IDs that an extension holds at once. Past it, the IDs that it was given before stop working.
const MAX_SESSION_IDS: usize = 1024;

/// The longest session ID that a call may name. The IDs that the Hub gives out are shorter.
const MAX_SESSION_ID_LENGTH: usize = 64;

/// A call of the sessions API, which the UI answers.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// sessions.getRecentlyClosed(): lists the closed sessions, at most this many.
    GetRecentlyClosed { max_results: u64 },
    /// sessions.restore(): reopens a tab or window by its UI ID, or the most recently closed session.
    Restore { closed_session_id: Option<u64> },
    /// sessions.forgetClosedWindow(): remove the closed window with its tabs.
    ForgetClosedWindow { closed_session_id: u64 },
    /// sessions.forgetClosedTab(): the source window, WINDOW_ID_CURRENT, or WINDOW_ID_NONE if the window closed.
    ForgetClosedTab { window_id: i64, closed_session_id: u64 },
}

/// The session IDs that an extension was given, which stand for the IDs of the UI's closed sessions. They are random, so
/// that they say nothing of the UI's IDs, which outlive the run, and other extensions are given other IDs.
#[derive(Default)]
pub struct SessionIds {
    closed_session_ids: HashMap<String, u64>,
    session_ids: HashMap<u64, String>,
}

impl SessionIds {
    /// Makes room for the IDs of an answer with the closed sessions with these IDs before it is built, so that no ID of the
    /// answer stops working while it is built. Past the cap, only the IDs of the closed sessions in the answer are kept.
    fn make_room_for(&mut self, closed_session_ids: &[u64]) {
        if self.session_ids.len() + closed_session_ids.len() <= MAX_SESSION_IDS {
            return;
        }
        self.session_ids
            .retain(|closed_session_id, _| closed_session_ids.contains(closed_session_id));
        let session_ids = &self.session_ids;
        self.closed_session_ids
            .retain(|_, closed_session_id| session_ids.contains_key(closed_session_id));
    }

    fn session_id_of(&mut self, closed_session_id: u64) -> String {
        if let Some(session_id) = self.session_ids.get(&closed_session_id) {
            return session_id.clone();
        }
        let mut random = [0u8; 16];
        ak::fill_with_random(&mut random);
        let session_id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        self.session_ids.insert(closed_session_id, session_id.clone());
        self.closed_session_ids.insert(session_id.clone(), closed_session_id);
        session_id
    }
}

/// Checks a call of the function with the arguments, and gives what the UI is asked for.
pub fn request(function: &str, arguments: &[Value], ids: &SessionIds) -> Result<Request, String> {
    match function {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions/getRecentlyClosed
        "getRecentlyClosed" => {
            let max_results = match arguments {
                [] | [Value::Null] => None,
                [Value::Object(filter)] => filter.get("maxResults").filter(|value| !value.is_null()),
                _ => return Err("The filter is not an object".to_owned()),
            };
            let max_results = match max_results {
                None => MAX_SESSION_RESULTS,
                Some(value) => match value.as_u64() {
                    Some(count) if count <= MAX_SESSION_RESULTS => count,
                    _ => {
                        return Err(format!("maxResults must be an integer from 0 to {MAX_SESSION_RESULTS}"));
                    }
                },
            };
            Ok(Request::GetRecentlyClosed { max_results })
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions/restore
        "restore" => match arguments {
            [] | [Value::Null] => Ok(Request::Restore {
                closed_session_id: None,
            }),
            // NB: No ID that the Hub gives out is empty, so an empty ID names no closed tab.
            [Value::String(session_id)] if !session_id.is_empty() && session_id.len() <= MAX_SESSION_ID_LENGTH => {
                match ids.closed_session_ids.get(session_id) {
                    Some(&closed_session_id) => Ok(Request::Restore {
                        closed_session_id: Some(closed_session_id),
                    }),
                    None => Err(format!("Could not restore object using sessionId {session_id}.")),
                }
            }
            [Value::String(_)] => Err("Invalid sessionId.".to_owned()),
            _ => Err("The sessionId is not a string".to_owned()),
        },
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions/forgetClosedWindow
        "forgetClosedWindow" => {
            let [Value::String(session_id)] = arguments else {
                return Err("Incorrect argument types for sessions.forgetClosedWindow.".to_owned());
            };
            if session_id.is_empty() || session_id.len() > MAX_SESSION_ID_LENGTH {
                return Err("Invalid sessionId.".to_owned());
            }
            let closed_session_id = *ids
                .closed_session_ids
                .get(session_id)
                .ok_or_else(|| format!("Invalid sessionId: {session_id}."))?;
            Ok(Request::ForgetClosedWindow { closed_session_id })
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions/forgetClosedTab
        "forgetClosedTab" => {
            let invalid = "Incorrect argument types for sessions.forgetClosedTab.";
            let [window, Value::String(session_id)] = arguments else {
                return Err(invalid.to_owned());
            };
            let window_id = window.as_i64().ok_or(invalid)?;
            if window_id <= 0 && !matches!(window_id, windows::WINDOW_ID_CURRENT | windows::WINDOW_ID_NONE) {
                return Err(format!("Invalid window ID: {window_id}"));
            }
            if session_id.is_empty() || session_id.len() > MAX_SESSION_ID_LENGTH {
                return Err("Invalid sessionId.".to_owned());
            }
            let closed_session_id = *ids
                .closed_session_ids
                .get(session_id)
                .ok_or_else(|| format!("Could not find closed tab using sessionId {session_id}."))?;
            Ok(Request::ForgetClosedTab {
                window_id,
                closed_session_id,
            })
        }
        _ => Err(format!("sessions.{function}() is not supported")),
    }
}

// A closed tab has no activeTab grant. Apply the same visibility check to every tab in a closed window.
fn closed_tab(tab: &Value, active: bool, model: &WindowModel, sees_url: &impl Fn(&str) -> bool) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("active".to_owned(), json!(active));
    result.insert("highlighted".to_owned(), json!(false));
    result.insert("hidden".to_owned(), json!(false));
    result.insert(
        "pinned".to_owned(),
        json!(tab.get("pinned").and_then(Value::as_bool).unwrap_or(false)),
    );
    result.insert("incognito".to_owned(), json!(false));
    let source = tab.get("sourceView").and_then(Value::as_u64);
    if let Some(time) = source.and_then(|view| model.closed_last_accessed(view)) {
        result.insert("lastAccessed".to_owned(), json!(time.milliseconds_since_epoch()));
    }
    if let Some(url) = tab.get("url").and_then(Value::as_str)
        && sees_url(url)
    {
        result.insert("url".to_owned(), json!(url));
        let page = source.and_then(|view| model.closed_page(view, url));
        let title = page
            .map(|page| page.title.as_str())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| tabs::bounded_title(url));
        result.insert("title".to_owned(), json!(title));
        if let Some(page) = page
            && !page.icon.is_empty()
        {
            result.insert("favIconUrl".to_owned(), json!(page.icon));
        }
    }
    result
}

/// The UI lists tabs closed individually and whole windows, most recently closed first.
/// A window has one restorable session ID, and counts as one result regardless of its tab count.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions/Session
pub fn recently_closed_result(
    closed_sessions_json: &str,
    max_results: u64,
    ids: &mut SessionIds,
    model: &WindowModel,
    sees_url: impl Fn(&str) -> bool,
) -> Result<Value, String> {
    if closed_sessions_json.len() > MAX_CLOSED_SESSIONS_JSON_LENGTH {
        return Err("The closed sessions are not available".to_owned());
    }
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(closed_sessions_json) else {
        return Err("The closed sessions are not available".to_owned());
    };
    let entries: Vec<(u64, &Value)> = entries
        .iter()
        .filter_map(|entry| Some((entry.get("id")?.as_u64()?, entry)))
        .take(usize::try_from(max_results).unwrap_or(usize::MAX))
        .collect();
    ids.make_room_for(&entries.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    let mut sessions = Vec::new();
    for (id, entry) in entries {
        let session_id = ids.session_id_of(id);
        let last_modified = entry.get("closedAt").and_then(Value::as_i64).unwrap_or(0);
        if let Some(tabs) = entry.get("tabs") {
            let maximized = entry.get("maximized").and_then(Value::as_bool).unwrap_or(false);
            let mut window = json!({
                "sessionId": session_id,
                "focused": false,
                "incognito": false,
                "type": "normal",
                "state": if maximized { "maximized" } else { "normal" },
                "alwaysOnTop": false,
            });
            // The UI sends null for a window whose tabs didn't fit. It still has
            // a session ID and can be restored or forgotten as a whole.
            if let Some(tabs) = tabs.as_array() {
                let tabs = tabs
                    .iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        let active = tab.get("active").and_then(Value::as_bool).unwrap_or(false);
                        let mut tab = closed_tab(tab, active, model, &sees_url);
                        tab.insert("index".to_owned(), json!(index));
                        Value::Object(tab)
                    })
                    .collect();
                window["tabs"] = Value::Array(tabs);
            }
            sessions.push(json!({ "lastModified": last_modified, "window": window }));
        } else {
            let mut tab = closed_tab(entry, false, model, &sees_url);
            tab.insert("sessionId".to_owned(), json!(session_id));
            if let Some(key) = entry.get("window").and_then(Value::as_u64)
                && let Some(window) = model
                    .windows()
                    .iter()
                    .find(|window| window.key == Some(key) && !window.is_private)
            {
                tab.insert("windowId".to_owned(), json!(window.id));
            } else {
                // A tab can outlive its source window in Ladybird's list of recently closed sessions.
                tab.insert("windowId".to_owned(), json!(windows::WINDOW_ID_NONE));
            }
            if let Some(index) = entry.get("index").and_then(Value::as_u64) {
                tab.insert("index".to_owned(), json!(index));
            }
            sessions.push(json!({ "lastModified": last_modified, "tab": tab }));
        }
    }
    Ok(Value::Array(sessions))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOSED_TABS: &str = r#"[
        { "id": 7, "url": "https://a.example/", "closedAt": 20, "index": 2, "pinned": true },
        { "id": 3, "url": "https://b.example/", "closedAt": 10, "index": 0, "pinned": false }
    ]"#;

    #[test]
    fn saved_values_count_towards_the_quota_until_forgotten() {
        let mut values = Values::default();
        let tabs = [1, 2, 3].map(|id| Tab { id, ..Tab::default() });
        let set = |values: &mut Values, id: u64, key: &str, value: Value| {
            values.handle(
                "setTabValue",
                &[json!(id), json!(key), value],
                &tabs,
                &[],
                Caller::default(),
            )
        };
        // Together the two entries take exactly half the quota, including both keys and the JSON quotes.
        let large_value = "x".repeat(SESSION_QUOTA_BYTES / 2 - 5);
        set(&mut values, 1, "k", Value::String(large_value)).unwrap();
        set(&mut values, 1, "z", json!(0)).unwrap();
        values.transfer(Target::Tab(1), Target::ClosedTab(1));
        set(&mut values, 2, "k", json!(0)).unwrap();
        values.duplicate_tab(1, 3);
        // The small value alone would fit. Copy neither and leave the source intact.
        assert!(!values.items.contains_key(&Target::Tab(3)));
        assert_eq!(values.items[&Target::ClosedTab(1)].len(), 2);

        values.forget(Target::Tab(2));
        values.duplicate_tab(1, 3);
        assert_eq!(values.items[&Target::Tab(3)], values.items[&Target::ClosedTab(1)]);
        assert!(set(&mut values, 2, "k", json!(0)).is_err());
        values.transfer(Target::ClosedTab(1), Target::Tab(1));
        assert!(set(&mut values, 2, "k", json!(0)).is_err());
        values.forget(Target::Tab(1));
        set(&mut values, 2, "k", json!(0)).unwrap();
    }

    #[test]
    fn calls_are_checked_and_bounded() {
        let ids = SessionIds::default();
        assert_eq!(
            request("getRecentlyClosed", &[], &ids),
            Ok(Request::GetRecentlyClosed { max_results: 25 })
        );
        assert_eq!(
            request("getRecentlyClosed", &[json!({ "maxResults": 0 })], &ids),
            Ok(Request::GetRecentlyClosed { max_results: 0 })
        );
        assert!(request("getRecentlyClosed", &[json!({ "maxResults": 26 })], &ids).is_err());
        assert!(request("getRecentlyClosed", &[json!({ "maxResults": -1 })], &ids).is_err());
        assert!(request("getRecentlyClosed", &[json!(5)], &ids).is_err());
        assert_eq!(
            request("restore", &[], &ids),
            Ok(Request::Restore {
                closed_session_id: None
            })
        );
        assert!(request("restore", &[json!("7")], &ids).is_err());
        assert!(request("restore", &[json!("")], &ids).is_err());
        assert!(request("restore", &[json!("x".repeat(65))], &ids).is_err());
        assert!(request("restore", &[json!(7)], &ids).is_err());
        assert!(request("forgetClosedTab", &[], &ids).is_err());
    }

    #[test]
    fn session_ids_are_random_and_per_holder() {
        let mut ids = SessionIds::default();
        let mut other_ids = SessionIds::default();
        let sessions = recently_closed_result(CLOSED_TABS, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        let other_sessions =
            recently_closed_result(CLOSED_TABS, 25, &mut other_ids, &WindowModel::default(), |_| true).unwrap();
        let session_id = sessions[0]["tab"]["sessionId"].as_str().unwrap();
        assert_eq!(session_id.len(), 32);
        assert_ne!(session_id, other_sessions[0]["tab"]["sessionId"].as_str().unwrap());
        assert_eq!(
            request("restore", &[json!(session_id)], &ids),
            Ok(Request::Restore {
                closed_session_id: Some(7)
            })
        );
        assert!(request("restore", &[json!(session_id)], &other_ids).is_err());
        // The same closed tab keeps its ID.
        let again = recently_closed_result(CLOSED_TABS, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        assert_eq!(again[0]["tab"]["sessionId"], sessions[0]["tab"]["sessionId"]);
    }

    #[test]
    fn closed_page_details_follow_the_view_and_visible_url() {
        let mut ids = SessionIds::default();
        let mut model = WindowModel::default();
        let url = "https://a.example/";
        let list = json!([
            { "id": 1, "sourceView": 5, "url": url },
            { "id": 2, "sourceView": 6, "url": url },
            { "id": 3, "sourceView": 5, "url": "https://b.example/" }
        ])
        .to_string();
        model.keep_closed_tab(5, url.as_bytes(), b"First", b"icon");
        model.keep_closed_tab(6, url.as_bytes(), b"Second", b"");
        let visible = recently_closed_result(&list, 25, &mut ids, &model, |_| true).unwrap();
        assert_eq!(visible[0]["tab"]["title"], "First");
        assert_eq!(visible[0]["tab"]["favIconUrl"], "icon");
        assert_eq!(visible[1]["tab"]["title"], "Second");
        assert!(visible[1]["tab"].get("favIconUrl").is_none());
        assert_eq!(visible[2]["tab"]["title"], "https://b.example/");
        assert!(visible[2]["tab"].get("favIconUrl").is_none());
        let hidden = recently_closed_result(&list, 25, &mut ids, &model, |_| false).unwrap();
        assert!(hidden[0]["tab"].get("title").is_none());
        assert!(hidden[0]["tab"].get("favIconUrl").is_none());
        // An oversized data URL should not cost the tab its title. The last UTF-16 code
        // unit of a truncated title may also be an unpaired surrogate.
        let long = "x".repeat(tabs::MAX_TITLE_LENGTH + 1);
        let mut title = long.as_bytes().to_vec();
        title.extend_from_slice(&[0xed, 0xa0, 0x80]);
        model.keep_closed_tab(5, url.as_bytes(), &title, &vec![b'a'; 4 * 1024 * 1024]);
        let bounded = recently_closed_result(&list, 1, &mut ids, &model, |_| true).unwrap();
        assert_eq!(bounded[0]["tab"]["title"], tabs::bounded_title(&long));
        assert!(bounded[0]["tab"].get("favIconUrl").is_none());
        model.release_closed_tab(5);
        let released = recently_closed_result(&list, 25, &mut ids, &model, |_| true).unwrap();
        assert_eq!(released[0]["tab"]["title"], url);
        assert!(released[0]["tab"].get("favIconUrl").is_none());
    }

    #[test]
    fn one_id_for_a_window_with_different_host_permissions() {
        let mut ids = SessionIds::default();
        let mut model = WindowModel::default();
        let a = "https://a.example/";
        let b = "https://b.example/";
        model.keep_closed_tab(8, a.as_bytes(), b"Allowed", b"icon");
        model.keep_closed_tab(9, b.as_bytes(), b"Other", b"other-icon");
        let list = json!([
            { "id": 5, "tabs": [{ "sourceView": 8, "url": a }, { "sourceView": 9, "url": b, "active": true }] },
            { "id": 4, "url": b }
        ])
        .to_string();
        let result = recently_closed_result(&list, 1, &mut ids, &model, |url| url == a).unwrap();
        let window = &result[0]["window"];
        assert_eq!(ids.session_ids.len(), 1);
        assert!(window["sessionId"].is_string());
        let tabs = window["tabs"].as_array().unwrap();
        assert_eq!(tabs.len(), 2);
        assert!(tabs.iter().all(|tab| tab.get("sessionId").is_none()));
        assert_eq!(tabs[0]["title"], "Allowed");
        assert_eq!(tabs[0]["favIconUrl"], "icon");
        assert_eq!(tabs[1]["active"], true);
        for key in ["url", "title", "favIconUrl"] {
            assert!(tabs[1].get(key).is_none());
        }
    }

    #[test]
    fn answers_show_only_the_urls_that_the_extension_sees() {
        let mut ids = SessionIds::default();
        let sessions = recently_closed_result(CLOSED_TABS, 25, &mut ids, &WindowModel::default(), |url| {
            url.starts_with("https://a.")
        })
        .unwrap();
        assert_eq!(sessions.as_array().unwrap().len(), 2);
        assert_eq!(sessions[0]["lastModified"], 20);
        assert_eq!(sessions[0]["tab"]["url"], "https://a.example/");
        assert_eq!(sessions[0]["tab"]["pinned"], true);
        assert_eq!(sessions[0]["tab"]["index"], 2);
        assert!(sessions[1]["tab"].get("url").is_none());
        let first = recently_closed_result(CLOSED_TABS, 1, &mut ids, &WindowModel::default(), |_| true).unwrap();
        assert_eq!(first.as_array().unwrap().len(), 1);
        assert!(recently_closed_result("{}", 25, &mut ids, &WindowModel::default(), |_| true).is_err());
        let too_long = format!("[{}]", " ".repeat(MAX_CLOSED_SESSIONS_JSON_LENGTH));
        assert!(recently_closed_result(&too_long, 25, &mut ids, &WindowModel::default(), |_| true).is_err());
    }

    #[test]
    fn ids_of_listed_tabs_stay_when_the_cap_is_reached() {
        let mut ids = SessionIds::default();
        let sessions = recently_closed_result(CLOSED_TABS, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        let listed: Vec<String> = (0..MAX_SESSION_IDS as u64)
            .map(|id| format!(r#"{{ "id": {}, "closedAt": 0 }}"#, id + 100))
            .collect();
        // NB: The tabs of CLOSED_TABS stay in the list, as they are still closed.
        for chunk in listed.chunks(23) {
            let list = format!(r#"[{{ "id": 7 }}, {{ "id": 3 }}, {}]"#, chunk.join(","));
            recently_closed_result(&list, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        }
        assert!(ids.session_ids.len() <= MAX_SESSION_IDS);
        // The listed tabs keep their IDs, and each ID of one answer works.
        let again = recently_closed_result(CLOSED_TABS, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        assert_eq!(again, sessions);
        for session in again.as_array().unwrap() {
            let session_id = session["tab"]["sessionId"].as_str().unwrap();
            assert!(request("restore", &[json!(session_id)], &ids).is_ok());
        }
        assert!(sessions[1]["tab"].get("index").is_some());
        let without_index =
            recently_closed_result(r#"[{ "id": 3 }]"#, 25, &mut ids, &WindowModel::default(), |_| true).unwrap();
        assert!(without_index[0]["tab"].get("index").is_none());
    }
}
