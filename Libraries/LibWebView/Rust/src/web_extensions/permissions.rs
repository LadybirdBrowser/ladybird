/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The permissions API, which tells an extension which permissions it has, and lets it ask the user for those that its
//! manifest names as optional, and give them up again.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions

use libwebcommon_rust::web_extensions::match_pattern::MatchPattern;
use serde_json::{Value, json};

use super::manifest::{MAX_MATCH_PATTERNS, Permissions};
use super::permission_text::{Grants, PermissionGroup, PermissionGroupKind, describe_update};
use super::ui_text::escape_ui_text;

/// The most API permissions or origins that are granted at run time, as many as a manifest may name.
pub const MAX_GRANTED: usize = MAX_MATCH_PATTERNS;

/// The most API permissions or origins that a call names: those that the manifest requires and those granted at run
/// time, so that a call can name all of those that getAll() gives.
const MAX_NAMES: usize = MAX_MATCH_PATTERNS + MAX_GRANTED;

/// The longest API permission or origin that is granted at run time. A manifest names none longer that is used.
pub const MAX_NAME_LENGTH: usize = 2048;

// INTEROP: The optional API permissions that are granted without asking the user, as other browsers grant those that
//          they have no words for. This is a short list of those, so that every other name is shown to the user.
const GRANTED_WITHOUT_PROMPT: &[&str] = &[
    "activeTab",
    "alarms",
    "contextMenus",
    "idle",
    "menus",
    "storage",
    "unlimitedStorage",
];

/// What a call of the permissions API asks the browser to do.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The call resolves with the JSON.
    Answer(Value),
    /// permissions.request(): the extension asks for these permissions, which it does not have yet.
    Request(Permissions),
    /// permissions.remove(): the extension gives up these optional permissions that it was granted, and the call
    /// resolves with true.
    Remove(Permissions),
}

/// Runs the function of the permissions API with its arguments, given the permissions that the extension has, those
/// that its manifest names as optional, and those of the optional ones that it was granted.
pub fn handle(
    granted: &Permissions,
    optional: &Permissions,
    granted_optional: &Permissions,
    function: &str,
    arguments: &[Value],
) -> Result<Outcome, String> {
    // NB: The host permissions are parsed once for all the origins of a call.
    let granted_hosts = parsed_hosts(granted);
    match (function, arguments) {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/request
        ("request", [permissions]) => {
            let (api, origins) = read(permissions)?;
            // NB: What the extension has already is granted again, also if the manifest asks for it as required, as
            //     other browsers do for the host permissions of Manifest V3.
            let api: Vec<&str> = api.into_iter().filter(|name| !granted.has(name)).collect();
            let origins: Origins = origins
                .into_iter()
                .filter(|(_, origin)| !grants_origin(&granted_hosts, origin))
                .collect();
            let optional_hosts = parsed_hosts(optional);
            if let Some(name) = api.iter().find(|name| !optional.has(name)) {
                return Err(format!(
                    "Cannot request permission {} since it was not declared in optional_permissions",
                    escape_ui_text(name)
                ));
            }
            if let Some((text, _)) = origins
                .iter()
                .find(|(_, origin)| !grants_origin(&optional_hosts, origin))
            {
                return Err(format!(
                    "Cannot request origin permission for {} since it was not declared in the manifest",
                    escape_ui_text(text)
                ));
            }
            let mut missing = Permissions::default();
            for name in api {
                if !missing.has(name) {
                    missing.api.push(name.to_owned());
                }
            }
            for (text, _) in &origins {
                if !missing.hosts.iter().any(|host| host == text) {
                    missing.hosts.push((*text).to_owned());
                }
            }
            if missing.api.is_empty() && missing.hosts.is_empty() {
                return Ok(Outcome::Answer(Value::Bool(true)));
            }
            Ok(Outcome::Request(missing))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/remove
        // NB: What the extension does not have is left as it is, and the call resolves with true, as in other browsers.
        ("remove", [permissions]) => {
            let (api, origins) = read(permissions)?;
            let mut removed = Permissions::default();
            for name in api {
                if granted_optional.has(name) {
                    if !removed.has(name) {
                        removed.api.push(name.to_owned());
                    }
                } else if granted.has(name) {
                    return Err("You cannot remove required permissions".to_owned());
                }
            }
            let granted_optional_hosts = parsed_hosts(granted_optional);
            for (_, origin) in &origins {
                // NB: The granted origins that the origin covers go with it. A part of a granted origin cannot be given
                //     up by itself, so the granted one stays.
                let covered: Vec<&String> = granted_optional
                    .hosts
                    .iter()
                    .filter(|host| MatchPattern::parse(host).is_ok_and(|host| origin.grants_hosts_of(&host)))
                    .collect();
                if covered.is_empty() {
                    if !grants_origin(&granted_optional_hosts, origin) && grants_origin(&granted_hosts, origin) {
                        return Err("You cannot remove required permissions".to_owned());
                    }
                    continue;
                }
                for host in covered {
                    if !removed.hosts.contains(host) {
                        removed.hosts.push(host.clone());
                    }
                }
            }
            Ok(Outcome::Remove(removed))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/getAll
        ("getAll", []) => Ok(Outcome::Answer(
            json!({ "permissions": granted.api, "origins": granted.hosts }),
        )),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/contains
        ("contains", [permissions]) => {
            let (api, origins) = read(permissions)?;
            Ok(Outcome::Answer(Value::Bool(
                api.iter().all(|name| granted.has(name))
                    && origins.iter().all(|(_, origin)| grants_origin(&granted_hosts, origin)),
            )))
        }
        _ => Err("Wrong number of arguments".to_owned()),
    }
}

/// Whether the user is asked before the permissions are granted. An origin is always asked for.
pub fn needs_prompt(permissions: &Permissions) -> bool {
    !permissions.hosts.is_empty()
        || permissions
            .api
            .iter()
            .any(|name| !GRANTED_WITHOUT_PROMPT.contains(&name.as_str()))
}

/// What the prompt for the permissions tells the user, in the words of the install prompt: what the extension may do
/// with them that it may not do with those that it has, as two permissions may allow more together. Each permission
/// that those words leave out is shown by its name, so that the prompt never asks for nothing it names.
pub fn prompt_groups(current: &Permissions, permissions: &Permissions) -> Vec<PermissionGroup> {
    let mut resulting = current.clone();
    add(&mut resulting, permissions);
    let (mut groups, _) = describe_update(&Grants::of_permissions(&resulting), &Grants::of_permissions(current));
    if groups.is_empty() {
        groups.push(PermissionGroup {
            kind: PermissionGroupKind::Unknown,
            lines: permissions.api.iter().map(|name| escape_ui_text(name)).collect(),
        });
    }
    groups
}

/// Of the permissions that were granted at run time, those that the extension may still be granted: those that the
/// manifest names as optional, as a new version may no longer name some, that it does not have already, each once,
/// and no more than a manifest may name.
pub fn grantable(granted: &Permissions, optional: &Permissions, required: &Permissions) -> Permissions {
    let optional_hosts = parsed_hosts(optional);
    let mut result = Permissions::default();
    for name in &granted.api {
        if name.len() <= MAX_NAME_LENGTH
            && optional.has(name)
            && !required.has(name)
            && !result.has(name)
            && result.api.len() < MAX_GRANTED
        {
            result.api.push(name.clone());
        }
    }
    for host in &granted.hosts {
        let is_grantable = host.len() <= MAX_NAME_LENGTH
            && MatchPattern::parse(host).is_ok_and(|pattern| grants_origin(&optional_hosts, &pattern))
            && !required.hosts.contains(host)
            && !result.hosts.contains(host)
            && result.hosts.len() < MAX_GRANTED;
        if is_grantable {
            result.hosts.push(host.clone());
        }
    }
    result
}

/// Adds the permissions to those of `into` that it does not have.
pub fn add(into: &mut Permissions, permissions: &Permissions) {
    for name in &permissions.api {
        if !into.has(name) {
            into.api.push(name.clone());
        }
    }
    for host in &permissions.hosts {
        if !into.hosts.contains(host) {
            into.hosts.push(host.clone());
        }
    }
}

/// Takes the permissions away from `from`.
pub fn take_away(from: &mut Permissions, permissions: &Permissions) {
    from.api.retain(|name| !permissions.has(name));
    from.hosts.retain(|host| !permissions.hosts.contains(host));
}

/// The permissions as the API gives them, as for permissions.onAdded and permissions.onRemoved.
pub fn to_json(permissions: &Permissions) -> Value {
    json!({ "permissions": permissions.api, "origins": permissions.hosts })
}

/// The permissions of the JSON that to_json() makes, if it is that.
pub fn from_json(value: &Value) -> Option<Permissions> {
    let names = |key: &str| -> Option<Vec<String>> {
        match value.get(key)? {
            Value::Array(names) if names.len() <= MAX_NAMES => names
                .iter()
                .map(|name| {
                    name.as_str()
                        .filter(|name| name.len() <= MAX_NAME_LENGTH)
                        .map(str::to_owned)
                })
                .collect(),
            _ => None,
        }
    };
    Some(Permissions {
        api: names("permissions")?,
        hosts: names("origins")?,
    })
}

/// The origins of a call, as given and as match patterns.
type Origins<'a> = Vec<(&'a str, MatchPattern)>;

/// The API permissions and the origins of a permissions object.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/Permissions
fn read(permissions: &Value) -> Result<(Vec<&str>, Origins<'_>), String> {
    let Value::Object(permissions) = permissions else {
        return Err("The permissions are not an object".to_owned());
    };
    let names = |key: &str| -> Result<Vec<&str>, String> {
        match permissions.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(names)) if names.len() > MAX_NAMES => Err(format!("The {key} are more than {MAX_NAMES}")),
            Some(Value::Array(names)) => names
                .iter()
                .map(|name| match name.as_str() {
                    Some(name) if name.len() > MAX_NAME_LENGTH => Err(format!("The {key} are too long")),
                    Some(name) => Ok(name),
                    None => Err(format!("The {key} are not strings")),
                })
                .collect(),
            Some(_) => Err(format!("The {key} are not a list of strings")),
        }
    };
    let api = names("permissions")?;
    let origins = names("origins")?
        .into_iter()
        .map(|origin| {
            MatchPattern::parse(origin)
                .map(|pattern| (origin, pattern))
                .map_err(|_| "An origin is not a match pattern".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((api, origins))
}

/// The host permissions as match patterns. A host permission that is not valid grants nothing.
fn parsed_hosts(permissions: &Permissions) -> Vec<MatchPattern> {
    permissions
        .hosts
        .iter()
        .filter_map(|host| MatchPattern::parse(host).ok())
        .collect()
}

/// Whether the host permissions grant the hosts of the match pattern, which grants nothing if it is not valid.
pub fn grant_hosts_of(permissions: &Permissions, pattern: &str) -> bool {
    MatchPattern::parse(pattern).is_ok_and(|pattern| grants_origin(&parsed_hosts(permissions), &pattern))
}

/// Whether the host permissions grant the hosts of the origin.
fn grants_origin(hosts: &[MatchPattern], origin: &MatchPattern) -> bool {
    hosts.iter().any(|host| host.grants_hosts_of(origin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted() -> Permissions {
        Permissions {
            api: vec!["storage".to_owned(), "tabs".to_owned()],
            hosts: vec!["https://*.example.com/*".to_owned()],
        }
    }

    fn optional() -> Permissions {
        Permissions {
            api: vec!["cookies".to_owned(), "tabs".to_owned()],
            hosts: vec!["https://*.example.org/*".to_owned()],
        }
    }

    fn call(function: &str, arguments: &[Value]) -> Result<Outcome, String> {
        handle(&granted(), &optional(), &Permissions::default(), function, arguments)
    }

    fn permissions(api: &[&str], hosts: &[&str]) -> Permissions {
        Permissions {
            api: api.iter().map(|name| (*name).to_owned()).collect(),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
        }
    }

    #[test]
    fn a_request_asks_only_for_what_the_extension_does_not_have() {
        let request = |value: Value| call("request", &[value]);
        // NB: What the extension has as required is granted again too.
        assert_eq!(
            request(json!({ "permissions": ["storage"], "origins": ["https://a.example.com/*"] })),
            Ok(Outcome::Answer(json!(true)))
        );
        assert_eq!(
            request(json!({ "permissions": ["tabs"] })),
            Ok(Outcome::Answer(json!(true)))
        );
        assert_eq!(
            request(json!({ "permissions": ["cookies", "tabs"], "origins": ["https://a.example.org/*"] })),
            Ok(Outcome::Request(permissions(
                &["cookies"],
                &["https://a.example.org/*"]
            )))
        );
    }

    #[test]
    fn a_request_for_what_the_manifest_does_not_name_as_optional_is_refused() {
        let request = |value: Value| call("request", &[value]);
        assert!(request(json!({ "permissions": ["history"] })).is_err());
        assert!(request(json!({ "origins": ["https://example.net/*"] })).is_err());
        assert!(request(json!({ "origins": ["*://*.example.org/*"] })).is_err());
    }

    #[test]
    fn only_granted_optional_permissions_are_removed() {
        let granted_optional = permissions(&["cookies"], &["https://*.example.org/*"]);
        let mut all = granted();
        add(&mut all, &granted_optional);
        let remove = |value: Value| handle(&all, &optional(), &granted_optional, "remove", &[value]);
        assert_eq!(
            remove(json!({ "permissions": ["cookies", "history"], "origins": ["https://*.example.org/*"] })),
            Ok(Outcome::Remove(granted_optional.clone()))
        );
        assert!(remove(json!({ "permissions": ["storage"] })).is_err());
        assert!(remove(json!({ "origins": ["https://a.example.com/*"] })).is_err());
        assert_eq!(
            remove(json!({ "origins": ["https://a.example.org/*"] })),
            Ok(Outcome::Remove(Permissions::default()))
        );
    }

    #[test]
    fn contains_asks_for_every_permission_and_origin() {
        let contains = |value: Value| call("contains", &[value]);
        assert_eq!(contains(json!({})), Ok(Outcome::Answer(json!(true))));
        assert_eq!(
            contains(json!({ "permissions": ["storage", "cookies"] })),
            Ok(Outcome::Answer(json!(false)))
        );
        assert_eq!(
            contains(json!({ "origins": ["https://a.example.com/*"] })),
            Ok(Outcome::Answer(json!(true)))
        );
        assert!(contains(json!({ "origins": ["not a pattern"] })).is_err());
        assert!(contains(json!({ "permissions": [1] })).is_err());
        assert!(contains(json!("storage")).is_err());
    }

    #[test]
    fn a_call_names_no_more_than_an_extension_may_have() {
        let origins: Vec<String> = (0..=MAX_NAMES)
            .map(|index| format!("https://a{index}.example.com/*"))
            .collect();
        assert_eq!(
            call("contains", &[json!({ "origins": origins })]),
            Err(format!("The origins are more than {MAX_NAMES}"))
        );
        // NB: What getAll() gives with as many required and granted origins as there may be is not too many.
        assert!(call("contains", &[json!({ "origins": &origins[..MAX_NAMES] })]).is_ok());
        let long = "a".repeat(MAX_NAME_LENGTH + 1);
        assert!(call("request", &[json!({ "permissions": [long] })]).is_err());
    }

    #[test]
    fn origins_always_prompt_and_only_listed_names_do_not() {
        assert!(!needs_prompt(&permissions(&["storage", "alarms"], &[])));
        assert!(needs_prompt(&permissions(&["storage", "cookies"], &[])));
        assert!(needs_prompt(&permissions(&["somethingNew"], &[])));
        assert!(needs_prompt(&permissions(&[], &["https://a.example.org/*"])));
    }

    #[test]
    fn a_name_without_words_is_shown_by_itself() {
        let groups = prompt_groups(&granted(), &permissions(&["somethingNew"], &[]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].lines, ["somethingNew"]);
    }

    #[test]
    fn the_prompt_tells_what_a_permission_allows_with_those_held() {
        let lines = |current: &[&str], asked: &[&str]| -> Vec<String> {
            prompt_groups(&permissions(current, &[]), &permissions(asked, &[]))
                .into_iter()
                .flat_map(|group| group.lines)
                .collect()
        };
        let together = lines(&[], &["webRequest", "webRequestBlocking"]);
        assert_eq!(lines(&["webRequestBlocking"], &["webRequest"]), together);
        assert_ne!(lines(&[], &["webRequest"]), together);
    }

    #[test]
    fn grants_are_kept_only_while_the_manifest_names_them_as_optional() {
        let stored = permissions(
            &["cookies", "history", "tabs", "cookies"],
            &["https://a.example.org/*", "https://example.net/*", "not a pattern"],
        );
        assert_eq!(
            grantable(&stored, &optional(), &granted()),
            permissions(&["cookies"], &["https://a.example.org/*"])
        );
    }

    #[test]
    fn get_all_gives_the_granted_permissions() {
        assert_eq!(
            call("getAll", &[]),
            Ok(Outcome::Answer(
                json!({ "permissions": ["storage", "tabs"], "origins": ["https://*.example.com/*"] })
            ))
        );
    }
}
