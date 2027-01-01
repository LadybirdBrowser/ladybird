/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The settings of the browser that extensions read through the privacy, proxy and browserSettings APIs. Each tells what the
//! browser does. An extension may control the few that the browser fully honors for each value it accepts.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/privacy
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserSettings

use std::cell::RefCell;

use libhttp_rust::proxy::ProxyConfiguration;
use serde_json::{Value, json};

use super::manifest::Permissions;
use super::proxy;

/// What the user chose in the settings of the browser. The Hub supplies these before an extension
/// starts and whenever the user changes them. Both get() and onChange read the same values.
#[derive(PartialEq)]
pub struct UserSettings {
    /// Whether the content blocker blocks, which the settings and an option of the command line can turn off.
    pub content_blocking: bool,
    pub global_privacy_control: bool,
    pub homepage: String,
    pub vertical_tabs: bool,
    /// "light", "dark" or "auto", for the color scheme that pages are shown in.
    pub color_scheme: String,
    /// Whether the HTTP memory cache or the HTTP disk cache is on, which options of the command line can turn off.
    pub cache_enabled: bool,
}

/// The namespaces of settings, each with the permission that it needs and the names of its settings.
// NB: A setting that the browser cannot tell is left out, as other browsers leave out those they do not have.
const NAMESPACES: [(&str, &str, &[&str]); 5] = [
    ("proxy", "proxy", &["settings"]),
    (
        "privacy.network",
        "privacy",
        &[
            "networkPredictionEnabled",
            "peerConnectionEnabled",
            "webRTCIPHandlingPolicy",
            "webRTCMultipleRoutesEnabled",
            "webRTCNonProxiedUdpEnabled",
            "httpsOnlyMode",
            "globalPrivacyControl",
        ],
    ),
    (
        "privacy.services",
        "privacy",
        &[
            "alternateErrorPagesEnabled",
            "autofillAddressEnabled",
            "autofillCreditCardEnabled",
            "autofillEnabled",
            "passwordSavingEnabled",
            "safeBrowsingEnabled",
            "safeBrowsingExtendedReportingEnabled",
            "spellingServiceEnabled",
        ],
    ),
    (
        "privacy.websites",
        "privacy",
        &[
            "hyperlinkAuditingEnabled",
            "referrersEnabled",
            "thirdPartyCookiesAllowed",
            "doNotTrackEnabled",
            "resistFingerprinting",
            "firstPartyIsolate",
            "topicsEnabled",
            "fledgeEnabled",
            "adMeasurementEnabled",
            "relatedWebsiteSetsEnabled",
            "trackingProtectionMode",
        ],
    ),
    (
        "browserSettings",
        "browserSettings",
        &[
            "allowPopupsForUserEvents",
            "cacheEnabled",
            "closeTabsByDoubleClick",
            "contextMenuShowEvent",
            "ftpProtocolEnabled",
            "homepageOverride",
            "imageAnimationBehavior",
            "newTabPageOverride",
            "newTabPosition",
            "openBookmarksInNewTabs",
            "openSearchResultsInNewTabs",
            "openUrlbarResultsInNewTabs",
            "webNotificationsDisabled",
            "overrideDocumentColors",
            "overrideContentColorScheme",
            "useDocumentFonts",
            "zoomFullPage",
            "zoomSiteSpecific",
            "verticalTabs",
        ],
    ),
];

/// The names of the settings of each namespace that the extension may read, for the bootstrap of its pages.
pub fn names(permissions: &Permissions) -> Value {
    let mut names = serde_json::Map::new();
    for (namespace, permission, settings) in NAMESPACES {
        if permissions.has(permission) {
            names.insert(namespace.to_owned(), json!(settings));
        }
    }
    Value::Object(names)
}

/// Whether the function is one of a setting.
pub fn is_function(function: &str) -> bool {
    matches!(function, "get" | "set" | "clear")
}

/// Whether the namespace is one of settings.
pub fn is_namespace(namespace: &str) -> bool {
    NAMESPACES.iter().any(|(name, _, _)| *name == namespace)
}

fn value(namespace: &str, name: &str) -> Option<Value> {
    controllable_value(namespace, name).or_else(|| {
        CONTROLLED.with_borrow(|settings| settings.user.as_ref().map(|user| user_value(namespace, name, user)))
    })
}

fn user_value(namespace: &str, name: &str, user: &UserSettings) -> Value {
    match (namespace, name) {
        ("privacy.network", "peerConnectionEnabled") => json!(true),
        ("privacy.network", "webRTCMultipleRoutesEnabled" | "webRTCNonProxiedUdpEnabled") => json!(true),
        ("privacy.network", "httpsOnlyMode") => json!("never"),
        ("privacy.network", "globalPrivacyControl") => json!(user.global_privacy_control),
        ("privacy.websites", "referrersEnabled") => json!(true),
        // NB: The content blocker blocks the requests of trackers.
        ("privacy.websites", "trackingProtectionMode") => {
            json!(if user.content_blocking { "always" } else { "never" })
        }
        // NB: The pop-up blocker, which the user can turn off, never blocks a pop-up that a user event opens.
        ("browserSettings", "allowPopupsForUserEvents") => json!(true),
        ("browserSettings", "cacheEnabled") => json!(user.cache_enabled),
        // NB: EventHandler::handle_mousedown() opens the context menu on every platform.
        ("browserSettings", "contextMenuShowEvent") => json!("mousedown"),
        // NB: The Home action of the UI loads the new tab page.
        ("browserSettings", "homepageOverride") => json!(user.homepage),
        ("browserSettings", "imageAnimationBehavior") => json!("normal"),
        // NB: The UI opens a tab that a page opens after the current tab, and a new tab of the user at the end.
        ("browserSettings", "newTabPosition") => json!("relatedAfterCurrent"),
        ("browserSettings", "overrideDocumentColors") => json!("never"),
        ("browserSettings", "overrideContentColorScheme") => json!(user.color_scheme),
        ("browserSettings", "useDocumentFonts" | "zoomFullPage" | "zoomSiteSpecific") => json!(true),
        ("browserSettings", "verticalTabs") => json!(user.vertical_tabs),
        _ => json!(false),
    }
}

/// Runs get(), set() or clear() of a setting of the namespace, with its arguments: the name of the setting, then the
/// details of the call.
pub fn handle(
    extension_id: &str,
    namespace: &str,
    function: &str,
    arguments: &[Value],
    permissions: &Permissions,
) -> Result<Value, String> {
    let Some((_, permission, settings)) = NAMESPACES.iter().find(|(name, _, _)| *name == namespace) else {
        return Err(format!("{namespace}.{function}() is not supported"));
    };
    if !permissions.has(permission) {
        return Err(format!("The extension does not have the {permission} permission"));
    }
    let [Value::String(name), details] = arguments else {
        return Err("The arguments are not a setting and its details".to_owned());
    };
    if !settings.contains(&name.as_str()) {
        return Err(format!("{namespace}.{name} is not a setting"));
    }
    if !details.is_null() && !details.is_object() {
        return Err("The details are not an object".to_owned());
    }
    let controllable = CONTROLLABLE
        .iter()
        .find(|(setting, _)| *setting == (namespace, name.as_str()));
    if matches!(function, "set" | "clear") && controllable.is_some() {
        match details.get("scope").and_then(Value::as_str) {
            None | Some("regular") => {}
            Some(scope) => return Err(format!("The browser does not support the {scope} settings scope")),
        }
    }
    match (function, controllable) {
        ("get", _) => Ok(json!({
            "value": value(namespace, name).ok_or("The settings of the browser are not known")?,
            // Private windows inherit the value, but extensions can't set a private override.
            "levelOfControl": if details.get("incognito") == Some(&Value::Bool(true)) {
                "not_controllable"
            } else {
                level_of_control(extension_id, namespace, name)
            },
        })),
        // NB: The other browser resolves with false for a setting that no extension may control.
        ("set" | "clear", None) => Ok(json!(false)),
        ("set", Some((_, accept))) => {
            let value = accept(details.get("value").unwrap_or(&Value::Null))?;
            CONTROLLED.with_borrow_mut(|controlled| controlled.set(extension_id, namespace, name, value));
            Ok(json!(
                level_of_control(extension_id, namespace, name) == "controlled_by_this_extension"
            ))
        }
        ("clear", Some(_)) => {
            let had = CONTROLLED.with_borrow_mut(|controlled| controlled.clear(extension_id, namespace, name));
            Ok(json!(had))
        }
        _ => Err(format!("{namespace}.{name}.{function}() is not supported")),
    }
}

/// The settings that an extension may control, each with what checks a value and gives the one to keep: only one that the
/// browser fully honors is accepted.
type Accept = fn(&Value) -> Result<Value, String>;
const CONTROLLABLE: [((&str, &str), Accept); 4] = [
    (("proxy", "settings"), proxy::parse_settings),
    // NB: The browser makes no speculative connection or lookup while this is false: no preconnect, dns-prefetch or
    //     prefetch link, also none that the speculative parser finds.
    (("privacy.network", "networkPredictionEnabled"), |value| {
        value
            .is_boolean()
            .then(|| value.clone())
            .ok_or_else(|| "The value is not a boolean".to_owned())
    }),
    // NB: WebRTC cannot use a proxy, so it gets no network with "proxy_only". Every other policy limits the routes or the
    //     interfaces that it may use, which the browser cannot do.
    (("privacy.network", "webRTCIPHandlingPolicy"), |value| {
        match value.as_str() {
            Some("default" | "proxy_only") => Ok(value.clone()),
            Some(policy) => Err(format!(
                "The browser does not support the WebRTC IP handling policy {policy}"
            )),
            None => Err("The value is not a string".to_owned()),
        }
    }),
    // NB: The browser sends no hyperlink auditing pings, so the setting can only be false.
    (("privacy.websites", "hyperlinkAuditingEnabled"), |value| match value {
        Value::Bool(false) => Ok(value.clone()),
        Value::Bool(true) => Err("The browser sends no hyperlink auditing pings".to_owned()),
        _ => Err("The value is not a boolean".to_owned()),
    }),
];

/// The namespace and the name of a setting.
type Setting = (&'static str, &'static str);

/// The settings the user chose and those extensions control while they stay loaded.
#[derive(Default)]
struct ControlledSettings {
    user: Option<UserSettings>,
    new_tab_page: Option<(String, String)>,
    /// The loaded extensions, by ID, in the order that they loaded: as other browsers do, the one that loaded last
    /// controls a setting that several extensions set.
    load_order: Vec<String>,
    /// The values, by extension ID, namespace and name of the setting.
    values: Vec<(String, &'static str, &'static str, Value)>,
    /// The extension that controls each setting, with its value, as the browser applied it and extensions were told.
    reported: Vec<(Setting, Option<(String, Value)>)>,
}

impl ControlledSettings {
    fn winner(&self, namespace: &str, name: &str) -> Option<(&str, Value)> {
        self.load_order.iter().rev().find_map(|id| {
            self.values
                .iter()
                .find(|(extension, n, s, _)| extension == id && *n == namespace && *s == name)
                .map(|(extension, _, _, value)| (extension.as_str(), value.clone()))
        })
    }

    fn set(&mut self, extension_id: &str, namespace: &str, name: &str, value: Value) {
        let Some(((namespace, name), _)) = CONTROLLABLE.iter().find(|(setting, _)| *setting == (namespace, name))
        else {
            return;
        };
        self.clear(extension_id, namespace, name);
        self.values.push((extension_id.to_owned(), namespace, name, value));
    }

    fn clear(&mut self, extension_id: &str, namespace: &str, name: &str) -> bool {
        let count = self.values.len();
        self.values
            .retain(|(extension, n, s, _)| !(extension == extension_id && *n == namespace && *s == name));
        self.values.len() != count
    }
}

thread_local! {
    // NB: The Hub runs the requests of extensions on its main thread.
    static CONTROLLED: RefCell<ControlledSettings> = RefCell::default();
}

/// The value of a setting that an extension may control: that of the extension that controls it, if any.
fn controllable_value(namespace: &str, name: &str) -> Option<Value> {
    if (namespace, name) == ("browserSettings", "newTabPageOverride") {
        return CONTROLLED.with_borrow(|settings| settings.new_tab_page.as_ref().map(|(page, _)| json!(page)));
    }
    if let Some(value) = CONTROLLED.with_borrow(|controlled| controlled.winner(namespace, name).map(|(_, value)| value))
    {
        return Some(value);
    }
    match (namespace, name) {
        ("proxy", "settings") => Some(proxy::default_settings()),
        ("privacy.network", "networkPredictionEnabled") => Some(json!(true)),
        ("privacy.network", "webRTCIPHandlingPolicy") => Some(json!("default")),
        ("privacy.websites", "hyperlinkAuditingEnabled") => Some(json!(false)),
        _ => None,
    }
}

/// Notes that the extension with the ID loaded, after all that are loaded.
pub fn did_load(extension_id: &str) {
    CONTROLLED.with_borrow_mut(|controlled| {
        controlled.load_order.retain(|id| id != extension_id);
        controlled.load_order.push(extension_id.to_owned());
    });
}

/// Forgets the extension with the ID, which unloaded, and the values it gave settings.
pub fn did_unload(extension_id: &str) {
    CONTROLLED.with_borrow_mut(|controlled| {
        controlled.load_order.retain(|id| id != extension_id);
        controlled.values.retain(|(id, _, _, _)| id != extension_id);
    });
}

/// Forgets the values that the extension with the ID gave settings it may no longer control with its permissions.
pub fn permissions_did_change(extension_id: &str, permissions: &Permissions) {
    CONTROLLED.with_borrow_mut(|controlled| {
        controlled.values.retain(|(id, namespace, _, _)| {
            id != extension_id
                || NAMESPACES
                    .iter()
                    .any(|(name, permission, _)| name == namespace && permissions.has(permission))
        });
    });
}

/// Only report changes visible through the API. For example, changing the side of the window
/// that vertical tabs are on does not change browserSettings.verticalTabs.
pub fn update_user_settings(user: UserSettings) -> Vec<String> {
    CONTROLLED.with_borrow_mut(|settings| {
        let mut changed = Vec::new();
        if let Some(previous) = &settings.user
            && previous != &user
        {
            for (namespace, _, names) in NAMESPACES {
                for name in names {
                    if user_value(namespace, name, previous) != user_value(namespace, name, &user) {
                        changed.push(format!("{namespace}.{name}"));
                    }
                }
            }
        }
        settings.user = Some(user);
        changed
    })
}

pub fn update_new_tab_page(page: String, owner: String) -> bool {
    CONTROLLED.with_borrow_mut(|settings| {
        let next = (page, owner);
        let changed = settings.new_tab_page.as_ref().is_some_and(|previous| previous != &next);
        settings.new_tab_page = Some(next);
        changed
    })
}

/// How far the extension with the ID controls the setting.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/types/BrowserSetting/get
fn level_of_control(extension_id: &str, namespace: &str, name: &str) -> &'static str {
    if (namespace, name) == ("browserSettings", "newTabPageOverride") {
        return CONTROLLED.with_borrow(|settings| match &settings.new_tab_page {
            Some((_, owner)) if owner == extension_id => "controlled_by_this_extension",
            Some((_, owner)) if !owner.is_empty() => "controlled_by_other_extensions",
            _ => "not_controllable",
        });
    }
    if !CONTROLLABLE.iter().any(|(setting, _)| *setting == (namespace, name)) {
        return "not_controllable";
    }
    CONTROLLED.with_borrow(|controlled| match controlled.winner(namespace, name) {
        Some((winner, _)) if winner == extension_id => "controlled_by_this_extension",
        Some((winner, _)) => {
            let position = |id: &str| controlled.load_order.iter().position(|loaded| loaded == id);
            if position(winner) > position(extension_id) {
                "controlled_by_other_extensions"
            } else {
                "controllable_by_this_extension"
            }
        }
        None => "controllable_by_this_extension",
    })
}

/// The settings whose controlling extension or value changed since this was last called, as "namespace.name".
pub fn take_changed() -> Vec<String> {
    CONTROLLED.with_borrow_mut(|controlled| {
        let mut changed = Vec::new();
        for ((namespace, name), _) in CONTROLLABLE {
            let now = controlled
                .winner(namespace, name)
                .map(|(id, value)| (id.to_owned(), value));
            let reported = match controlled
                .reported
                .iter_mut()
                .find(|(setting, _)| *setting == (namespace, name))
            {
                Some((_, reported)) => reported,
                None => {
                    controlled.reported.push(((namespace, name), None));
                    &mut controlled.reported.last_mut().expect("just pushed").1
                }
            };
            if *reported != now {
                *reported = now;
                changed.push(format!("{namespace}.{name}"));
            }
        }
        changed
    })
}

/// The arguments of the onChange event of the setting, "namespace.name", for the extension, or none if it may not
/// read the setting.
pub fn change_event(extension_id: &str, permissions: &Permissions, setting: &str) -> Option<String> {
    let (namespace, name) = setting.rsplit_once('.')?;
    let (_, permission, _) = NAMESPACES.iter().find(|(n, _, _)| *n == namespace)?;
    if !permissions.has(permission) {
        return None;
    }
    let details = json!({
        "value": value(namespace, name)?,
        "levelOfControl": level_of_control(extension_id, namespace, name),
    });
    Some(json!([namespace, name, details]).to_string())
}

/// Whether the browser may connect and look up ahead, as no extension turned network prediction off.
pub fn network_prediction_enabled() -> bool {
    CONTROLLED.with_borrow(|controlled| {
        controlled
            .winner("privacy.network", "networkPredictionEnabled")
            .map(|(_, value)| value)
            != Some(json!(false))
    })
}

/// Whether WebRTC may connect without a proxy, as no extension limits it to proxies.
pub fn webrtc_may_bypass_proxies() -> bool {
    CONTROLLED.with_borrow(|controlled| {
        controlled
            .winner("privacy.network", "webRTCIPHandlingPolicy")
            .map(|(_, value)| value)
            != Some(json!("proxy_only"))
    })
}

/// The proxy configuration that an extension set through proxy.settings, or none if the browser uses its own.
pub fn proxy_configuration() -> Option<ProxyConfiguration> {
    CONTROLLED.with_borrow(|controlled| {
        controlled
            .winner("proxy", "settings")
            .and_then(|(_, settings)| proxy::configuration_of(&settings))
    })
}

/// The values that each loaded extension gave settings, as JSON, or none if it gave none, which are kept for its next
/// start.
pub fn values_to_keep() -> Vec<(String, Option<String>)> {
    CONTROLLED.with_borrow(|controlled| {
        controlled
            .load_order
            .iter()
            .map(|id| {
                let values: Vec<_> = controlled
                    .values
                    .iter()
                    .filter(|(extension, _, _, _)| extension == id)
                    .map(|(_, namespace, name, value)| json!([namespace, name, value]))
                    .collect();
                (
                    id.clone(),
                    (!values.is_empty()).then(|| Value::Array(values).to_string()),
                )
            })
            .collect()
    })
}

/// Gives the settings the values that the extension, which loads, gave them in its last session, if it may still do so.
pub fn restore_values(extension_id: &str, values: &str, permissions: &Permissions, is_private_browsing_allowed: bool) {
    let Ok(Value::Array(values)) = serde_json::from_str(values) else {
        return;
    };
    for value in values {
        let (Some(namespace), Some(name)) = (value[0].as_str(), value[1].as_str()) else {
            continue;
        };
        if namespace == "proxy" && !is_private_browsing_allowed {
            continue;
        }
        // NB: A value that this version of the browser does not accept is passed over.
        let _ = handle(
            extension_id,
            namespace,
            "set",
            &[json!(name), json!({ "value": value[2] })],
            permissions,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permissions(names: &[&str]) -> Permissions {
        Permissions {
            api: names.iter().map(|name| (*name).to_owned()).collect(),
            ..Permissions::default()
        }
    }

    #[test]
    fn settings_tell_what_the_browser_does() {
        update_user_settings(UserSettings {
            content_blocking: true,
            global_privacy_control: true,
            homepage: "about:newtab".to_owned(),
            vertical_tabs: false,
            color_scheme: "dark".to_owned(),
            cache_enabled: false,
        });
        let privacy = permissions(&["privacy"]);
        let get = |namespace: &str, name: &str| handle("a", namespace, "get", &[json!(name), Value::Null], &privacy);
        assert_eq!(
            get("privacy.websites", "trackingProtectionMode"),
            Ok(json!({ "value": "always", "levelOfControl": "not_controllable" }))
        );
        assert_eq!(get("privacy.network", "globalPrivacyControl").unwrap()["value"], true);
        assert_eq!(
            get("privacy.websites", "nothing"),
            Err("privacy.websites.nothing is not a setting".to_owned())
        );
        assert_eq!(
            handle(
                "a",
                "privacy.network",
                "set",
                &[json!("httpsOnlyMode"), json!({ "value": "always" })],
                &privacy,
            ),
            Ok(json!(false))
        );
        assert_eq!(
            get("browserSettings", "verticalTabs"),
            Err("The extension does not have the browserSettings permission".to_owned())
        );
        let browser_settings = permissions(&["browserSettings"]);
        assert_eq!(
            handle(
                "a",
                "browserSettings",
                "get",
                &[json!("overrideContentColorScheme"), Value::Null],
                &browser_settings,
            )
            .unwrap()["value"],
            "dark"
        );
        assert_eq!(
            handle(
                "a",
                "browserSettings",
                "get",
                &[json!("cacheEnabled"), Value::Null],
                &browser_settings,
            )
            .unwrap()["value"],
            false
        );
        assert_eq!(names(&browser_settings).as_object().unwrap().len(), 1);
    }

    #[test]
    fn the_extension_that_loaded_last_controls_a_setting() {
        let privacy = permissions(&["privacy"]);
        let call = |id: &str, function: &str, name: &str, details: Value| {
            handle(id, "privacy.network", function, &[json!(name), details], &privacy)
        };
        let level =
            |id: &str| call(id, "get", "networkPredictionEnabled", Value::Null).unwrap()["levelOfControl"].clone();
        did_load("first");
        did_load("second");
        assert_eq!(take_changed(), Vec::<String>::new());
        assert_eq!(
            call("first", "set", "networkPredictionEnabled", json!({ "value": false })),
            Ok(json!(true))
        );
        assert!(!network_prediction_enabled());
        assert_eq!(level("first"), "controlled_by_this_extension");
        assert_eq!(level("second"), "controllable_by_this_extension");
        assert_eq!(
            take_changed(),
            vec!["privacy.network.networkPredictionEnabled".to_owned()]
        );
        assert_eq!(
            call("second", "set", "networkPredictionEnabled", json!({ "value": true })),
            Ok(json!(true))
        );
        assert!(network_prediction_enabled());
        assert_eq!(level("first"), "controlled_by_other_extensions");
        assert_eq!(
            change_event("first", &privacy, "privacy.network.networkPredictionEnabled"),
            Some(json!(["privacy.network", "networkPredictionEnabled", { "value": true, "levelOfControl": "controlled_by_other_extensions" }]).to_string())
        );
        did_unload("second");
        assert!(!network_prediction_enabled());
        permissions_did_change("first", &privacy);
        assert!(!network_prediction_enabled());
        permissions_did_change("first", &permissions(&["browserSettings"]));
        assert!(network_prediction_enabled());
        assert_eq!(
            call("first", "set", "networkPredictionEnabled", json!({ "value": false })),
            Ok(json!(true))
        );
        assert!(
            call(
                "first",
                "clear",
                "networkPredictionEnabled",
                json!({ "scope": "incognito_session_only" })
            )
            .is_err()
        );
        assert!(!network_prediction_enabled());
        assert_eq!(
            call("first", "clear", "networkPredictionEnabled", Value::Null),
            Ok(json!(true))
        );
        assert!(network_prediction_enabled());
        assert!(
            call(
                "first",
                "set",
                "webRTCIPHandlingPolicy",
                json!({ "value": "default_public_interface_only" })
            )
            .is_err()
        );
        assert_eq!(
            call("first", "set", "webRTCIPHandlingPolicy", json!({ "value": "default" })),
            Ok(json!(true))
        );
        assert!(
            call(
                "first",
                "set",
                "networkPredictionEnabled",
                json!({ "value": false, "scope": "incognito_persistent" })
            )
            .is_err()
        );
        let websites = |value: bool| {
            handle(
                "first",
                "privacy.websites",
                "set",
                &[json!("hyperlinkAuditingEnabled"), json!({ "value": value })],
                &privacy,
            )
        };
        assert_eq!(websites(false), Ok(json!(true)));
        assert!(websites(true).is_err());
        did_unload("first");
        assert_eq!(level("first"), "controllable_by_this_extension");
    }
}
