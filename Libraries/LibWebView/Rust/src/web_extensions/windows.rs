/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the windows API, and the arguments of the events of tabs and windows that the window model
//! derives, as each extension sees them.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows

use serde_json::{Map, Value, json};

use super::tabs::{
    Action, Caller, PartialBounds, Tab, TabAccess, UiRequest, invalid_tab_id, optional_bool, optional_string,
    properties, tab_id_of,
};
use super::ui_text::{MAX_TITLE_LENGTH, sanitize_ui_text};
use super::window_model::{Event, Window, WindowState};

/// windows.WINDOW_ID_NONE, which onFocusChanged tells as the focus leaves every window that extensions see.
const WINDOW_ID_NONE: i64 = -1;
/// windows.WINDOW_ID_CURRENT, which names the window of the caller.
pub const WINDOW_ID_CURRENT: i64 = -2;

/// The most window types that getInfo may name.
const MAX_WINDOW_TYPES: usize = 8;

/// The most URLs that windows.create() opens.
const MAX_NEW_WINDOW_URLS: usize = 64;

/// How far from the origin of the screens a window may be, and how large it may be, in pixels.
const MAX_WINDOW_COORDINATE: i32 = 1 << 20;

/// The smallest width and height of a window, as other browsers keep it.
const MIN_WINDOW_SIZE: i32 = 100;

fn title_preface(object: &Map<String, Value>) -> Result<Option<String>, String> {
    Ok(optional_string(object, "titlePreface")?.map(|text| {
        // Keep a trailing space that separates the prefix from the active tab's title.
        let mut prefix = sanitize_ui_text(text, MAX_TITLE_LENGTH);
        if !prefix.is_empty() && text.ends_with(char::is_whitespace) {
            prefix.push(' ');
        }
        prefix
    }))
}

fn state_name(state: WindowState) -> &'static str {
    match state {
        WindowState::Normal => "normal",
        WindowState::Minimized => "minimized",
        WindowState::Maximized => "maximized",
        WindowState::Fullscreen => "fullscreen",
    }
}

fn state_named(name: &str) -> Result<WindowState, String> {
    [
        WindowState::Normal,
        WindowState::Minimized,
        WindowState::Maximized,
        WindowState::Fullscreen,
    ]
    .into_iter()
    .find(|state| state_name(*state) == name)
    .ok_or_else(|| format!("Invalid window state: {name}"))
}

/// The UI's name for the window with the ID, if the UI reported it.
pub(super) fn key_of(window_id: u64, windows: &[Window]) -> Option<u64> {
    windows.iter().find(|window| window.id == window_id)?.key
}

/// The state and the bounds of a window that the object gives, which only the normal state takes bounds with, and
/// whose bounds are within the screens, at least as large as other browsers keep a window.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/create
fn state_and_bounds(object: &Map<String, Value>) -> Result<(Option<WindowState>, PartialBounds), String> {
    let state = optional_string(object, "state")?.map(state_named).transpose()?;
    let mut bounds = PartialBounds::default();
    for (bound, key) in bounds.iter_mut().zip(["left", "top", "width", "height"]) {
        *bound = match object.get(key) {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_i64()
                    .filter(|value| value.unsigned_abs() <= u64::from(MAX_WINDOW_COORDINATE.unsigned_abs()))
                    .and_then(|value| i32::try_from(value).ok())
                    .ok_or_else(|| format!("{key} is not a coordinate on the screens"))?,
            ),
        };
    }
    for size in &mut bounds[2..] {
        if size.is_some_and(|size| size < 0) {
            return Err("Window dimensions must not be negative".to_owned());
        }
        *size = size.map(|size| size.max(MIN_WINDOW_SIZE));
    }
    if let Some(state) = state
        && state != WindowState::Normal
        && bounds.iter().any(Option::is_some)
    {
        return Err(format!(
            "\"state\": \"{}\" may not be combined with \"left\", \"top\", \"width\", or \"height\"",
            state_name(state)
        ));
    }
    Ok((state, bounds))
}

pub(super) fn type_name(window: &Window) -> &'static str {
    if window.is_popup { "popup" } else { "normal" }
}

/// The window that the caller acts from: the window of its tab, or for a page in no tab, the window that it names, or
/// else the window that had the focus last.
pub(super) fn current_window_id(tabs: &[Tab], windows: &[Window], caller: Caller) -> Option<u64> {
    caller
        .tab
        .and_then(|id| tabs.iter().find(|tab| tab.id == id))
        .map(|tab| tab.window_id)
        .or(caller.window)
        .or_else(|| last_focused_window_id(windows))
}

pub(super) fn last_focused_window_id(windows: &[Window]) -> Option<u64> {
    windows
        .iter()
        .find(|window| window.is_last_focused)
        .map(|window| window.id)
}

/// The window that a window ID names, where WINDOW_ID_CURRENT names the window that the caller acts from.
pub(super) fn find_window<'a>(
    id: &Value,
    tabs: &[Tab],
    windows: &'a [Window],
    caller: Caller,
) -> Result<&'a Window, String> {
    let invalid = || format!("Invalid window ID: {id}");
    let id = match id.as_i64() {
        Some(WINDOW_ID_CURRENT) => current_window_id(tabs, windows, caller).ok_or_else(invalid)?,
        Some(id) => u64::try_from(id).map_err(|_| invalid())?,
        None => return Err(invalid()),
    };
    windows.iter().find(|window| window.id == id).ok_or_else(invalid)
}

pub(super) fn window_type(name: &str) -> Result<&str, String> {
    match name {
        "normal" | "popup" | "panel" | "app" | "devtools" | "custom-tab" => Ok(name),
        _ => Err(format!("{name} is not a window type")),
    }
}

/// Whether getInfo asks for the tabs of each window, and which types of windows it asks for, if it names any.
fn get_info(value: &Value) -> Result<(bool, Option<Vec<&str>>), String> {
    let Some(object) = properties(value, "getInfo")? else {
        return Ok((false, None));
    };
    let populate = optional_bool(object, "populate")?.unwrap_or(false);
    let window_types = match object.get("windowTypes") {
        None | Some(Value::Null) => None,
        Some(Value::Array(types)) if types.len() <= MAX_WINDOW_TYPES => Some(
            types
                .iter()
                .map(|value| window_type(value.as_str().ok_or("windowTypes is not a list of strings")?))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Some(_) => return Err("windowTypes is not a list of strings".to_owned()),
    };
    Ok((populate, window_types))
}

impl TabAccess {
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/Window
    pub fn window_json(&self, window: &Window, tabs: &[Tab], populate: bool) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), json!(window.id));
        object.insert("focused".to_owned(), json!(window.focused));
        object.insert("top".to_owned(), json!(window.bounds.top));
        object.insert("left".to_owned(), json!(window.bounds.left));
        object.insert("width".to_owned(), json!(window.bounds.width));
        object.insert("height".to_owned(), json!(window.bounds.height));
        object.insert("incognito".to_owned(), json!(window.is_private));
        object.insert("type".to_owned(), json!(type_name(window)));
        object.insert("state".to_owned(), json!(state_name(window.state)));
        object.insert("alwaysOnTop".to_owned(), json!(false));
        let tabs: Vec<&Tab> = tabs.iter().filter(|tab| tab.window_id == window.id).collect();
        // NB: The title of a window is that of its active tab, which the extension may not see.
        if let Some(active) = tabs.iter().find(|tab| tab.active)
            && let Some(Value::String(title)) = self.tab_json(active).get("title")
        {
            object.insert(
                "title".to_owned(),
                Value::String(format!("{}{title}", window.title_preface)),
            );
        }
        if populate {
            object.insert(
                "tabs".to_owned(),
                Value::Array(tabs.iter().map(|tab| self.tab_json(tab)).collect()),
            );
        }
        Value::Object(object)
    }

    /// Runs the function of the windows API that a page of the extension called, with its arguments, given the tabs in
    /// the order of their windows and places, the windows, and the tab of the page, if it is in one.
    pub(super) fn handle_windows(
        &self,
        function: &str,
        arguments: &[Value],
        tabs: &[Tab],
        windows: &[Window],
        caller: impl Into<Caller>,
    ) -> Result<Action, String> {
        let caller = caller.into();
        let result = |value: Value| Ok(Action::Result(value.to_string()));
        match (function, arguments) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/get
            ("get", [id, info]) => {
                let window = find_window(id, tabs, windows, caller)?;
                let (populate, _) = get_info(info)?;
                result(self.window_json(window, tabs, populate))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/getCurrent
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/getLastFocused
            ("getCurrent" | "getLastFocused", [info]) => {
                let (populate, _) = get_info(info)?;
                let id = if function == "getCurrent" {
                    current_window_id(tabs, windows, caller)
                } else {
                    last_focused_window_id(windows)
                };
                let window = id
                    .and_then(|id| windows.iter().find(|window| window.id == id))
                    .ok_or("There is no window")?;
                result(self.window_json(window, tabs, populate))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/getAll
            ("getAll", [info]) => {
                let (populate, window_types) = get_info(info)?;
                result(Value::Array(
                    windows
                        .iter()
                        .filter(|window| {
                            window_types
                                .as_ref()
                                .is_none_or(|types| types.contains(&type_name(window)))
                        })
                        .map(|window| self.window_json(window, tabs, populate))
                        .collect(),
                ))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/create
            // NB: A window that no UI reported is that of a tab without a UI, so from such a window, a new window is a
            //     new tab.
            ("create", [create_data]) => {
                let empty = Map::new();
                let object = properties(create_data, "create data")?.unwrap_or(&empty);
                let incognito = optional_bool(object, "incognito")?;
                if incognito == Some(true) && !self.private_browsing_allowed {
                    return Err("Extension does not have permission for incognito mode".to_owned());
                }
                let title_preface = title_preface(object)?;
                let requested_url = object.get("url").filter(|url| !url.is_null());
                let urls = match requested_url {
                    None => Vec::new(),
                    Some(Value::String(url)) => vec![self.resolve_url(url)?],
                    Some(Value::Array(urls)) if urls.len() <= MAX_NEW_WINDOW_URLS => urls
                        .iter()
                        .map(|url| self.resolve_url(url.as_str().ok_or("url is not a list of strings")?))
                        .collect::<Result<_, _>>()?,
                    Some(_) => return Err("url is not a URL or a short list of URLs".to_owned()),
                };
                // Firefox defaults this to true for a single extension page given as a string.
                // A list of URLs, even one containing a single page, gets the ordinary default.
                let allow_scripts_to_close = optional_bool(object, "allowScriptsToClose")?.unwrap_or_else(|| {
                    matches!(requested_url, Some(Value::String(_)))
                        && urls.first().is_some_and(|url| self.is_own_url(url))
                });
                let mut is_private = incognito == Some(true);
                let tab_id = match object.get("tabId") {
                    None | Some(Value::Null) => None,
                    Some(id) => {
                        let id = tab_id_of(id)?;
                        let tab = tabs.iter().find(|tab| tab.id == id).ok_or_else(|| invalid_tab_id(id))?;
                        // NB: A tab stays as private as it is, so the window that it moves to is too.
                        if incognito.is_some_and(|incognito| incognito != tab.incognito) {
                            return Err("`incognito` property must match the incognito state of tab".to_owned());
                        }
                        is_private = tab.incognito;
                        Some(id)
                    }
                };
                if let Some(store) = optional_string(object, "cookieStoreId")?.filter(|id| !id.is_empty()) {
                    if tab_id.is_none() {
                        self.check_cookie_store(store, is_private)?;
                    } else if store != super::cookies::store_id(is_private) {
                        return Err("`cookieStoreId` must match the tab's cookieStoreId".to_owned());
                    }
                }
                if tab_id.is_some() && requested_url.is_some() {
                    return Err("`tabId` may not be used in conjunction with `url`".to_owned());
                }
                // Only apply the option to new tabs, never one moved out of another window.
                if tab_id.is_some() && allow_scripts_to_close {
                    return Err("`tabId` may not be used in conjunction with `allowScriptsToClose`".to_owned());
                }
                // NB: As in other browsers, every type but normal makes a popup window.
                let is_popup = match optional_string(object, "type")? {
                    None | Some("normal") => false,
                    Some("popup" | "panel" | "detached_panel") => true,
                    Some(other) => return Err(format!("Invalid window type: {other}")),
                };
                // NB: As in other browsers, focused: false still opens an active window.
                optional_bool(object, "focused")?;
                let (state, bounds) = state_and_bounds(object)?;
                let from_key = current_window_id(tabs, windows, caller).and_then(|id| key_of(id, windows));
                if let Some(from_key) = from_key {
                    return Ok(Action::Ui(UiRequest::OpenWindow {
                        from_key,
                        title_preface,
                        urls,
                        allow_scripts_to_close,
                        tab_id,
                        state,
                        is_popup,
                        bounds,
                        is_private,
                    }));
                }
                if urls.len() > 1
                    || title_preface.is_some()
                    || is_private
                    || tab_id.is_some()
                    || is_popup
                    || state.is_some_and(|state| state != WindowState::Normal)
                    || bounds.iter().any(Option::is_some)
                {
                    return Err("The browser cannot open such a window".to_owned());
                }
                Ok(Action::Create {
                    url: urls.into_iter().next(),
                    active: true,
                    muted: false,
                    discarded_title: None,
                    source_tab: None,
                    allow_scripts_to_close,
                    opens_window: true,
                    placement: None,
                })
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/update
            // NB: As in other browsers, focused: false changes nothing.
            ("update", [id, update_info]) => {
                let window = find_window(id, tabs, windows, caller)?;
                let object = properties(update_info, "update info")?.ok_or("The update info is not an object")?;
                let title_preface = title_preface(object)?;
                let focused = optional_bool(object, "focused")? == Some(true);
                let draw_attention = optional_bool(object, "drawAttention")? == Some(true);
                let (state, bounds) = state_and_bounds(object)?;
                if !focused
                    && !draw_attention
                    && title_preface.is_none()
                    && state.is_none()
                    && bounds.iter().all(Option::is_none)
                {
                    return result(self.window_json(window, tabs, false));
                }
                let window_key = window
                    .key
                    .ok_or_else(|| format!("Window {} cannot be changed", window.id))?;
                Ok(Action::Ui(UiRequest::ChangeWindow {
                    window_key,
                    window_id: window.id,
                    focused,
                    title_preface,
                    state,
                    bounds,
                    draw_attention,
                }))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/remove
            // NB: A window that no UI reported closes with its tab, which the page in it may keep open.
            ("remove", [id]) => {
                let window = find_window(id, tabs, windows, caller)?;
                match window.key {
                    Some(window_key) => Ok(Action::Ui(UiRequest::RemoveWindow { window_key })),
                    None => Ok(Action::Remove(
                        tabs.iter()
                            .filter(|tab| tab.window_id == window.id)
                            .map(|tab| tab.id)
                            .collect(),
                    )),
                }
            }
            ("get" | "getCurrent" | "getLastFocused" | "getAll" | "create" | "update" | "remove", _) => {
                Err("Wrong number of arguments".to_owned())
            }
            _ => Err(format!("windows.{function}() is not supported")),
        }
    }

    /// The events, by name with the JSON of their arguments, that tell the extension of the change, given the tabs and
    /// the windows after it.
    pub fn placement_event_arguments(
        &self,
        event: &Event,
        tabs: &[Tab],
        windows: &[Window],
    ) -> Vec<(&'static str, String)> {
        match event {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/onCreated
            // https://developer.chrome.com/docs/extensions/reference/api/windows#event-onBoundsChanged
            Event::WindowCreated(id) | Event::WindowBoundsChanged(id) => windows
                .iter()
                .find(|window| window.id == *id)
                .map(|window| {
                    (
                        if matches!(event, Event::WindowCreated(_)) {
                            "windows.onCreated"
                        } else {
                            "windows.onBoundsChanged"
                        },
                        json!([self.window_json(window, tabs, false)]).to_string(),
                    )
                })
                .into_iter()
                .collect(),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onCreated
            Event::TabCreated(id) => tabs
                .iter()
                .find(|tab| tab.id == *id)
                .map(|tab| ("tabs.onCreated", json!([self.tab_json(tab)]).to_string()))
                .into_iter()
                .collect(),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onRemoved
            Event::TabRemoved {
                tab_id,
                window_id,
                is_window_closing,
            } => vec![(
                "tabs.onRemoved",
                json!([tab_id, { "windowId": window_id, "isWindowClosing": is_window_closing }]).to_string(),
            )],
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onDetached
            Event::TabDetached {
                tab_id,
                old_window_id,
                old_position,
            } => vec![(
                "tabs.onDetached",
                json!([tab_id, { "oldWindowId": old_window_id, "oldPosition": old_position }]).to_string(),
            )],
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onAttached
            Event::TabAttached {
                tab_id,
                new_window_id,
                new_position,
            } => vec![(
                "tabs.onAttached",
                json!([tab_id, { "newWindowId": new_window_id, "newPosition": new_position }]).to_string(),
            )],
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onMoved
            Event::TabMoved {
                tab_id,
                window_id,
                from_index,
                to_index,
            } => vec![(
                "tabs.onMoved",
                json!([tab_id, { "windowId": window_id, "fromIndex": from_index, "toIndex": to_index }]).to_string(),
            )],
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onActivated
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onHighlighted
            // NB: The browser highlights no tab but the active one of each window.
            Event::TabActivated {
                tab_id,
                previous_tab_id,
                window_id,
            } => {
                let mut activated = json!({ "tabId": tab_id, "windowId": window_id });
                if let Some(previous) = previous_tab_id {
                    activated["previousTabId"] = json!(previous);
                }
                vec![
                    ("tabs.onActivated", json!([activated]).to_string()),
                    (
                        "tabs.onHighlighted",
                        json!([{ "windowId": window_id, "tabIds": [tab_id] }]).to_string(),
                    ),
                ]
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/onRemoved
            Event::WindowRemoved(id) => vec![("windows.onRemoved", json!([id]).to_string())],
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/onFocusChanged
            Event::FocusChanged(id) => {
                let id = id.map_or(WINDOW_ID_NONE, |id| i64::try_from(id).unwrap_or(WINDOW_ID_NONE));
                vec![("windows.onFocusChanged", json!([id]).to_string())]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_extensions::manifest::Manifest;
    use crate::web_extensions::window_model::Bounds;
    use liburl_rust::url::ExtensionFlavor;

    fn access(permissions: &[&str]) -> TabAccess {
        let mut manifest = Manifest::default();
        manifest.permissions.api = permissions.iter().map(|name| (*name).to_owned()).collect();
        TabAccess::new(
            &manifest,
            ExtensionFlavor::Firefox,
            "0b0c3e4a-5f6d-4e7a-8b9c-0d1e2f3a4b5c",
        )
    }

    fn tab(id: u64, window_id: u64, index: u32) -> Tab<'static> {
        Tab {
            id,
            window_id,
            index,
            active: index == 0,
            url: "https://a.example/",
            title: "Title",
            ..Tab::default()
        }
    }

    fn window(id: u64, focused: bool) -> Window {
        Window {
            id,
            focused,
            is_last_focused: focused,
            bounds: Bounds {
                width: 800,
                height: 600,
                ..Bounds::default()
            },
            ..Window::default()
        }
    }

    #[test]
    fn windows_are_described_as_the_extension_sees_them() {
        let tabs = [tab(1, 1, 0), tab(2, 1, 1), tab(3, 2, 0)];
        let windows = [window(1, true), window(2, false)];
        let handle = |access: &TabAccess, function: &str, arguments: Value, sender: Option<u64>| match access
            .handle_windows(function, arguments.as_array().unwrap(), &tabs, &windows, sender)?
        {
            Action::Result(json) => Ok(serde_json::from_str::<Value>(&json).unwrap()),
            action => panic!("{function}() asks for {action:?}"),
        };
        let without = access(&[]);
        let got = handle(&without, "get", json!([2, { "populate": true }]), None).unwrap();
        assert_eq!(got["id"], 2);
        assert_eq!(got["state"], "normal");
        assert_eq!(got["type"], "normal");
        assert_eq!(got["width"], 800);
        assert!(got.get("title").is_none());
        assert_eq!(got["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(
            handle(&access(&["tabs"]), "get", json!([2, null]), None).unwrap()["title"],
            "Title"
        );
        assert!(
            handle(&without, "get", json!([2, null]), None)
                .unwrap()
                .get("tabs")
                .is_none()
        );
        assert_eq!(
            handle(&without, "get", json!([7, null]), None),
            Err("Invalid window ID: 7".to_owned())
        );
        assert_eq!(handle(&without, "get", json!([-2, null]), Some(3)).unwrap()["id"], 2);
        assert_eq!(handle(&without, "getCurrent", json!([null]), Some(3)).unwrap()["id"], 2);
        assert_eq!(handle(&without, "getCurrent", json!([null]), None).unwrap()["id"], 1);
        assert_eq!(
            handle(&without, "getLastFocused", json!([null]), Some(3)).unwrap()["id"],
            1
        );
        assert_eq!(
            handle(&without, "getAll", json!([null]), None)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            handle(&without, "getAll", json!([{ "windowTypes": ["popup"] }]), None)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            without.handle_windows("getLastFocused", &[Value::Null], &tabs, &[], None),
            Err("There is no window".to_owned())
        );
    }

    #[test]
    fn a_page_in_no_tab_acts_from_the_window_that_had_the_focus_last() {
        let tabs = [tab(1, 1, 0), tab(2, 2, 0)];
        let last_focused = Window {
            is_last_focused: true,
            ..window(2, false)
        };
        let windows = [window(1, false), last_focused];
        assert_eq!(current_window_id(&tabs, &windows, None.into()), Some(2));
        assert_eq!(current_window_id(&tabs, &windows, Some(1).into()), Some(1));
        let access = access(&["tabs"]);
        let Ok(Action::Result(json)) = access.handle("windows.getLastFocused", &[Value::Null], &tabs, &windows, None)
        else {
            panic!("getLastFocused() fails");
        };
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap()["id"], 2);
        let Ok(Action::Result(json)) =
            access.handle("query", &[json!({ "currentWindow": true })], &tabs, &windows, None)
        else {
            panic!("query() fails");
        };
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap()[0]["id"], 2);
    }

    #[test]
    fn windows_are_opened_changed_and_closed_by_the_ui_that_reported_them() {
        let tabs = [tab(1, 1, 0), tab(2, 2, 0)];
        let windows = [
            Window {
                key: Some(10),
                ..window(1, true)
            },
            window(2, false),
        ];
        let access = access(&[]);
        let handle = |function: &str, arguments: Value, sender: Option<u64>| {
            access.handle_windows(function, arguments.as_array().unwrap(), &tabs, &windows, sender)
        };
        let Ok(Action::Ui(UiRequest::OpenWindow {
            from_key,
            urls,
            tab_id,
            is_popup,
            bounds,
            ..
        })) = handle(
            "create",
            json!([{ "url": ["https://a.example/", "page.html"], "type": "panel", "width": 5, "left": -3 }]),
            None,
        )
        else {
            panic!("create() asks for no window");
        };
        assert_eq!(from_key, 10);
        assert_eq!(urls.len(), 2);
        assert_eq!(tab_id, None);
        assert!(is_popup);
        assert_eq!(bounds, [Some(-3), None, Some(MIN_WINDOW_SIZE), None]);
        for (key, value) in [("left", i64::from(i32::MIN)), ("top", i64::MIN), ("width", i64::MAX)] {
            assert!(handle("create", json!([{ key: value }]), None).is_err());
        }
        assert!(handle("create", json!([{ "left": -MAX_WINDOW_COORDINATE }]), None).is_ok());
        for data in [Value::Null, json!({})] {
            assert!(matches!(
                handle("create", json!([data]), None),
                Ok(Action::Ui(UiRequest::OpenWindow { tab_id: None, urls, .. })) if urls.is_empty()
            ));
            assert!(matches!(
                handle("create", json!([data]), Some(2)),
                Ok(Action::Create {
                    opens_window: true,
                    url: None,
                    ..
                })
            ));
        }
        assert!(matches!(
            handle("create", json!([{ "tabId": 2 }]), None),
            Ok(Action::Ui(UiRequest::OpenWindow { tab_id: Some(2), urls, .. })) if urls.is_empty()
        ));
        // NB: From a window that no UI reported, a new window is a new tab.
        assert!(matches!(
            handle("create", json!([{ "url": "https://a.example/" }]), Some(2)),
            Ok(Action::Create { opens_window: true, .. })
        ));
        assert!(handle("create", json!([{ "type": "popup" }]), Some(2)).is_err());
        assert_eq!(
            handle("create", json!([{ "incognito": true }]), None),
            Err("Extension does not have permission for incognito mode".to_owned())
        );
        assert!(handle("create", json!([{ "tabId": 2, "url": "page.html" }]), None).is_err());
        assert!(handle("create", json!([{ "tabId": 9 }]), None).is_err());
        assert!(handle("create", json!([{ "state": "maximized", "top": 0 }]), None).is_err());
        assert!(handle("create", json!([{ "left": 1 << 21 }]), None).is_err());
        assert!(
            handle(
                "create",
                json!([{ "url": vec!["page.html"; MAX_NEW_WINDOW_URLS + 1] }]),
                None
            )
            .is_err()
        );
        assert!(handle("create", json!([{ "url": "file:///etc/passwd" }]), None).is_err());

        assert_eq!(
            handle(
                "update",
                json!([1, { "state": "minimized", "drawAttention": true }]),
                None
            ),
            Ok(Action::Ui(UiRequest::ChangeWindow {
                window_key: 10,
                window_id: 1,
                focused: false,
                state: Some(WindowState::Minimized),
                bounds: PartialBounds::default(),
                title_preface: None,
                draw_attention: true
            }))
        );
        assert!(matches!(
            handle("update", json!([2, { "focused": false }]), None),
            Ok(Action::Result(_))
        ));
        assert_eq!(
            handle("update", json!([2, { "focused": true }]), None),
            Err("Window 2 cannot be changed".to_owned())
        );
        assert_eq!(
            handle("remove", json!([1]), None),
            Ok(Action::Ui(UiRequest::RemoveWindow { window_key: 10 }))
        );
        assert_eq!(handle("remove", json!([2]), None), Ok(Action::Remove(vec![2])));
        assert!(handle("remove", json!([9]), None).is_err());
    }

    #[test]
    fn events_have_the_arguments_that_the_extension_sees() {
        let access = access(&[]);
        let tabs = [tab(1, 1, 0)];
        let windows = [window(1, true)];
        let arguments = |event: Event| access.placement_event_arguments(&event, &tabs, &windows);
        let created = arguments(Event::WindowCreated(1));
        assert_eq!(created[0].0, "windows.onCreated");
        assert!(created[0].1.starts_with(r#"[{"id":1,"focused":true,"#));
        assert!(arguments(Event::WindowCreated(9)).is_empty());
        assert!(
            arguments(Event::TabCreated(1))[0]
                .1
                .starts_with(r#"[{"id":1,"index":0,"windowId":1"#)
        );
        assert_eq!(
            arguments(Event::TabActivated {
                tab_id: 1,
                previous_tab_id: Some(2),
                window_id: 1
            }),
            [
                (
                    "tabs.onActivated",
                    r#"[{"tabId":1,"windowId":1,"previousTabId":2}]"#.to_owned()
                ),
                ("tabs.onHighlighted", r#"[{"windowId":1,"tabIds":[1]}]"#.to_owned()),
            ]
        );
        assert_eq!(
            arguments(Event::TabRemoved {
                tab_id: 1,
                window_id: 1,
                is_window_closing: true
            }),
            [(
                "tabs.onRemoved",
                r#"[1,{"windowId":1,"isWindowClosing":true}]"#.to_owned()
            )]
        );
        assert_eq!(
            arguments(Event::FocusChanged(None)),
            [("windows.onFocusChanged", "[-1]".to_owned())]
        );
    }
}
