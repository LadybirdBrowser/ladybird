/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The settings of the browser that extensions read through the privacy and browserSettings APIs. Each tells what the
//! browser does, and no extension can change one.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/privacy
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserSettings

use serde_json::{Value, json};

use super::manifest::Permissions;

/// What the user chose in the settings of the browser, as the Hub knows at the time of a request.
pub struct UserSettings<'a> {
    /// Whether the content blocker blocks, which the settings and an option of the command line can turn off.
    pub content_blocking: bool,
    pub global_privacy_control: bool,
    pub new_tab_page: &'a str,
    pub vertical_tabs: bool,
    /// "light", "dark" or "auto", for the color scheme that pages are shown in.
    pub color_scheme: &'a str,
    /// Whether the HTTP memory cache or the HTTP disk cache is on, which options of the command line can turn off.
    pub cache_enabled: bool,
}

/// The namespaces of settings, each with the permission that it needs and the names of its settings.
// NB: A setting that the browser cannot tell is left out, as other browsers leave out those they do not have.
const NAMESPACES: [(&str, &str, &[&str]); 4] = [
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

/// Whether the namespace is one of settings.
pub fn is_namespace(namespace: &str) -> bool {
    NAMESPACES.iter().any(|(name, _, _)| *name == namespace)
}

fn value(namespace: &str, name: &str, user: &UserSettings) -> Value {
    match (namespace, name) {
        // NB: The browser resolves and connects ahead for dns-prefetch, preconnect, and prefetch links.
        ("privacy.network", "networkPredictionEnabled" | "peerConnectionEnabled") => json!(true),
        // NB: A page that may not capture audio gets mDNS names in place of local addresses.
        ("privacy.network", "webRTCIPHandlingPolicy") => json!("default"),
        ("privacy.network", "webRTCMultipleRoutesEnabled" | "webRTCNonProxiedUdpEnabled") => json!(true),
        ("privacy.network", "httpsOnlyMode") => json!("never"),
        ("privacy.network", "globalPrivacyControl") => json!(user.global_privacy_control),
        // NB: The browser sends no hyperlink auditing pings.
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
        ("browserSettings", "homepageOverride" | "newTabPageOverride") => json!(user.new_tab_page),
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
    namespace: &str,
    function: &str,
    arguments: &[Value],
    permissions: &Permissions,
    user: Option<&UserSettings>,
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
    match (function, user) {
        ("get", Some(user)) => {
            Ok(json!({ "value": value(namespace, name, user), "levelOfControl": "not_controllable" }))
        }
        ("get", None) => Err("The settings of the browser are not known".to_owned()),
        // NB: No extension may control a setting, and the other browser resolves with false then.
        ("set" | "clear", _) => Ok(json!(false)),
        _ => Err(format!("{namespace}.{name}.{function}() is not supported")),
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

    const USER: UserSettings = UserSettings {
        content_blocking: true,
        global_privacy_control: true,
        new_tab_page: "about:newtab",
        vertical_tabs: false,
        color_scheme: "dark",
        cache_enabled: false,
    };

    #[test]
    fn settings_tell_what_the_browser_does() {
        let privacy = permissions(&["privacy"]);
        let get =
            |namespace: &str, name: &str| handle(namespace, "get", &[json!(name), Value::Null], &privacy, Some(&USER));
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
                "privacy.network",
                "set",
                &[json!("httpsOnlyMode"), json!({ "value": "always" })],
                &privacy,
                None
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
                "browserSettings",
                "get",
                &[json!("overrideContentColorScheme"), Value::Null],
                &browser_settings,
                Some(&USER)
            )
            .unwrap()["value"],
            "dark"
        );
        assert_eq!(
            handle(
                "browserSettings",
                "get",
                &[json!("cacheEnabled"), Value::Null],
                &browser_settings,
                Some(&USER)
            )
            .unwrap()["value"],
            false
        );
        assert_eq!(names(&browser_settings).as_object().unwrap().len(), 1);
    }
}
