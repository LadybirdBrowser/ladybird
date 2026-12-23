/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of management.getAll() and management.get(), which tell an extension with the management permission
//! of the extensions that the browser has.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/management

use liburl_rust::{BasicParseOptions, basic_parse};
use serde_json::{Value, json};

use super::parse_url;
use super::registry::{Extension, InstalledExtensionState};

/// A loaded extension, as management describes it.
pub struct LoadedExtension<'a> {
    pub extension: &'a Extension,
    pub base_url: &'a str,
    pub options_url_path: Option<&'a str>,
    /// Whether the extension runs from the package that the user installed, rather than from a folder.
    pub is_installed: bool,
}

/// How many characters of a string of a manifest the API gives.
const MAX_MANIFEST_STRING_LENGTH: usize = 4096;

/// The string of the manifest, with its messages filled in, as the extension's own pages see it, cut to a bounded
/// length. The name that the browser's UI shows is cleaned up for display, so it is not used here.
fn manifest_string(extension: &Extension, key: &str) -> String {
    let string = extension
        .manifest_json
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default();
    string.chars().take(MAX_MANIFEST_STRING_LENGTH).collect()
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/management/ExtensionInfo
fn loaded_info(loaded: &LoadedExtension) -> Value {
    let extension = loaded.extension;
    let mut info = json!({
        "id": extension.id,
        "name": manifest_string(extension, "name"),
        "shortName": manifest_string(extension, "short_name"),
        "description": manifest_string(extension, "description"),
        "version": extension.manifest.version,
        // NB: The user can turn off an installed extension, but not one that runs from a folder.
        "mayDisable": loaded.is_installed,
        "enabled": true,
        "optionsUrl": loaded
            .options_url_path
            .map(|path| format!("{}{}", loaded.base_url, path.trim_start_matches('/')))
            .unwrap_or_default(),
        "installType": if loaded.is_installed { "normal" } else { "development" },
        "type": "extension",
        "permissions": extension.manifest.permissions.api,
        "hostPermissions": extension.manifest.permissions.hosts,
    });
    if !extension.manifest.icons.is_empty()
        && let Some(base) = parse_url(loaded.base_url)
    {
        let icons = extension
            .manifest
            .icons
            .iter()
            .filter_map(|(size, path)| {
                let url = basic_parse(path, BasicParseOptions::new().base_url(base.as_url_ref()))?;
                url.as_str()
                    .starts_with(loaded.base_url)
                    .then(|| json!({ "size": size, "url": url.as_str() }))
            })
            .collect::<Vec<_>>();
        if !icons.is_empty() {
            info["icons"] = Value::Array(icons);
        }
    }
    if let Some(settings) = &extension.manifest.browser_specific_settings.value
        && let Some(url) = settings["gecko"]["update_url"].as_str()
        && !url.is_empty()
    {
        info["updateUrl"] = json!(url.chars().take(MAX_MANIFEST_STRING_LENGTH).collect::<String>());
    }
    let homepage_url = manifest_string(extension, "homepage_url");
    if !homepage_url.is_empty() {
        info["homepageUrl"] = json!(homepage_url);
    }
    info
}

// NB: Of an installed extension that is not loaded, the browser knows what the list of installed extensions keeps.
fn installed_info(state: &InstalledExtensionState) -> Value {
    let extension = &state.extension;
    json!({
        "id": extension.id,
        "name": extension.name,
        "shortName": "",
        "description": "",
        "version": extension.version,
        "mayDisable": true,
        "enabled": false,
        "disabledReason": "unknown",
        "optionsUrl": "",
        "installType": "normal",
        "type": "extension",
    })
}

/// Runs management.getSelf() for the extension with the ID, or management.getAll() or management.get(), with the
/// arguments, for an extension with the management permission, which the caller checks.
/// An installed extension that is neither loaded nor turned off, as one that waits for the next start, or one with the
/// ID of a loaded extension, is left out, as is one that the user removed.
pub fn handle(
    caller_id: &str,
    function: &str,
    arguments: &[Value],
    loaded: &[LoadedExtension],
    installed: &[InstalledExtensionState],
) -> Result<Value, String> {
    let mut all: Vec<Value> = loaded.iter().map(loaded_info).collect();
    all.extend(
        installed
            .iter()
            .filter(|state| {
                !state.extension.enabled
                    && !state.extension.removed
                    && !loaded.iter().any(|loaded| loaded.extension.id == state.extension.id)
            })
            .map(installed_info),
    );
    match (function, arguments) {
        ("getSelf", []) => all
            .into_iter()
            .find(|info| info["id"] == caller_id)
            .ok_or_else(|| "The extension is not loaded".to_owned()),
        ("getAll", []) => Ok(Value::Array(all)),
        ("get", [Value::String(id)]) => all
            .into_iter()
            .find(|info| info["id"] == *id)
            .ok_or_else(|| format!("No such addon {id}")),
        ("get", [_]) => Err("The ID is not a string".to_owned()),
        ("getSelf" | "getAll" | "get", _) => Err("Wrong number of arguments".to_owned()),
        _ => Err(format!("management.{function}() is not supported")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_extensions::installed::InstalledExtension;

    fn installed(id: &str, enabled: bool, removed: bool) -> InstalledExtensionState {
        InstalledExtensionState {
            extension: InstalledExtension {
                id: id.to_owned(),
                name: format!("{id} name"),
                version: "2.0".to_owned(),
                uuid: String::new(),
                enabled,
                install_time: 0,
                update_time: 0,
                removed,
                verified_id: None,
                package_digest: None,
                first_load_pending: false,
                previous_version: None,
                approved_hosts: None,
                granted_permissions: Default::default(),
                user_scripts_approved: false,
                private_browsing_allowed: false,
            },
            is_loaded: false,
            is_update_pending: false,
            is_removal_pending: false,
        }
    }

    #[test]
    fn installed_extensions_that_do_not_run_are_described_as_turned_off() {
        let list = [
            installed("off@a", false, false),
            installed("on@a", true, false),
            installed("removed@a", false, true),
        ];
        let all = handle("caller@a", "getAll", &[], &[], &list).unwrap();
        assert_eq!(all.as_array().unwrap().len(), 1);
        assert_eq!(all[0]["id"], "off@a");
        assert_eq!(all[0]["enabled"], false);
        assert_eq!(all[0]["version"], "2.0");
        assert_eq!(
            handle("caller@a", "get", &[json!("off@a")], &[], &list).unwrap()["name"],
            "off@a name"
        );
        assert_eq!(
            handle("caller@a", "get", &[json!("on@a")], &[], &list).unwrap_err(),
            "No such addon on@a"
        );
        assert!(handle("caller@a", "get", &[json!(1)], &[], &list).is_err());
        assert!(handle("caller@a", "getAll", &[json!(1)], &[], &list).is_err());
        assert!(handle("caller@a", "setEnabled", &[], &[], &list).is_err());
        assert_eq!(handle("off@a", "getSelf", &[], &[], &list).unwrap()["id"], "off@a");
        assert!(handle("caller@a", "getSelf", &[], &[], &list).is_err());
    }
}
