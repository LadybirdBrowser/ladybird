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

pub(super) fn request(function: &str, arguments: &[Value]) -> Result<Answer, String> {
    let (options, cache, cookies) = match (function, arguments) {
        ("removeCache", [Value::Object(options)]) => (options, true, false),
        ("removeCookies", [Value::Object(options)]) => (options, false, true),
        ("remove", [Value::Object(options), Value::Object(selected)]) => {
            for (name, value) in selected {
                if !matches!(name.as_str(), "cache" | "cookies") || value != true {
                    return Err(format!("Unsupported browsing data type: {name}"));
                }
            }
            (
                options,
                selected.contains_key("cache"),
                selected.contains_key("cookies"),
            )
        }
        _ => return Err("Expected browsing data removal options".to_owned()),
    };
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
    if !clear || (!cache && !cookies) || hosts.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Answer::Result("null".to_owned()));
    }
    // A WebContent process can currently only clear its entire in-memory cache.
    if cache && (since != 0 || hosts.is_some() || store.is_some()) {
        return Err("Cannot clear part of the cache".to_owned());
    }
    Ok(Answer::RemoveBrowsingData(
        json!({
            "cache": cache,
            "cookies": cookies,
            "since": since,
            "hostnames": hosts,
            "defaultStore": store != Some(PRIVATE_STORE_ID),
            "privateStore": store != Some(DEFAULT_STORE_ID),
        })
        .to_string(),
    ))
}
