/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The permissions API, which tells an extension which permissions it has, and lets it ask the user for those that its
//! manifest names as optional, and give them up again. The kinds of data that it shares with its developer are
//! permissions of their own, as the data_collection of a permissions object.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions

use libwebcommon_rust::web_extensions::match_pattern::MatchPattern;
use serde_json::{Value, json};

use super::manifest::{MAX_MATCH_PATTERNS, Permissions};
use super::permission_text::{Grants, PermissionGroup, PermissionGroupKind, describe_update, is_silent};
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
    "cookies",
    "idle",
    "menus",
    "scripting",
    "storage",
    "unlimitedStorage",
    "webRequest",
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
    manifest_version: u64,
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
            let Read {
                api,
                origins,
                data_collection,
            } = read(permissions)?;
            if manifest_version == 3
                && api.contains(&"userScripts")
                && (api.iter().any(|name| *name != "userScripts") || !origins.is_empty() || !data_collection.is_empty())
            {
                return Err("Request userScripts on its own".to_owned());
            }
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
            let data_collection: Vec<&str> = data_collection
                .into_iter()
                .filter(|kind| !granted.has_data_collection(kind))
                .collect();
            if let Some(kind) = data_collection.iter().find(|kind| !optional.has_data_collection(kind)) {
                return Err(format!(
                    "Cannot request data collection permission {} since it was not declared in \
                     data_collection_permissions.optional",
                    escape_ui_text(kind)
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
            for kind in data_collection {
                if !missing.has_data_collection(kind) {
                    missing.data_collection.push(kind.to_owned());
                }
            }
            if missing.is_empty() {
                return Ok(Outcome::Answer(Value::Bool(true)));
            }
            Ok(Outcome::Request(missing))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/remove
        // NB: What the extension does not have is left as it is, and the call resolves with true, as in other browsers.
        ("remove", [permissions]) => {
            let Read {
                api,
                origins,
                data_collection,
            } = read(permissions)?;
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
            for kind in data_collection {
                if granted_optional.has_data_collection(kind) {
                    if !removed.has_data_collection(kind) {
                        removed.data_collection.push(kind.to_owned());
                    }
                } else if granted.has_data_collection(kind) {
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
        ("getAll", []) => Ok(Outcome::Answer(to_json(granted))),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/contains
        ("contains", [permissions]) => {
            let Read {
                api,
                origins,
                data_collection,
            } = read(permissions)?;
            Ok(Outcome::Answer(Value::Bool(
                api.iter().all(|name| granted.has(name))
                    && origins.iter().all(|(_, origin)| grants_origin(&granted_hosts, origin))
                    && data_collection.iter().all(|kind| granted.has_data_collection(kind)),
            )))
        }
        _ => Err("Wrong number of arguments".to_owned()),
    }
}

/// Whether the user is asked before the permissions are granted. An origin or a kind of data is always asked for.
pub fn needs_prompt(permissions: &Permissions) -> bool {
    !permissions.hosts.is_empty()
        || !permissions.data_collection.is_empty()
        || permissions
            .api
            .iter()
            .any(|name| !GRANTED_WITHOUT_PROMPT.contains(&name.as_str()) && !is_silent(name))
}

/// What the prompt for the permissions tells the user, in the words of the install prompt: what the extension may do
/// with them that it may not do with those that it has, as two permissions may allow more together. Each permission
/// that those words leave out is shown by its name, so that the prompt never asks for nothing it names.
pub fn prompt_groups(manifest_version: u64, current: &Permissions, permissions: &Permissions) -> Vec<PermissionGroup> {
    if manifest_version == 3 && permissions.has("userScripts") {
        return vec![PermissionGroup {
            kind: PermissionGroupKind::Sensitive,
            lines: vec![super::permission_text::USER_SCRIPTS_WARNING.to_owned()],
        }];
    }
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
    for kind in &granted.data_collection {
        if optional.has_data_collection(kind)
            && !required.has_data_collection(kind)
            && !result.has_data_collection(kind)
        {
            result.data_collection.push(kind.clone());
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
    for kind in &permissions.data_collection {
        if !into.has_data_collection(kind) {
            into.data_collection.push(kind.clone());
        }
    }
}

/// Takes the permissions away from `from`.
pub fn take_away(from: &mut Permissions, permissions: &Permissions) {
    from.api.retain(|name| !permissions.has(name));
    from.hosts.retain(|host| !permissions.hosts.contains(host));
    from.data_collection
        .retain(|kind| !permissions.has_data_collection(kind));
}

/// The permissions as the API gives them, as for permissions.getAll(), permissions.onAdded and permissions.onRemoved,
/// which always have the kinds of data, as in other browsers.
pub fn to_json(permissions: &Permissions) -> Value {
    json!({
        "permissions": permissions.api,
        "origins": permissions.hosts,
        "data_collection": permissions.data_collection,
    })
}

/// The permissions of the JSON that to_json() makes, if it is that. The kinds of data may be missing, as in what was
/// kept before there were any.
pub fn from_json(value: &Value) -> Option<Permissions> {
    let names = |key: &str| -> Option<Vec<String>> {
        match value.get(key).unwrap_or(&Value::Null) {
            Value::Null if key == "data_collection" => Some(Vec::new()),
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
        data_collection: names("data_collection")?,
    })
}

/// The origins of a call, as given and as match patterns.
type Origins<'a> = Vec<(&'a str, MatchPattern)>;

/// What a permissions object names.
struct Read<'a> {
    api: Vec<&'a str>,
    origins: Origins<'a>,
    data_collection: Vec<&'a str>,
}

/// The API permissions, the origins and the kinds of data of a permissions object.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/Permissions
fn read(permissions: &Value) -> Result<Read<'_>, String> {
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
    Ok(Read {
        api,
        origins,
        data_collection: names("data_collection")?,
    })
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
            data_collection: vec!["locationInfo".to_owned()],
        }
    }

    fn optional() -> Permissions {
        Permissions {
            api: vec!["cookies".to_owned(), "tabs".to_owned()],
            hosts: vec!["https://*.example.org/*".to_owned()],
            data_collection: vec!["searchTerms".to_owned(), "technicalAndInteraction".to_owned()],
        }
    }

    fn call(function: &str, arguments: &[Value]) -> Result<Outcome, String> {
        handle(3, &granted(), &optional(), &Permissions::default(), function, arguments)
    }

    fn permissions(api: &[&str], hosts: &[&str]) -> Permissions {
        Permissions {
            api: api.iter().map(|name| (*name).to_owned()).collect(),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            data_collection: Vec::new(),
        }
    }

    fn data_collection(kinds: &[&str]) -> Permissions {
        Permissions {
            data_collection: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            ..Permissions::default()
        }
    }

    #[test]
    fn user_scripts_must_be_requested_on_its_own() {
        let mut declared = optional();
        declared.api.push("userScripts".to_owned());
        let request = |value| handle(3, &granted(), &declared, &Permissions::default(), "request", &[value]);
        for mixed in [
            json!({"permissions": ["userScripts", "tabs"]}),
            json!({"permissions": ["userScripts"], "origins": ["https://example.org/*"]}),
            json!({"permissions": ["userScripts"], "data_collection": ["searchTerms"]}),
        ] {
            assert!(request(mixed.clone()).is_err(), "{mixed}");
        }
        for alone in [
            json!({"permissions": ["userScripts"]}),
            json!({"permissions": ["userScripts", "userScripts"]}),
        ] {
            assert_eq!(request(alone), Ok(Outcome::Request(permissions(&["userScripts"], &[]))));
        }
    }

    #[test]
    fn user_scripts_needs_a_warning_about_unreviewed_scripts() {
        let asked = permissions(&["userScripts"], &[]);
        assert!(needs_prompt(&asked));
        let groups = prompt_groups(3, &granted(), &asked);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, PermissionGroupKind::Sensitive);
        assert!(groups[0].lines[0].contains("nobody may have reviewed"));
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
        let remove = |value: Value| handle(3, &all, &optional(), &granted_optional, "remove", &[value]);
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
        assert!(!needs_prompt(&permissions(
            &["cookies", "scripting", "webRequest"],
            &[]
        )));
        assert!(needs_prompt(&permissions(&["storage", "history"], &[])));
        assert!(needs_prompt(&permissions(&["cookies"], &["https://a.example.org/*"])));
        assert!(needs_prompt(&permissions(&["somethingNew"], &[])));
        assert!(!needs_prompt(&permissions(&["tabGroups", "tabHide"], &[])));
        assert!(needs_prompt(&permissions(&[], &["https://a.example.org/*"])));
    }

    #[test]
    fn a_name_without_words_is_shown_by_itself() {
        let groups = prompt_groups(3, &granted(), &permissions(&["somethingNew"], &[]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].lines, ["somethingNew"]);
    }

    #[test]
    fn the_prompt_tells_what_a_permission_allows_with_those_held() {
        let lines = |current: &[&str], asked: &[&str]| -> Vec<String> {
            prompt_groups(3, &permissions(current, &[]), &permissions(asked, &[]))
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
                json!({ "permissions": ["storage", "tabs"], "origins": ["https://*.example.com/*"],
                    "data_collection": ["locationInfo"] })
            ))
        );
    }

    #[test]
    fn data_collection_is_asked_for_only_as_the_manifest_names_it() {
        let request = |value: Value| call("request", &[value]);
        assert_eq!(
            request(json!({ "data_collection": ["locationInfo"] })),
            Ok(Outcome::Answer(json!(true)))
        );
        assert_eq!(
            request(json!({ "data_collection": ["searchTerms", "locationInfo", "searchTerms"] })),
            Ok(Outcome::Request(data_collection(&["searchTerms"])))
        );
        assert_eq!(
            request(json!({ "data_collection": ["healthInfo"] })),
            Err(
                "Cannot request data collection permission healthInfo since it was not declared in \
                 data_collection_permissions.optional"
                    .to_owned()
            )
        );
        assert!(request(json!({ "data_collection": "searchTerms" })).is_err());
        assert!(needs_prompt(&data_collection(&["technicalAndInteraction"])));
        assert_eq!(
            prompt_groups(3, &granted(), &data_collection(&["searchTerms"]))
                .into_iter()
                .flat_map(|group| group.lines)
                .collect::<Vec<_>>(),
            ["Share search terms with the developer"]
        );
    }

    #[test]
    fn data_collection_is_contained_and_removed_as_permissions_are() {
        let granted_optional = data_collection(&["searchTerms"]);
        let mut all = granted();
        add(&mut all, &granted_optional);
        let call = |function: &str, value: Value| handle(3, &all, &optional(), &granted_optional, function, &[value]);
        assert_eq!(
            call(
                "contains",
                json!({ "data_collection": ["locationInfo", "searchTerms"] })
            ),
            Ok(Outcome::Answer(json!(true)))
        );
        assert_eq!(
            call("contains", json!({ "data_collection": ["technicalAndInteraction"] })),
            Ok(Outcome::Answer(json!(false)))
        );
        assert_eq!(
            call(
                "remove",
                json!({ "data_collection": ["searchTerms", "technicalAndInteraction"] })
            ),
            Ok(Outcome::Remove(granted_optional.clone()))
        );
        assert_eq!(
            call("remove", json!({ "data_collection": ["locationInfo"] })),
            Err("You cannot remove required permissions".to_owned())
        );
        let mut kept = granted_optional.clone();
        kept.data_collection.push("healthInfo".to_owned());
        assert_eq!(grantable(&kept, &optional(), &granted()), granted_optional);
        assert_eq!(from_json(&to_json(&all)), Some(all.clone()));
        assert_eq!(
            from_json(&json!({ "permissions": [], "origins": [] })),
            Some(Permissions::default())
        );
    }
}
