/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the action API: what the toolbar button of an extension shows, and what a click on it does, as
//! the extension changes it. A page action has no badge and can be shown by a URL pattern or a call to show().
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/pageAction
//!
//! Each value has a global default, which the manifest gives until the extension sets another. A window may
//! override it, and each tab may override that until its next navigation to another document.
//!
//! Icons come as pixels: the page that calls setIcon() decodes the images of its paths itself, so that the Hub never
//! decodes the images of an extension. The page also scales each image down to a size that the toolbar can use, and
//! sends its pixels as hexadecimal, so that the Hub reads little JSON for an icon.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use liburl_rust::{BasicParseOptions, basic_parse};

use super::manifest::Manifest;
use super::parse_url;
use super::popup;
use super::registry::Extension;
use super::tabs::{Caller, bounded_title, details};
use super::toolbar;
use super::ui_text::{self, MAX_BADGE_LENGTH, MAX_TITLE_LENGTH};
use super::window_model::WindowModel;
use super::windows;

/// The widest and the tallest icon that setIcon() takes, in pixels.
// NB: The page scales the images that it sends to fit twice the toolbar's icons, which is less than this.
pub const MAX_ICON_SIZE: u32 = 128;

/// The most images of different sizes that one call of setIcon() gives.
const MAX_ICON_IMAGES: usize = 16;

/// Manifest V2 calls the toolbar button browserAction. Its pageAction has a separate API.
pub fn namespace_of(manifest: &Manifest) -> Option<&'static str> {
    manifest.browser_action.as_ref()?;
    Some(if manifest.manifest_version >= 3 {
        "action"
    } else {
        "browserAction"
    })
}

/// An icon that the extension set, as pixels of RGBA, four bytes each, row by row. Its serial tells it apart from
/// every other icon that any extension set, so that the browser can keep what it makes of it.
#[derive(Debug, PartialEq)]
pub struct ActionIcon {
    pub serial: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

static NEXT_ICON_SERIAL: AtomicU64 = AtomicU64::new(1);

/// The values set for a tab, a window or the whole extension.
#[derive(Clone, Debug, Default)]
struct Values {
    title: Option<String>,
    // The path of the extension URL of the popup, or none for a button without one.
    popup: Option<Option<String>>,
    badge_text: Option<String>,
    badge_background_color: Option<[u8; 4]>,
    badge_text_color: Option<[u8; 4]>,
    enabled: Option<bool>,
    icon: Option<Rc<ActionIcon>>,
}

/// What the button shows for a tab, and whether a click on it opens a popup.
#[derive(Debug)]
pub struct Resolved<'a> {
    pub title: &'a str,
    pub badge_text: &'a str,
    /// The colors of the badge, if the extension set them: otherwise the browser picks its own. A color that the
    /// extension set may be transparent.
    pub badge_background_color: Option<[u8; 4]>,
    pub badge_text_color: Option<[u8; 4]>,
    pub enabled: bool,
    pub popup_url_path: Option<&'a str>,
    /// Whether the popup is one that the extension set, rather than that of the manifest.
    pub popup_is_set: bool,
    /// The icon that the extension set, if it set one: otherwise the button shows that of the manifest.
    pub icon: Option<&'a ActionIcon>,
}

/// What the button shows, as the UI may show it: its texts are made safe to show, see ui_text.rs.
pub struct Shown {
    pub title: String,
    pub badge_text: String,
}

/// A request of the action API, with the IDs of the tabs that the extension sees.
pub struct Request<'a> {
    pub namespace: &'a str,
    pub function: &'a str,
    pub arguments: &'a [Value],
    pub tab_ids: &'a [u64],
    pub model: &'a WindowModel,
    pub current_window: Option<u64>,
}

/// What a request gives: the result of the call, and whether what the button shows may have changed.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub result: Value,
    pub changed: bool,
}

impl Outcome {
    pub(super) fn unchanged(result: Value) -> Self {
        Self { result, changed: false }
    }

    pub(super) fn changed() -> Self {
        Self {
            result: Value::Null,
            changed: true,
        }
    }
}

/// The values of the toolbar button of an extension.
pub struct ActionState {
    namespace: &'static str,
    base_url: String,
    // The title and the popup of the manifest.
    manifest_title: String,
    manifest_popup: Option<String>,
    manifest_enabled: bool,
    // The default for a page action depends on the URL. Keep it separate from an explicit show() or hide().
    matching_tabs: HashSet<u64>,
    overrides: Overrides<Values>,
}

/// Toolbar and sidebar actions both inherit individual properties from the tab's window and the global defaults.
#[derive(Default)]
pub(super) struct Overrides<V> {
    global: V,
    pub(super) windows: HashMap<u64, V>,
    pub(super) tabs: HashMap<u64, V>,
}

impl<V: Default> Overrides<V> {
    pub(super) fn values_mut(&mut self, target: Target) -> &mut V {
        if let Some(tab) = target.tab {
            self.tabs.entry(tab).or_default()
        } else if let Some(window) = target.window {
            self.windows.entry(window).or_default()
        } else {
            &mut self.global
        }
    }

    // Resolve each property independently. A tab may have its own icon and use the badge of its current window.
    pub(super) fn value<T>(&self, target: Target, get: impl Fn(&V) -> Option<&T>) -> Option<&T> {
        target
            .tab
            .and_then(|id| self.tabs.get(&id))
            .and_then(&get)
            .or_else(|| target.window.and_then(|id| self.windows.get(&id)).and_then(&get))
            .or_else(|| get(&self.global))
    }
}

/// The most specific target named by the request, with the window to inherit from for a tab.
#[derive(Clone, Copy, Default)]
pub(super) struct Target {
    pub tab: Option<u64>,
    pub window: Option<u64>,
}

impl Target {
    pub(super) fn for_tab(tab: Option<u64>, model: &WindowModel) -> Self {
        Self {
            tab,
            window: tab.and_then(|id| model.placement_of(id)).map(|place| place.window_id),
        }
    }
}

impl Request<'_> {
    fn incorrect_arguments(&self) -> String {
        format!("Incorrect argument types for {}.{}.", self.namespace, self.function)
    }

    pub(super) fn target(&self, extension: &Extension, details: Option<&Map<String, Value>>) -> Result<Target, String> {
        let Some(details) = details else {
            if self.namespace == "pageAction" {
                return Err(self.incorrect_arguments());
            }
            return Ok(Target::default());
        };
        let tab = details.get("tabId").filter(|id| !id.is_null());
        if self.namespace == "pageAction" && tab.is_none() {
            return Err(format!(
                "Type error for parameter details (Property \"tabId\" is required) for pageAction.{}.",
                self.function
            ));
        }
        if let Some(window) = details.get("windowId").filter(|id| !id.is_null()) {
            if tab.is_some() {
                return Err("Only one of tabId and windowId can be specified.".to_owned());
            }
            if self.namespace == "pageAction" || matches!(self.function, "enable" | "disable") {
                return Err(self.incorrect_arguments());
            }
            let windows = self.model.windows_for(extension.private_browsing_allowed);
            let caller = Caller {
                tab: None,
                window: self.current_window,
            };
            let window = windows::find_window(window, &[], &windows, caller)?;
            return Ok(Target {
                tab: None,
                window: Some(window.id),
            });
        }
        let tab = tab
            .map(|id| {
                let result = tab_id_of(id, self.tab_ids);
                if self.namespace == "sidebarAction" {
                    result.map_err(|_| format!("Invalid tab ID: {id}"))
                } else {
                    result
                }
            })
            .transpose()?;
        Ok(Target::for_tab(tab, self.model))
    }

    // Only the getters accept details. A page action always belongs to a tab, so a missing ID
    // must not change the default for all tabs as it would for a browser action.
    fn target_argument(&self, extension: &Extension) -> Result<Target, String> {
        match self.arguments {
            [] | [Value::Null] if self.namespace != "pageAction" => Ok(Target::default()),
            [Value::Object(details)] if matches!(self.function, "isShown" | "isEnabled") => {
                self.target(extension, Some(details))
            }
            [id @ Value::Number(_)] if self.function != "isShown" => {
                Ok(Target::for_tab(Some(tab_id_of(id, self.tab_ids)?), self.model))
            }
            _ => Err(self.incorrect_arguments()),
        }
    }
}

fn tab_id_of(value: &Value, tab_ids: &[u64]) -> Result<u64, String> {
    let Some(tab_id) = value.as_u64() else {
        return Err("The tab ID is not a tab ID".to_owned());
    };
    if !tab_ids.contains(&tab_id) {
        return Err(format!("No tab with ID {tab_id}"));
    }
    Ok(tab_id)
}

// The details of a getter, which are an object, or nothing.
fn optional_details(arguments: &[Value]) -> Result<Option<&Map<String, Value>>, String> {
    match arguments {
        [] | [Value::Null] => Ok(None),
        _ => details(arguments).map(Some),
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction/ColorArray
// NB: The page sends a CSS color as its bytes, as the engine parsed it.
fn color_of(value: &Value) -> Result<[u8; 4], String> {
    let color = match value {
        Value::Array(components) if components.len() == 4 => {
            let mut color = [0; 4];
            let all_bytes = components.iter().zip(color.iter_mut()).all(|(component, byte)| {
                match component.as_u64().and_then(|component| u8::try_from(component).ok()) {
                    Some(component) => {
                        *byte = component;
                        true
                    }
                    None => false,
                }
            });
            all_bytes.then_some(color)
        }
        _ => None,
    };
    color.ok_or_else(|| "The color is not a color".to_owned())
}

// The icon that the image data gives: its width, its height, and its pixels as hexadecimal of RGBA, four bytes each.
fn icon_of_image_data(image: &Value) -> Result<ActionIcon, String> {
    let error = || "The image data is not an image".to_owned();
    let Value::Object(image) = image else {
        return Err(error());
    };
    let dimension = |name: &str| {
        image
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (1..=MAX_ICON_SIZE).contains(value))
    };
    let (Some(width), Some(height)) = (dimension("width"), dimension("height")) else {
        return Err(format!("The image is not 1 to {MAX_ICON_SIZE} pixels wide and high"));
    };
    let Some(Value::String(data)) = image.get("data") else {
        return Err(error());
    };
    // NB: Neither dimension is larger than MAX_ICON_SIZE, so this cannot overflow.
    // NB: from_str_radix() takes a sign too, which is no digit.
    if data.len() != width as usize * height as usize * 8 || !data.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(error());
    }
    let rgba = data
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|digits| {
            let digits = std::str::from_utf8(digits).ok()?;
            u8::from_str_radix(digits, 16).ok()
        })
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(error)?;
    Ok(ActionIcon {
        serial: NEXT_ICON_SERIAL.fetch_add(1, Ordering::Relaxed),
        width,
        height,
        rgba,
    })
}

// The icon of setIcon(), from the images of each size that its imageData gives, as the page decoded them: the
// smallest that is at least as wide as the toolbar's icons, or else the widest. Gives none for an imageData of null.
pub(super) fn icon_of_details(details: &Map<String, Value>) -> Result<Option<ActionIcon>, String> {
    // NB: The page loads and decodes the images of paths, and sends their pixels.
    if details.contains_key("path") {
        return Err("The icon's path was not loaded".to_owned());
    }
    let images = match details.get("imageData") {
        Some(Value::Null) => return Ok(None),
        Some(Value::Object(images)) if !images.is_empty() => images,
        _ => return Err("Either the path or imageData property must be specified".to_owned()),
    };
    if images.len() > MAX_ICON_IMAGES {
        return Err(format!("The icon has more than {MAX_ICON_IMAGES} sizes"));
    }
    let mut icons = images.values().map(icon_of_image_data).collect::<Result<Vec<_>, _>>()?;
    let index = icons
        .iter()
        .enumerate()
        .filter(|(_, icon)| icon.width >= toolbar::TOOLBAR_ICON_SIZE)
        .min_by_key(|(_, icon)| icon.width)
        .or_else(|| icons.iter().enumerate().max_by_key(|(_, icon)| icon.width))
        .map(|(index, _)| index)
        .ok_or_else(|| "The icon has no image".to_owned())?;
    Ok(Some(icons.swap_remove(index)))
}

// A null value unsets the property. Omitting a required value shouldn't discard a previous override.
fn optional_value<T>(
    details: &Map<String, Value>,
    name: &str,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Result<Option<T>, String> {
    match details.get(name) {
        // Chromium also allows setBadgeText() to omit the text.
        None if name == "text" => Ok(None),
        None => Err(format!("The {name} property is required")),
        Some(Value::Null) => Ok(None),
        Some(value) => read(value).map(Some),
    }
}

fn string_of(value: &Value, name: &str) -> Result<String, String> {
    value
        .as_str()
        .map(|string| bounded_title(string).to_owned())
        .ok_or_else(|| format!("The {name} is not a string"))
}

impl ActionState {
    pub fn new(extension: &Extension, page_action: bool) -> Option<Self> {
        let manifest = &extension.manifest;
        let (namespace, action) = if page_action {
            ("pageAction", manifest.page_action.as_ref()?)
        } else {
            (namespace_of(manifest)?, manifest.browser_action.as_ref()?)
        };
        Some(Self {
            namespace,
            base_url: extension.base_url(),
            manifest_title: toolbar::action_title(action, extension.display_name()),
            manifest_popup: popup::popup_url_path(extension, page_action).ok(),
            // A page action starts hidden unless the tab matches its manifest patterns.
            manifest_enabled: !page_action && !action.default_disabled,
            matching_tabs: HashSet::new(),
            overrides: Overrides::default(),
        })
    }

    /// The name of the API of the button.
    pub fn namespace(&self) -> &'static str {
        self.namespace
    }

    // The calling page resolves a relative popup URL. Check that the result names a file of this extension.
    fn popup_url_path_of(&self, extension: &Extension, popup: &str) -> Result<String, String> {
        let not_a_file = || "The popup is not a file of the extension".to_owned();
        let base_url = parse_url(self.base_url.as_str()).ok_or_else(not_a_file)?;
        let url =
            basic_parse(popup, BasicParseOptions::new().base_url(base_url.as_url_ref())).ok_or_else(not_a_file)?;
        if url.scheme() != base_url.scheme() || url.serialized_host() != base_url.serialized_host() {
            return Err(not_a_file());
        }
        let path = url
            .as_str()
            .strip_prefix(self.base_url.as_str())
            .ok_or_else(not_a_file)?;
        popup::popup_file_url_path(extension, path).map_err(|error| error.to_string())
    }

    /// What the button shows for a tab, a window or the whole extension.
    pub(super) fn resolved(&self, target: Target) -> Resolved<'_> {
        Resolved {
            title: self
                .overrides
                .value(target, |values| values.title.as_ref())
                .map_or(self.manifest_title.as_str(), String::as_str),
            badge_text: self
                .overrides
                .value(target, |values| values.badge_text.as_ref())
                .map_or("", String::as_str),
            badge_background_color: self
                .overrides
                .value(target, |values| values.badge_background_color.as_ref())
                .copied(),
            badge_text_color: self
                .overrides
                .value(target, |values| values.badge_text_color.as_ref())
                .copied(),
            enabled: self
                .overrides
                .value(target, |values| values.enabled.as_ref())
                .copied()
                .unwrap_or_else(|| {
                    self.manifest_enabled || target.tab.is_some_and(|id| self.matching_tabs.contains(&id))
                }),
            popup_url_path: self
                .overrides
                .value(target, |values| values.popup.as_ref())
                .map_or(self.manifest_popup.as_deref(), Option::as_deref),
            popup_is_set: self.overrides.value(target, |values| values.popup.as_ref()).is_some(),
            icon: self
                .overrides
                .value(target, |values| values.icon.as_ref())
                .map(Rc::as_ref),
        }
    }

    /// The texts of the button for the tab, as the UI may show them. A title that shows as nothing is the manifest's.
    pub fn shown(&self, resolved: &Resolved) -> Shown {
        let title = ui_text::sanitize_ui_text(resolved.title, MAX_TITLE_LENGTH);
        Shown {
            title: if title.is_empty() {
                self.manifest_title.clone()
            } else {
                title
            },
            badge_text: ui_text::sanitize_ui_text(resolved.badge_text, MAX_BADGE_LENGTH),
        }
    }

    /// Update the page action default when the URL changes, including same-document navigations.
    pub fn tab_url_changed(&mut self, manifest: &Manifest, tab_id: u64, url: Option<&str>) -> bool {
        let Some(action) = &manifest.page_action else {
            return false;
        };
        if action.show_matches.is_empty() {
            return false;
        }
        let matches = url
            .and_then(parse_url)
            .is_some_and(|url| action.show_matches.matches(&url) && !action.hide_matches.matches(&url));
        if matches {
            self.matching_tabs.insert(tab_id)
        } else {
            self.matching_tabs.remove(&tab_id)
        }
    }

    /// The UI needs per-tab state for matching pages and for tabs with tab or window overrides.
    pub fn tabs_with_values(&self, model: &WindowModel) -> Vec<u64> {
        let mut tab_ids: Vec<u64> = self.overrides.tabs.keys().copied().collect();
        tab_ids.extend(
            self.matching_tabs
                .iter()
                .filter(|id| !self.overrides.tabs.contains_key(id)),
        );
        if !self.overrides.windows.is_empty() {
            for &(id, place) in model.placements() {
                if self.overrides.windows.contains_key(&place.window_id) && !self.overrides.tabs.contains_key(&id) {
                    tab_ids.push(id);
                }
            }
        }
        tab_ids.sort_unstable();
        tab_ids
    }

    pub fn has_window_values(&self, window_id: u64) -> bool {
        self.overrides.windows.contains_key(&window_id)
    }

    pub fn clear_window(&mut self, window_id: u64) {
        self.overrides.windows.remove(&window_id);
    }

    /// Forgets the values of the tab, as it navigates to another document or closes. Returns whether it had any.
    pub fn clear_tab(&mut self, tab_id: u64) -> bool {
        self.overrides.tabs.remove(&tab_id).is_some()
    }

    fn popup_url(&self, popup_url_path: Option<&str>) -> String {
        popup_url_path.map_or_else(String::new, |path| {
            format!("{}{}", self.base_url, path.strip_prefix('/').unwrap_or(path))
        })
    }

    /// Runs the function of the action API that a page of the extension called.
    pub fn handle(&mut self, extension: &Extension, request: Request) -> Result<Outcome, String> {
        let Request {
            namespace,
            function,
            arguments,
            ..
        } = request;
        if namespace != self.namespace {
            return Err(format!("The extension has no {namespace} API"));
        }
        // NB: A page action has no badge, and is shown or hidden rather than enabled or disabled.
        let function = match (namespace, function) {
            ("pageAction", "show") => "enable",
            ("pageAction", "hide") => "disable",
            ("pageAction", "isShown") => "isEnabled",
            (
                "pageAction",
                "enable"
                | "disable"
                | "isEnabled"
                | "getBadgeText"
                | "setBadgeText"
                | "getBadgeBackgroundColor"
                | "setBadgeBackgroundColor"
                | "getBadgeTextColor"
                | "setBadgeTextColor",
            ) => return Err(format!("{function}() is not supported")),
            _ => function,
        };
        match function {
            "getTitle" | "getBadgeText" | "getBadgeBackgroundColor" | "getBadgeTextColor" | "getPopup" => {
                let target = request.target(extension, optional_details(arguments)?)?;
                let resolved = self.resolved(target);
                let result = match function {
                    "getTitle" => json!(resolved.title),
                    "getBadgeText" => json!(resolved.badge_text),
                    "getBadgeBackgroundColor" => json!(resolved.badge_background_color.unwrap_or_default()),
                    "getBadgeTextColor" => json!(resolved.badge_text_color.unwrap_or_default()),
                    _ => json!(self.popup_url(resolved.popup_url_path)),
                };
                Ok(Outcome::unchanged(result))
            }
            "isEnabled" => {
                let target = request.target_argument(extension)?;
                Ok(Outcome::unchanged(json!(self.resolved(target).enabled)))
            }
            "enable" | "disable" => {
                let target = request.target_argument(extension)?;
                self.overrides.values_mut(target).enabled = Some(function == "enable");
                Ok(Outcome::changed())
            }
            "setTitle" | "setBadgeText" | "setBadgeBackgroundColor" | "setBadgeTextColor" | "setPopup" | "setIcon" => {
                let details = details(arguments)?;
                let target = request.target(extension, Some(details))?;
                match function {
                    "setTitle" => {
                        let title = optional_value(details, "title", |value| string_of(value, "title"))?;
                        self.overrides.values_mut(target).title = title;
                    }
                    "setBadgeText" => {
                        let text = optional_value(details, "text", |value| string_of(value, "text"))?;
                        self.overrides.values_mut(target).badge_text = text;
                    }
                    "setBadgeBackgroundColor" => {
                        let color = optional_value(details, "color", color_of)?;
                        self.overrides.values_mut(target).badge_background_color = color;
                    }
                    "setBadgeTextColor" => {
                        let color = optional_value(details, "color", color_of)?;
                        // NB: Text that cannot be seen is no text color.
                        if color.is_some_and(|color| color[3] == 0) {
                            return Err("The color is not a color".to_owned());
                        }
                        self.overrides.values_mut(target).badge_text_color = color;
                    }
                    "setPopup" => {
                        let popup = optional_value(details, "popup", |value| {
                            let path = value.as_str().ok_or_else(|| "The popup is not a string".to_owned())?;
                            // NB: An empty popup is none, so that a click fires onClicked.
                            if path.is_empty() {
                                return Ok(None);
                            }
                            self.popup_url_path_of(extension, path).map(Some)
                        })?;
                        self.overrides.values_mut(target).popup = popup;
                    }
                    _ => {
                        let icon = icon_of_details(details)?;
                        self.overrides.values_mut(target).icon = icon.map(Rc::new);
                    }
                }
                Ok(Outcome::changed())
            }
            _ => Err(format!("{function}() is not supported")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::registry::ExtensionRegistry;
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    fn load(manifest: &str) -> (Extension, TemporaryDirectory) {
        let directory = TemporaryDirectory::new("extension-action");
        directory.write("manifest.json", manifest);
        directory.write("popup.html", "popup");
        directory.write("other.html", "other");
        let extension = ExtensionRegistry::new(None, "en-US").load(&directory.path).unwrap();
        (extension, directory)
    }

    fn call(state: &mut ActionState, extension: &Extension, function: &str, arguments: Value) -> Result<Value, String> {
        let Value::Array(arguments) = arguments else { panic!() };
        state
            .handle(
                extension,
                Request {
                    namespace: state.namespace,
                    function,
                    arguments: &arguments,
                    tab_ids: &[1, 2],
                    model: &WindowModel::new(),
                    current_window: None,
                },
            )
            .map(|outcome| outcome.result)
    }

    const MANIFEST: &str = r#"{ "manifest_version": 2, "name": "T", "version": "1",
        "browser_action": { "default_title": "Title", "default_popup": "popup.html" } }"#;

    #[test]
    fn namespace_follows_the_manifest_version() {
        let (v2, _directory) = load(MANIFEST);
        assert_eq!(namespace_of(&v2.manifest), Some("browserAction"));
        let (v3, _directory) = load(r#"{ "manifest_version": 3, "name": "T", "version": "1", "action": {} }"#);
        assert_eq!(namespace_of(&v3.manifest), Some("action"));
        let (none, _directory) = load(r#"{ "manifest_version": 2, "name": "T", "version": "1" }"#);
        assert_eq!(namespace_of(&none.manifest), None);
    }

    #[test]
    fn tab_values_override_global_values_until_cleared() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        assert_eq!(
            call(&mut state, &extension, "getTitle", json!([{}])),
            Ok(json!("Title"))
        );
        call(&mut state, &extension, "setTitle", json!([{ "title": "Global" }])).unwrap();
        call(
            &mut state,
            &extension,
            "setTitle",
            json!([{ "title": "Tab", "tabId": 1 }]),
        )
        .unwrap();
        assert_eq!(
            call(&mut state, &extension, "getTitle", json!([{ "tabId": 1 }])),
            Ok(json!("Tab"))
        );
        assert_eq!(
            call(&mut state, &extension, "getTitle", json!([{ "tabId": 2 }])),
            Ok(json!("Global"))
        );
        assert_eq!(state.tabs_with_values(&WindowModel::new()), [1]);
        assert!(state.clear_tab(1));
        assert!(!state.clear_tab(1));
        assert_eq!(
            call(&mut state, &extension, "getTitle", json!([{ "tabId": 1 }])),
            Ok(json!("Global"))
        );
        call(&mut state, &extension, "setTitle", json!([{ "title": null }])).unwrap();
        assert_eq!(call(&mut state, &extension, "getTitle", json!([])), Ok(json!("Title")));
    }

    #[test]
    fn refuses_tabs_and_windows_that_the_extension_does_not_see() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        assert_eq!(
            call(
                &mut state,
                &extension,
                "setBadgeText",
                json!([{ "text": "1", "tabId": 3 }])
            ),
            Err("No tab with ID 3".to_owned())
        );
        assert_eq!(
            call(&mut state, &extension, "getBadgeText", json!([{ "windowId": 1 }])),
            Err("Invalid window ID: 1".to_owned())
        );
        assert_eq!(
            call(&mut state, &extension, "disable", json!([3])),
            Err("No tab with ID 3".to_owned())
        );
    }

    #[test]
    fn badge_colors_are_arrays_of_bytes() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        let get = |state: &mut ActionState| call(state, &extension, "getBadgeBackgroundColor", json!([{}]));
        assert_eq!(get(&mut state), Ok(json!([0, 0, 0, 0])));
        assert_eq!(state.resolved(Target::default()).badge_background_color, None);
        call(
            &mut state,
            &extension,
            "setBadgeBackgroundColor",
            json!([{ "color": [1, 2, 3, 255] }]),
        )
        .unwrap();
        assert_eq!(get(&mut state), Ok(json!([1, 2, 3, 255])));
        // NB: A transparent color that the extension set is no unset color, which the browser picks.
        call(
            &mut state,
            &extension,
            "setBadgeBackgroundColor",
            json!([{ "color": [0, 0, 0, 0] }]),
        )
        .unwrap();
        assert_eq!(
            state.resolved(Target::default()).badge_background_color,
            Some([0, 0, 0, 0])
        );
        for color in [json!([1, 2, 3]), json!([1, 2, 3, 256]), json!("red"), json!({})] {
            assert_eq!(
                call(
                    &mut state,
                    &extension,
                    "setBadgeBackgroundColor",
                    json!([{ "color": color }])
                ),
                Err("The color is not a color".to_owned())
            );
        }
        assert_eq!(
            call(
                &mut state,
                &extension,
                "setBadgeTextColor",
                json!([{ "color": [1, 2, 3, 0] }])
            ),
            Err("The color is not a color".to_owned())
        );
    }

    #[test]
    fn popup_names_a_file_of_the_extension_or_none() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        let base_url = extension.base_url();
        let get = |state: &mut ActionState, tab: u64| call(state, &extension, "getPopup", json!([{ "tabId": tab }]));
        assert_eq!(get(&mut state, 1), Ok(json!(format!("{base_url}popup.html"))));
        call(
            &mut state,
            &extension,
            "setPopup",
            json!([{ "popup": "other.html?a", "tabId": 1 }]),
        )
        .unwrap();
        assert_eq!(get(&mut state, 1), Ok(json!(format!("{base_url}other.html?a"))));
        call(&mut state, &extension, "setPopup", json!([{ "popup": "", "tabId": 2 }])).unwrap();
        assert_eq!(get(&mut state, 2), Ok(json!("")));
        assert_eq!(
            state
                .resolved(Target::for_tab(Some(2), &WindowModel::new()))
                .popup_url_path,
            None
        );
        for popup in [
            format!("{base_url}other.html#b"),
            "/other.html#b".to_owned(),
            "../other.html#b".to_owned(),
        ] {
            call(
                &mut state,
                &extension,
                "setPopup",
                json!([{ "popup": popup, "tabId": 1 }]),
            )
            .unwrap();
            assert_eq!(get(&mut state, 1), Ok(json!(format!("{base_url}other.html#b"))));
        }
        for popup in [
            "https://example.com/",
            "moz-extension://c0ffee00-0000-4000-8000-00000000ffff/other.html",
            "missing.html",
        ] {
            assert!(call(&mut state, &extension, "setPopup", json!([{ "popup": popup }])).is_err());
        }
    }

    #[test]
    fn popups_of_tabs_override_the_global_popup_until_cleared() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        let base_url = extension.base_url();
        call(&mut state, &extension, "setPopup", json!([{ "popup": "" }])).unwrap();
        call(
            &mut state,
            &extension,
            "setPopup",
            json!([{ "popup": "other.html", "tabId": 1 }]),
        )
        .unwrap();
        assert_eq!(
            call(&mut state, &extension, "getPopup", json!([{ "tabId": 1 }])),
            Ok(json!(format!("{base_url}other.html")))
        );
        assert_eq!(
            call(&mut state, &extension, "getPopup", json!([{ "tabId": 2 }])),
            Ok(json!(""))
        );
        assert!(state.clear_tab(1));
        assert!(!state.clear_tab(1));
        assert_eq!(
            call(&mut state, &extension, "getPopup", json!([{ "tabId": 1 }])),
            Ok(json!(""))
        );
        call(&mut state, &extension, "setPopup", json!([{ "popup": null }])).unwrap();
        assert_eq!(
            call(&mut state, &extension, "getPopup", json!([])),
            Ok(json!(format!("{base_url}popup.html")))
        );
    }

    #[test]
    fn icon_is_the_image_closest_to_the_toolbar_size() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let image =
            |size: u32| json!({ "width": size, "height": size, "data": hex(&vec![7; (size * size * 4) as usize]) });
        call(
            &mut state,
            &extension,
            "setIcon",
            json!([{ "imageData": { "16": image(16), "48": image(48), "64": image(64) }, "tabId": 1 }]),
        )
        .unwrap();
        let icon = state
            .resolved(Target::for_tab(Some(1), &WindowModel::new()))
            .icon
            .unwrap();
        assert_eq!((icon.width, icon.height, icon.rgba.len()), (48, 48, 48 * 48 * 4));
        assert!(
            state
                .resolved(Target::for_tab(Some(2), &WindowModel::new()))
                .icon
                .is_none()
        );

        let too_large = image(MAX_ICON_SIZE + 1);
        let wrong_length = json!({ "width": 2, "height": 2, "data": hex(&[0; 15]) });
        let not_hex = json!({ "width": 1, "height": 1, "data": "+1020304" });
        let numbers = json!({ "width": 1, "height": 1, "data": [0, 0, 0, 255] });
        for image_data in [
            json!({ "1": too_large }),
            json!({ "2": wrong_length }),
            json!({ "1": not_hex }),
            json!({ "1": numbers }),
            json!({}),
        ] {
            assert!(call(&mut state, &extension, "setIcon", json!([{ "imageData": image_data }])).is_err());
        }
        assert!(call(&mut state, &extension, "setIcon", json!([{ "path": "icon.png" }])).is_err());
        call(
            &mut state,
            &extension,
            "setIcon",
            json!([{ "imageData": null, "tabId": 1 }]),
        )
        .unwrap();
        assert!(
            state
                .resolved(Target::for_tab(Some(1), &WindowModel::new()))
                .icon
                .is_none()
        );
    }

    #[test]
    fn shown_texts_are_safe_and_short() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        call(
            &mut state,
            &extension,
            "setBadgeText",
            json!([{ "text": "123456789\u{202E}" }]),
        )
        .unwrap();
        call(&mut state, &extension, "setTitle", json!([{ "title": "\u{200B}" }])).unwrap();
        let shown = state.shown(&state.resolved(Target::default()));
        assert_eq!(shown.badge_text, "1234567…");
        assert_eq!(shown.title, "Title");
        assert_eq!(
            call(&mut state, &extension, "getBadgeText", json!([{}])),
            Ok(json!("123456789\u{202E}"))
        );
    }

    #[test]
    fn a_page_action_shows_for_the_tabs_that_the_extension_shows_it_for() {
        let (extension, _directory) = load(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "page_action": { "default_title": "Page" } }"#,
        );
        let mut state = ActionState::new(&extension, true).unwrap();
        assert_eq!(state.namespace(), "pageAction");
        assert_eq!(
            call(&mut state, &extension, "isShown", json!([{ "tabId": 1 }])),
            Ok(json!(false))
        );
        call(&mut state, &extension, "show", json!([1])).unwrap();
        assert_eq!(
            call(&mut state, &extension, "isShown", json!([{ "tabId": 1 }])),
            Ok(json!(true))
        );
        assert!(!state.resolved(Target::for_tab(Some(2), &WindowModel::new())).enabled);
        assert_eq!(
            call(&mut state, &extension, "getTitle", json!([{ "tabId": 1 }])),
            Ok(json!("Page"))
        );
        assert!(call(&mut state, &extension, "setBadgeText", json!([{ "text": "1" }])).is_err());
        assert!(call(&mut state, &extension, "enable", json!([1])).is_err());
        let wrong_namespace = state.handle(
            &extension,
            Request {
                namespace: "browserAction",
                function: "getTitle",
                arguments: &[],
                tab_ids: &[1],
                model: &WindowModel::new(),
                current_window: None,
            },
        );
        assert_eq!(
            wrong_namespace,
            Err("The extension has no browserAction API".to_owned())
        );
    }

    #[test]
    fn enabled_is_per_tab() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension, false).unwrap();
        call(&mut state, &extension, "disable", json!([1])).unwrap();
        assert_eq!(
            call(&mut state, &extension, "isEnabled", json!([{ "tabId": 1 }])),
            Ok(json!(false))
        );
        assert_eq!(call(&mut state, &extension, "isEnabled", json!([2])), Ok(json!(true)));
        call(&mut state, &extension, "disable", json!([])).unwrap();
        assert_eq!(call(&mut state, &extension, "isEnabled", json!([])), Ok(json!(false)));
    }
}
