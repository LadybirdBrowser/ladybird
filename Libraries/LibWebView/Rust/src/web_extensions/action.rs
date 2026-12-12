/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the action API: what a click on the toolbar button of an extension does, as the extension changes
//! it. Manifest V3 calls the API action, and Manifest V2 calls it browserAction.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction
//!
//! Each value has a global default, which the manifest gives until the extension sets another, and may have a value
//! for each tab, which a tab keeps until its next navigation to another document.

use std::collections::HashMap;

use liburl_rust::{BasicParseOptions, basic_parse};
use serde_json::{Map, Value, json};

use super::manifest::Manifest;
use super::popup;
use super::registry::Extension;

/// The name of the API of the extension's toolbar button, if it has one: action in Manifest V3, and browserAction in
/// Manifest V2.
pub fn namespace_of(manifest: &Manifest) -> Option<&'static str> {
    manifest.browser_action.as_ref()?;
    Some(if manifest.manifest_version >= 3 {
        "action"
    } else {
        "browserAction"
    })
}

/// The values of the button for a tab, or its global defaults. A value that is not set is that of the global defaults,
/// or that of the manifest.
#[derive(Clone, Debug, Default)]
struct Values {
    // The path of the extension URL of the popup, or none for a button without one.
    popup: Option<Option<String>>,
}

/// Whether a click on the button opens a popup for a tab.
#[derive(Debug)]
pub struct Resolved<'a> {
    pub popup_url_path: Option<&'a str>,
    /// Whether the popup is one that the extension set, rather than that of the manifest.
    pub popup_is_set: bool,
}

/// A request of the action API, with the IDs of the tabs that the extension sees.
pub struct Request<'a> {
    pub namespace: &'a str,
    pub function: &'a str,
    pub arguments: &'a [Value],
    pub tab_ids: &'a [u64],
}

/// What a request gives: the result of the call, and whether what the button does may have changed.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub result: Value,
    pub changed: bool,
}

impl Outcome {
    fn unchanged(result: Value) -> Self {
        Self { result, changed: false }
    }

    fn changed() -> Self {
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
    // The popup of the manifest.
    manifest_popup: Option<String>,
    global: Values,
    tabs: HashMap<u64, Values>,
}

// The tab that the details name with tabId, if they name one. Values without one are the global defaults.
fn tab_of(details: Option<&Map<String, Value>>, tab_ids: &[u64]) -> Result<Option<u64>, String> {
    let Some(details) = details else {
        return Ok(None);
    };
    if details.get("windowId").is_some_and(|window_id| !window_id.is_null()) {
        return Err("windowId is not supported".to_owned());
    }
    match details.get("tabId") {
        None | Some(Value::Null) => Ok(None),
        Some(tab_id) => {
            let Some(tab_id) = tab_id.as_u64() else {
                return Err("The tab ID is not a tab ID".to_owned());
            };
            if !tab_ids.contains(&tab_id) {
                return Err(format!("No tab with ID {tab_id}"));
            }
            Ok(Some(tab_id))
        }
    }
}

// The details of a setter, which are an object.
fn required_details(arguments: &[Value]) -> Result<&Map<String, Value>, String> {
    match arguments {
        [Value::Object(details)] => Ok(details),
        [_] => Err("The details are not an object".to_owned()),
        _ => Err("Wrong number of arguments".to_owned()),
    }
}

// The details of a getter, which are an object, or nothing.
fn optional_details(arguments: &[Value]) -> Result<Option<&Map<String, Value>>, String> {
    match arguments {
        [] | [Value::Null] => Ok(None),
        _ => required_details(arguments).map(Some),
    }
}

impl ActionState {
    /// The state of the toolbar button of the extension, if it has one.
    pub fn new(extension: &Extension) -> Option<Self> {
        let namespace = namespace_of(&extension.manifest)?;
        Some(Self {
            namespace,
            base_url: extension.base_url(),
            manifest_popup: popup::popup_url_path(extension).ok(),
            global: Values::default(),
            tabs: HashMap::new(),
        })
    }

    /// The name of the API of the button.
    pub fn namespace(&self) -> &'static str {
        self.namespace
    }

    fn values_mut(&mut self, tab_id: Option<u64>) -> &mut Values {
        match tab_id {
            Some(tab_id) => self.tabs.entry(tab_id).or_default(),
            None => &mut self.global,
        }
    }

    // The value of the tab, or else the global default, if either is set.
    fn value<T>(&self, tab_id: Option<u64>, get: impl Fn(&Values) -> Option<&T>) -> Option<&T> {
        tab_id
            .and_then(|tab_id| self.tabs.get(&tab_id))
            .and_then(&get)
            .or_else(|| get(&self.global))
    }

    // INTEROP: The popup that the extension sets is a URL relative to the extension's base URL, so that one of the
    //          extension's own URLs, as runtime.getURL() and getPopup() give them, names its file too.
    fn popup_url_path_of(&self, extension: &Extension, popup: &str) -> Result<String, String> {
        let not_a_file = || "The popup is not a file of the extension".to_owned();
        let base_url = basic_parse(self.base_url.as_str(), BasicParseOptions::new()).ok_or_else(not_a_file)?;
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

    /// What a click on the button does for the tab, or for any tab without values of its own.
    pub fn resolved(&self, tab_id: Option<u64>) -> Resolved<'_> {
        let popup = self.value(tab_id, |values| values.popup.as_ref());
        Resolved {
            popup_url_path: popup.map_or(self.manifest_popup.as_deref(), Option::as_deref),
            popup_is_set: popup.is_some(),
        }
    }

    /// Forgets the values of the tab, as it navigates to another document or closes. Returns whether it had any.
    pub fn clear_tab(&mut self, tab_id: u64) -> bool {
        self.tabs.remove(&tab_id).is_some()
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
            tab_ids,
        } = request;
        if namespace != self.namespace {
            return Err(format!("The extension has no {namespace} API"));
        }
        match function {
            "getPopup" => {
                let tab_id = tab_of(optional_details(arguments)?, tab_ids)?;
                let resolved = self.resolved(tab_id);
                Ok(Outcome::unchanged(json!(self.popup_url(resolved.popup_url_path))))
            }
            "setPopup" => {
                let details = required_details(arguments)?;
                let tab_id = tab_of(Some(details), tab_ids)?;
                let popup = match details.get("popup") {
                    None | Some(Value::Null) => None,
                    Some(value) => {
                        let path = value.as_str().ok_or_else(|| "The popup is not a string".to_owned())?;
                        // NB: An empty popup is none, so that a click fires onClicked.
                        if path.is_empty() {
                            Some(None)
                        } else {
                            Some(Some(self.popup_url_path_of(extension, path)?))
                        }
                    }
                };
                self.values_mut(tab_id).popup = popup;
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
    fn popup_names_a_file_of_the_extension_or_none() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension).unwrap();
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
        assert_eq!(state.resolved(Some(2)).popup_url_path, None);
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
    fn tab_values_override_global_values_until_cleared() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension).unwrap();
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
    fn refuses_tabs_that_the_extension_does_not_see_and_windows() {
        let (extension, _directory) = load(MANIFEST);
        let mut state = ActionState::new(&extension).unwrap();
        assert_eq!(
            call(&mut state, &extension, "setPopup", json!([{ "popup": "", "tabId": 3 }])),
            Err("No tab with ID 3".to_owned())
        );
        assert_eq!(
            call(&mut state, &extension, "getPopup", json!([{ "windowId": 1 }])),
            Err("windowId is not supported".to_owned())
        );
    }
}
