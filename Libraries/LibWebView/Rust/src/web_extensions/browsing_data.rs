/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Validate the entire removal before clearing anything. In particular, never turn a request to
//! remove data of a subset of sites, stores or times into a request to remove all browsing data.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData

use liburl_rust::url::UrlPart;
use serde_json::{Value, json};

use super::api::Answer;
use super::cookies::{DEFAULT_STORE_ID, PRIVATE_STORE_ID};
use super::parse_url;
use super::tabs::{optional_string, optional_strings};

pub(super) fn request(arguments: &[Value]) -> Result<Answer, String> {
    let [Value::Object(options), Value::Object(selected)] = arguments else {
        return Err("Expected browsing data removal options and types".to_owned());
    };
    for (name, value) in selected {
        if !matches!(
            name.as_str(),
            "cache"
                | "history"
                | "downloads"
                | "cookies"
                | "localStorage"
                | "indexedDB"
                | "serviceWorkers"
                | "cacheStorage"
        ) || value != true
        {
            return Err(format!("Unsupported browsing data type: {name}"));
        }
    }
    let cache = selected.contains_key("cache");
    let history = selected.contains_key("history");
    let downloads = selected.contains_key("downloads");
    let local_storage = selected.contains_key("localStorage");
    let service_workers = selected.contains_key("serviceWorkers");
    let cache_storage = selected.contains_key("cacheStorage");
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
    if let Some(hosts) = &hosts {
        for &host in hosts {
            // A filter can include a port for Web Storage. Accept both :80 and :443 as
            // non-default ports by checking the spelling with both schemes.
            let valid = ["http", "https"].iter().any(|scheme| {
                parse_url(&format!("{scheme}://{host}/")).is_some_and(|url| url.part(UrlPart::Host) == host.as_bytes())
            });
            if host.is_empty() || !valid {
                return Err(format!("Invalid hostname: {host}"));
            }
        }
    }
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
    if (history || downloads) && (hosts.is_some() || store.is_some()) {
        return Err("Cannot clear history or downloads by host or cookie store".to_owned());
    }
    // A history entry holds a count and the last visit time. Removing an entry whose last
    // visit was in a requested range could also forget visits from before that range.
    if history && since != 0 {
        return Err("Cannot clear part of the history".to_owned());
    }
    // Web Storage records access times rather than when a value was created.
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
            "indexedDB": selected.contains_key("indexedDB"),
            "localStorage": local_storage,
            "history": history,
            "downloads": downloads,
            "serviceWorkers": service_workers,
            "since": since,
            "hostnames": hosts,
            "defaultStore": store != Some(PRIVATE_STORE_ID),
            "privateStore": store != Some(DEFAULT_STORE_ID),
        })
        .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_the_entire_request_if_a_filter_or_type_is_unsupported() {
        for options in [
            json!({"since": 100}),
            json!({"since": -1}),
            json!({"origins": ["https://example.com"]}),
            json!({"hostnames": ["example.com"]}),
            json!({"cookieStoreId": "firefox-private"}),
            json!({"originTypes": {"unprotectedWeb": true, "extension": true}}),
        ] {
            assert!(request(&[options, json!({"history": true, "downloads": true})]).is_err());
        }
        assert!(request(&[json!({}), json!({"history": true, "passwords": true})]).is_err());
        assert!(request(&[json!({}), json!({"history": "true"})]).is_err());
    }

    #[test]
    fn check_the_whole_cookie_selection_before_removal() {
        for options in [
            json!({"hostnames": ["example.org", ""]}),
            json!({"hostnames": ["example.org", "https://example.com/"]}),
            json!({"hostnames": "example.org"}),
            json!({"cookieStoreId": "other"}),
        ] {
            assert!(request(&[options, json!({"cookies": true})]).is_err());
        }
        let filter = json!({"hostnames": ["example.org"], "cookieStoreId": "firefox-private"});
        assert!(request(&[filter.clone(), json!({"cookies": true, "history": true})]).is_err());
        assert!(request(&[filter.clone(), json!({"cookies": true, "downloads": true})]).is_err());
        let Ok(Answer::RemoveBrowsingData(data)) = request(&[filter.clone(), json!({"cookies": true})]) else {
            panic!("Expected cookie removal");
        };
        let removal: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(removal["hostnames"], filter["hostnames"]);
        assert_eq!(removal["defaultStore"], false);
        assert_eq!(removal["privateStore"], true);
    }

    #[test]
    fn reject_a_partial_web_storage_clear_before_removing_cookies() {
        let selection = json!({"cookies": true, "localStorage": true});
        for filter in [
            json!({"since": 100}),
            json!({"hostnames": ["example.org", "example.org:65536"]}),
        ] {
            assert!(request(&[filter, selection.clone()]).is_err());
        }
        let hosts = json!({"hostnames": ["example.org:80", "[::1]:443", "example.com:1234"]});
        assert!(request(&[hosts, selection]).is_ok());
    }

    #[test]
    fn reject_a_cookie_store_filter_before_clearing_workers_or_cookies() {
        for name in ["serviceWorkers", "cacheStorage"] {
            let filter = json!({"cookieStoreId": "firefox-default"});
            assert!(request(&[filter, json!({"cookies": true, (name): true})]).is_err());
        }
    }

    #[test]
    fn reject_unsupported_cache_filters_before_clearing_other_data() {
        let selection = json!({"cache": true, "cookies": true});
        for filter in [
            json!({"since": 1}),
            json!({"hostnames": ["example.com"]}),
            json!({"cookieStoreId": "firefox-default"}),
        ] {
            assert!(request(&[filter, selection.clone()]).is_err());
        }
    }

    #[test]
    fn an_empty_selection_is_a_no_op() {
        for options in [
            json!({"hostnames": []}),
            json!({"originTypes": {}}),
            json!({"originTypes": {"unprotectedWeb": false}}),
        ] {
            assert!(matches!(
                request(&[options, json!({"history": true})]),
                Ok(Answer::Result(_))
            ));
        }
        assert!(matches!(request(&[json!({}), json!({})]), Ok(Answer::Result(_))));
    }
}
