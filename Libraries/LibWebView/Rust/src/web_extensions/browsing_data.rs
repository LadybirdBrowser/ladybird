/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Validate the entire removal before clearing anything. In particular, never turn a request to
//! remove data of a subset of sites, stores or times into a request to remove all browsing data.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData

use serde_json::{Value, json};

use super::api::Answer;
use super::cookies::{DEFAULT_STORE_ID, PRIVATE_STORE_ID};
use super::tabs::{optional_string, optional_strings};

pub(super) fn request(arguments: &[Value]) -> Result<Answer, String> {
    let [Value::Object(options), Value::Object(selected)] = arguments else {
        return Err("Expected browsing data removal options and types".to_owned());
    };
    for (name, value) in selected {
        if !matches!(
            name.as_str(),
            "cache"
                | "cacheStorage"
                | "cookies"
                | "downloads"
                | "history"
                | "indexedDB"
                | "localStorage"
                | "serviceWorkers"
        ) || value != true
        {
            return Err(format!("Unsupported browsing data type: {name}"));
        }
    }
    let cache = selected.contains_key("cache");
    let cache_storage = selected.contains_key("cacheStorage");
    let downloads = selected.contains_key("downloads");
    let history = selected.contains_key("history");
    let local_storage = selected.contains_key("localStorage");
    let service_workers = selected.contains_key("serviceWorkers");
    let mut since = 0;
    let mut clear = true;
    for (key, value) in options {
        match (key.as_str(), value) {
            ("since" | "originTypes", Value::Null) => {}
            ("since", value) => {
                since = value.as_i64().filter(|n| *n >= 0).ok_or("Invalid timestamp")?;
            }
            ("hostnames" | "cookieStoreId", _) => {}
            ("originTypes", Value::Object(types)) => {
                // With no originTypes filter, ordinary sites are selected by default.
                // With a filter, only clear the data of explicitly selected types.
                clear &= types.get("unprotectedWeb").and_then(Value::as_bool) == Some(true);
                for (name, enabled) in types {
                    match (name.as_str(), enabled) {
                        ("unprotectedWeb", Value::Bool(_) | Value::Null)
                        | ("extension" | "protectedWeb", Value::Bool(false) | Value::Null) => {}
                        _ => return Err(format!("Unsupported origin type: {name}")),
                    }
                }
            }
            _ => return Err(format!("Unsupported browsing data filter: {key}")),
        }
    }

    let hosts = optional_strings(options, "hostnames")?;
    let store = optional_string(options, "cookieStoreId")?;
    if let Some(id) = store
        && !matches!(id, DEFAULT_STORE_ID | PRIVATE_STORE_ID)
    {
        return Err(format!("Invalid cookieStoreId: {id}"));
    }
    if !clear || selected.is_empty() || hosts.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Answer::Result("null".to_owned()));
    }
    // HTTP cache clearing selects whole top-level site partitions in each visible session.
    if cache && (since != 0 || hosts.is_some() || store.is_some()) {
        return Err("Cannot clear part of the cache".to_owned());
    }
    if downloads && (hosts.is_some() || store.is_some()) {
        return Err("Cannot clear downloads by host or cookie store".to_owned());
    }
    // A history entry holds a count and the last visit time. Removing an entry whose last
    // visit was in a requested range could also forget visits from before that range.
    if history && (since != 0 || hosts.is_some() || store.is_some()) {
        return Err("Cannot clear part of the history".to_owned());
    }
    // Web Storage records access times, not when a value was created.
    if local_storage && since != 0 {
        return Err("Cannot clear Web Storage by time".to_owned());
    }
    if (service_workers || cache_storage) && store.is_some() {
        return Err("Cannot clear service workers or Cache Storage by cookie store".to_owned());
    }
    Ok(Answer::RemoveBrowsingData(
        json!({
            "cache": cache,
            "cacheStorage": cache_storage,
            "cookies": selected.contains_key("cookies"),
            "downloads": downloads,
            "history": history,
            "indexedDB": selected.contains_key("indexedDB"),
            "localStorage": local_storage,
            "serviceWorkers": service_workers,
            "since": since,
            "hostnames": hosts,
            "defaultStore": store != Some(PRIVATE_STORE_ID),
            "privateStore": store != Some(DEFAULT_STORE_ID),
        })
        .to_string(),
    ))
}
