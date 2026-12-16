/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcrypto_rust::{ShaHashKind, sha_digest};
use liburl_rust::url::{ExcludeFragment, form_urlencoded};
use serde_json::{Value, json};

use super::parse_url;

fn identity_hash(id: &str) -> Option<String> {
    let digest = sha_digest(ShaHashKind::Sha1, id.as_bytes()).ok()?;
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn base_url(hash: &str) -> String {
    format!("https://{hash}.extensions.allizom.org/")
}

pub fn redirect_url(id: &str) -> Option<String> {
    Some(base_url(&identity_hash(id)?))
}

pub fn launch(id: &str, arguments: &[Value]) -> Result<String, String> {
    let [Value::Object(details)] = arguments else {
        return Err("Expected the details of a sign-in request".to_owned());
    };
    let url = details
        .get("url")
        .and_then(Value::as_str)
        .and_then(parse_url)
        .filter(|url| matches!(url.scheme(), "http" | "https") && !url.includes_credentials())
        .ok_or("details.url is invalid")?;
    let interactive = match details.get("interactive") {
        None => false,
        Some(Value::Bool(value)) => *value,
        _ => return Err("Expected a boolean for interactive".to_owned()),
    };
    let hash = identity_hash(id).ok_or("Could not compute the extension identifier")?;
    let base = base_url(&hash);
    let loopback = format!("http://127.0.0.1/mozoauth2/{hash}");
    let query = form_urlencoded::parse(url.query().unwrap_or_default().as_bytes());
    let redirect = match query.iter().find(|(key, _)| key == "redirect_uri") {
        Some((_, text)) if !text.is_empty() => {
            let parsed = parse_url(text).ok_or("redirect_uri is invalid")?;
            let target = parsed.serialize(ExcludeFragment::No);
            if !target.starts_with(&base) && !target.starts_with(&loopback) {
                return Err("redirect_uri not allowed".to_owned());
            }
            target.to_owned()
        }
        _ => base,
    };
    Ok(json!({
        "url": url.serialize(ExcludeFragment::No),
        "redirect": redirect,
        "interactive": interactive,
    })
    .to_string())
}
