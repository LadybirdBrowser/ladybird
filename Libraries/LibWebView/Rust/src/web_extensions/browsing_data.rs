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

pub(super) fn request(arguments: &[Value]) -> Result<Answer, String> {
    let [Value::Object(options), Value::Object(selected)] = arguments else {
        return Err("Expected browsing data removal options and types".to_owned());
    };
    for (name, value) in selected {
        if !matches!(name.as_str(), "history" | "downloads") || value != true {
            return Err(format!("Unsupported browsing data type: {name}"));
        }
    }
    let history = selected.contains_key("history");
    let downloads = selected.contains_key("downloads");
    let mut since = 0;
    let mut clear = true;
    for (key, value) in options {
        match (key.as_str(), value) {
            ("since" | "originTypes", Value::Null) => {}
            ("since", value) => {
                since = value.as_i64().filter(|n| *n >= 0).ok_or("Invalid timestamp")?;
            }
            ("hostnames" | "cookieStoreId", Value::Null) => {}
            ("hostnames", Value::Array(hosts)) if hosts.is_empty() => clear = false,
            ("hostnames" | "cookieStoreId", _) => {
                return Err("Cannot clear history or downloads by host or cookie store".to_owned());
            }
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

    if !clear || selected.is_empty() {
        return Ok(Answer::Result("null".to_owned()));
    }
    // A history entry holds a count and the last visit time. Removing an entry whose last
    // visit was in a requested range could also forget visits from before that range.
    if history && since != 0 {
        return Err("Cannot clear part of the history".to_owned());
    }
    Ok(Answer::RemoveBrowsingData(
        json!({ "history": history, "downloads": downloads, "since": since }).to_string(),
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
