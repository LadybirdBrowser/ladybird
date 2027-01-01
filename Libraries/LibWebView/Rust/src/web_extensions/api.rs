/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the APIs that extension pages call through the `browser` and `chrome` objects. The renderer that
//! sends a request may be compromised, so each request is checked here before the Hub acts on it.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::action;
use super::alarms::{self, ExtensionAlarms};
use super::bookmarks;
use super::browser_settings;
use super::declarative_net_request::{self, Rules};
use super::dns;
use super::downloads;
use super::history;
use super::manifest::Permissions;
use super::menus::{self, ExtensionMenus};
use super::native_messaging;
use super::permissions;
use super::registered_content_scripts::{ExtensionFileSource, RegisteredContentScripts, UserScripts};
use super::registry::Extension;
use super::storage::{self, AccessLevel, AreaName, ExtensionStorage, Outcome};
use super::tabs;
use super::web_navigation::WebNavigationListeners;
use super::web_request::{DocumentKey, WebRequestListeners};

/// The longest JSON of the arguments of a request that the Hub reads, for the functions that take the most.
pub const MAX_ARGUMENTS_LENGTH: usize = 64 * 1024 * 1024;

/// The longest JSON of the arguments of most functions, which take a few small values.
pub const SMALL_ARGUMENTS_LENGTH: usize = 4 * 1024;

/// The longest JSON of the arguments of webRequest.addListener().
const MAX_WEB_REQUEST_FILTER_LENGTH: usize = 16 * 1024 * 1024;

/// The longest JSON of the arguments of the functions of the tabs API that take URLs.
const MAX_TABS_URL_ARGUMENTS_LENGTH: usize = 8 * 1024 * 1024;

/// The URL and title of a visit made by an extension.
const MAX_HISTORY_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The URL, title and target folder of a bookmark edit.
const MAX_BOOKMARK_EDIT_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The longest JSON of the arguments of tabs.remove() and tabs.discard(), which take many tab IDs.
const MAX_TABS_REMOVE_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The longest JSON of the arguments of the functions of the alarms API that take the name of an alarm.
const MAX_ALARMS_ARGUMENTS_LENGTH: usize = 16 * 1024;

/// The longest JSON of the arguments of runtime.connect() and tabs.connect(), whose port has a name.
const MAX_CONNECT_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The longest JSON of the arguments of the functions of the action API that take a text, such as a title.
const MAX_ACTION_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The longest JSON of the arguments of setIcon() of the action API, whose images of each size come as their pixels in
/// hexadecimal: room for 16 images of the largest size that it takes.
const MAX_SET_ICON_ARGUMENTS_LENGTH: usize = 3 * 1024 * 1024;

/// The options plus an icon of at most 64 by 64 pixels in hexadecimal RGBA.
const MAX_NOTIFICATION_ARGUMENTS_LENGTH: usize = 64 * 1024 + 64 * 64 * 8;

/// The longest JSON of the arguments of the functions of the cookies API: a cookie, with its URL.
const MAX_COOKIES_ARGUMENTS_LENGTH: usize = 64 * 1024;

/// The longest name of a namespace or of a function that the Hub reads.
const MAX_NAME_LENGTH: usize = 64;

/// The earliest and the latest times that a date of JavaScript can be, in milliseconds since the epoch.
pub(super) const MAX_TIME: i64 = 8_640_000_000_000_000;

pub(super) fn time_of(value: Option<&Value>, name: &str) -> Result<Option<i64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        // NB: The renderer gives a Date or a string as the number of milliseconds that it stands for.
        Some(Value::Number(number)) => match number.as_f64() {
            Some(time) if time.is_finite() && time.abs() <= MAX_TIME as f64 => Ok(Some(time.floor() as i64)),
            _ => Err(format!("{name} is not a valid date")),
        },
        Some(_) => Err(format!("{name} is not a valid date")),
    }
}

/// The browser, as extensions see it.
pub struct BrowserInfo<'a> {
    pub name: &'a str,
    pub version: &'a str,
    /// The revision shown in about:version.
    pub build_id: &'a str,
}

/// The most languages of the operating system that extensions see.
const MAX_SYSTEM_LANGUAGES: usize = 32;

/// The languages of the operating system, as i18n.getPreferredSystemLanguages() gives them.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getPreferredSystemLanguages
fn system_languages(languages: &str) -> Vec<&str> {
    let languages: Vec<&str> = languages
        .split(',')
        .filter(|language| !language.is_empty() && language.len() <= 64)
        .take(MAX_SYSTEM_LANGUAGES)
        .collect();
    // NB: The other browser falls back to this when the system tells no language.
    if languages.is_empty() {
        return vec!["en-US"];
    }
    languages
}

/// What the pages of the extension need from their start, as JSON, from which the renderer builds their API: the
/// extension's ID, the base of its URLs, its manifest and the permissions it asks for, its messages in the user's
/// locale, what the browser is, and the quotas of its storage if it may use storage.
/// What the API of the extension is built from, in a session that is private or not.
pub fn bootstrap(extension: &Extension, base_url: &str, browser: &BrowserInfo, incognito: bool) -> String {
    let permissions = &extension.manifest.permissions;
    let storage = if permissions.has("storage") {
        storage::quota_constants()
    } else {
        Value::Null
    };
    json!({
        "id": extension.id,
        "identityRedirectURL": permissions.has("identity").then(|| super::identity::redirect_url(&extension.id)),
        "baseURL": base_url,
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getBrowserInfo
        // NB: The browser has no build ID to give.
        "browserInfo": {
            "name": browser.name,
            "vendor": browser.name,
            "version": browser.version,
            "buildID": browser.build_id,
        },
        "manifest": extension.manifest_json,
        "messages": extension.messages.bootstrap_catalog(),
        "dataCollection": {
            "common": super::permission_text::common_data_collection_permissions(),
            "optionalOnly": super::permission_text::OPTIONAL_ONLY_DATA_COLLECTION,
        },
        "uiLanguage": extension.messages.ui_locale(),
        "storage": storage,
        "tabQueryKeys": tabs::QUERY_KEYS,
        "declarativeNetRequest": declarative_net_request::permitted(permissions).then(declarative_net_request::constants),
        "webRequest": permissions.has("webRequest"),
        "proxy": permissions.has("proxy"),
        "alarms": permissions.has("alarms"),
        "webNavigation": permissions.has("webNavigation"),
        "publicSuffix": permissions.has("publicSuffix"),
        "nativeMessaging": permissions.has("nativeMessaging"),
        // NB: The name of the API of the extension's toolbar button, if it has one.
        "action": action::namespace_of(&extension.manifest),
        "pageAction": extension.manifest.page_action.is_some(),
        "sidebarAction": extension.manifest.sidebar_action.is_some(),
        "permissions": { "api": extension.manifest.permissions.api, "hosts": extension.manifest.permissions.hosts },
        // NB: The names of the settings of the privacy and browserSettings APIs that the extension may read.
        "settings": browser_settings::names(permissions),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension/inIncognitoContext
        "incognito": incognito,
        "privateBrowsingAllowed": extension.private_browsing_allowed,
    })
    .to_string()
}

/// What the Hub does for a request.
#[derive(Debug, PartialEq)]
pub enum Answer {
    /// The call resolves with the JSON.
    Result(String),
    /// The call rejects with the message.
    Error(String),
    /// The message, as JSON, goes to the other pages of the extension, whose answer the call resolves with.
    SendMessage(String),
    /// The call resolves with nothing. If items of the extension's storage changed, storage.onChanged fires in its
    /// pages with these arguments, as JSON.
    StorageChanged(Option<String>),
    /// runtime.connect(): opens a port with the name, as JSON, to the other pages of the extension, and resolves with
    /// the ID of the port.
    Connect(String),
    /// Sends the message, as JSON, to the other end of the port with the ID.
    PostPortMessage {
        port_id: u64,
        message_json: String,
    },
    /// Closes the port with the ID.
    DisconnectPort(u64),
    /// runtime.reload()
    Reload,
    /// dns.resolve(): the browser looks up the hostname, and the call resolves with dns::record() of what it finds.
    ResolveHost(String),
    /// i18n.detectLanguage(): the browser asks the platform for the language of the text.
    DetectLanguage(String),
    /// Clear the requested browsing data, after validating every filter.
    RemoveBrowsingData(String),
    /// notifications: the browser manages notifications with the platform backend.
    Notification(String),
    /// The default description or a batch of suggestions for an address bar keyword.
    Omnibox(String),
    LaunchWebAuthFlow(String),
    /// permissions.request(): the browser asks the user for the permissions, as JSON, unless permissions::needs_prompt()
    /// says it need not, and the call resolves with whether they were granted.
    RequestPermissions(String),
    /// permissions.remove(): the browser takes the permissions, as JSON, away, and the call resolves with true.
    RemovePermissions(String),
    /// runtime.connectNative(): the browser starts the application of the native messaging host, whose "path" and
    /// "manifestPath" the JSON has, and opens a port to it, whose ID the call resolves with. A call for a host that the
    /// extension cannot start has a Result of null instead.
    ConnectNative(String),
}

/// The error of a message that nothing receives.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
pub const NO_RECEIVER_ERROR: &str = "Could not establish connection. Receiving end does not exist.";

/// What a request has to work with: the extension's ID, the document that sent it, and the parts of the extension's
/// state that it may use, which are there only if the extension has their permissions.
pub struct Context<'a> {
    pub extension_id: &'a str,
    pub document: DocumentKey,
    /// Whether the request comes from a content script, in the process of a web page, rather than from a page of the
    /// extension in its own process, as the Hub knows from the process that sent it.
    pub is_content_script: bool,
    pub storage: Option<&'a mut ExtensionStorage>,
    pub rules: Option<(&'a mut Rules, &'a Extension)>,
    pub web_requests: Option<&'a mut WebRequestListeners>,
    pub alarms: Option<&'a mut ExtensionAlarms>,
    pub menus: Option<&'a mut ExtensionMenus>,
    pub web_navigation: Option<&'a mut WebNavigationListeners>,
    /// The content scripts that the extension registered, and its files, if it may register any.
    pub registered_content_scripts: Option<(&'a mut RegisteredContentScripts, &'a dyn ExtensionFileSource)>,
    pub user_scripts: Option<(&'a mut UserScripts, &'a dyn ExtensionFileSource)>,
    pub manifest_version: u64,
    /// Whether the manifest has the user_scripts key, which only Manifest V2 has.
    pub has_user_scripts_key: bool,
    /// The permissions that the extension has, and those that its manifest names as optional.
    pub permissions: &'a Permissions,
    pub optional_permissions: &'a Permissions,
    /// The optional permissions that the extension was granted, which are among `permissions`.
    pub granted_optional_permissions: &'a Permissions,
    /// Whether the extension runs in private windows.
    pub is_private_browsing_allowed: bool,
    /// The languages of the operating system, most preferred first, separated by commas, for a request of the i18n
    /// API. They go to no process before an extension asks, as a page cannot learn them.
    pub system_languages: &'a str,
    /// The URL that runtime.setUninstallURL() set, which opens once the user removes the extension.
    pub uninstall_url: Option<&'a mut Option<String>>,
    /// The directories with the manifests of native messaging hosts, for runtime.connectNative().
    pub native_messaging_directories: &'a [PathBuf],
}

// Keep the original value returned to onInputEntered distinct from what the browser can show on one line.
fn omnibox_suggestions(arguments: &[Value]) -> Result<Answer, String> {
    use super::ui_text::{MAX_TEXT_LENGTH, MAX_TITLE_LENGTH, sanitize_ui_text};

    let [token, Value::Array(items)] = arguments else {
        return Err("Expected a callback ID and suggestions".to_owned());
    };
    let token = token.as_u64().ok_or("Expected a callback ID")?;
    let suggestions: Vec<_> = items
        .iter()
        .take(32)
        .filter_map(|item| {
            let content = item.get("content")?.as_str()?;
            let description = item.get("description")?.as_str()?;
            Some(json!({
                "content": content,
                "display": sanitize_ui_text(content, MAX_TEXT_LENGTH),
                "description": description,
                "label": sanitize_ui_text(description, MAX_TITLE_LENGTH),
                "deletable": item.get("deletable").and_then(Value::as_bool).unwrap_or_default(),
            }))
        })
        .collect();
    Ok(Answer::Omnibox(
        json!({ "token": token, "items": suggestions }).to_string(),
    ))
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/notifications
fn notification_request(function: &str, arguments: &[Value]) -> Result<Answer, String> {
    use super::ui_text::{MAX_TEXT_LENGTH, MAX_TITLE_LENGTH, sanitize_ui_text};

    let request = match (function, arguments) {
        ("getAll", []) => json!({}),
        ("clear", [Value::String(id)]) => json!({ "id": id }),
        ("create" | "update", [id, Value::Object(options), image])
            if id.is_string() || (function == "create" && id.is_null()) =>
        {
            // Only keep the known options, so updates can't indefinitely grow the set of fields retained for getAll().
            expect_properties(
                options,
                &[
                    "type",
                    "iconUrl",
                    "appIconMaskUrl",
                    "title",
                    "message",
                    "contextMessage",
                    "priority",
                    "eventTime",
                    "buttons",
                    "imageUrl",
                    "items",
                    "progress",
                    "isClickable",
                    "requireInteraction",
                    "silent",
                ],
            )?;
            match tabs::optional_string(options, "type")? {
                Some("basic" | "image" | "list" | "progress") => {}
                None if function == "update" => {}
                _ => return Err("Invalid notification type".to_owned()),
            }
            tabs::optional_string(options, "iconUrl")?;
            let title = tabs::optional_string(options, "title")?;
            let message = tabs::optional_string(options, "message")?;
            if function == "create" {
                title.ok_or("Missing notification title")?;
                message.ok_or("Missing notification message")?;
            }
            // Keep the original options for getAll(). The notification manager checks the image dimensions and pixels.
            json!({
                "id": id,
                "options": options,
                "image": image,
                "title": title.map(|text| sanitize_ui_text(text, MAX_TITLE_LENGTH)),
                "message": message.map(|text| sanitize_ui_text(text, MAX_TEXT_LENGTH)),
                "silent": tabs::optional_bool(options, "silent")?,
                "requireInteraction": tabs::optional_bool(options, "requireInteraction")?,
            })
        }
        _ => return Err(format!("Incorrect arguments for notifications.{function}")),
    };
    Ok(Answer::Notification(request.to_string()))
}

/// The longest URL that runtime.setUninstallURL() takes, as other browsers allow.
const MAX_UNINSTALL_URL_LENGTH: usize = 1023;

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/setUninstallURL
fn set_uninstall_url(uninstall_url: Option<&mut Option<String>>, arguments: &[Value]) -> Result<Answer, String> {
    let Some(uninstall_url) = uninstall_url else {
        return Err("runtime.setUninstallURL() is not available here".to_owned());
    };
    let [Value::String(url)] = arguments else {
        return Err("The URL is not a string".to_owned());
    };
    if url.is_empty() {
        *uninstall_url = None;
        return Ok(Answer::Result("null".to_owned()));
    }
    if url.chars().count() > MAX_UNINSTALL_URL_LENGTH {
        return Err(format!("The URL is longer than {MAX_UNINSTALL_URL_LENGTH} characters"));
    }
    let Some(parsed) = super::parse_url(url) else {
        return Err(format!("Invalid URL: {}", Value::String(url.clone())));
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("url must have the scheme http or https".to_owned());
    }
    *uninstall_url = Some(url.clone());
    Ok(Answer::Result("null".to_owned()))
}

/// Runs the function of the namespace that a page of the extension called, with the arguments, a JSON array.
pub fn handle_request(context: Context, namespace: &str, function: &str, arguments_json: &str) -> Answer {
    let arguments = match read_arguments(namespace, function, arguments_json) {
        Ok(arguments) => arguments,
        Err(error) => return Answer::Error(error),
    };
    if let Some(area) = namespace.strip_prefix("storage.") {
        return storage_request(context.storage, context.is_content_script, area, function, &arguments)
            .unwrap_or_else(Answer::Error);
    }
    if namespace == "alarms" {
        let Some(extension_alarms) = context.alarms else {
            return Answer::Error("The extension does not have the alarms permission".to_owned());
        };
        return match extension_alarms.handle(function, &arguments, alarms::now()) {
            Ok(result) => Answer::Result(result.to_string()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "menus" {
        let Some(menus) = context.menus.filter(|_| !context.is_content_script) else {
            return Answer::Error("The extension does not have the menus permission".to_owned());
        };
        return match menus.handle(context.document, function, &arguments) {
            Ok(result) => Answer::Result(result.to_string()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "declarativeNetRequest" {
        let Some((rules, extension)) = context.rules.filter(|_| !context.is_content_script) else {
            return Answer::Error("The extension does not have the declarativeNetRequest permission".into());
        };
        let result = match function {
            "updateEnabledRulesets" | "getDisabledRuleIds" | "updateStaticRules" => {
                rules.handle_static(extension, function, &arguments)
            }
            _ => rules.handle(function, &arguments),
        };
        return match result {
            Ok(result) => Answer::Result(result.to_string()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "proxy" && !browser_settings::is_function(function) {
        let Some(listeners) = context.web_requests.filter(|_| !context.is_content_script) else {
            return Answer::Error("The extension does not have the proxy permission".to_owned());
        };
        return match listeners.handle_proxy(context.document, function, &arguments) {
            Ok(()) => Answer::Result("null".to_owned()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "webRequest" {
        let Some(web_requests) = context.web_requests else {
            return Answer::Error("The extension does not have the webRequest permission".to_owned());
        };
        return match web_requests.handle(context.document, function, &arguments) {
            Ok(()) => Answer::Result("null".to_owned()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "scripting" {
        let Some((registered_content_scripts, files)) = context
            .registered_content_scripts
            .filter(|_| context.permissions.has("scripting"))
        else {
            return Answer::Error("The extension does not have the scripting permission".to_owned());
        };
        return match registered_content_scripts.handle(function, &arguments, files) {
            Ok(result) => Answer::Result(result),
            Err(error) => Answer::Error(error),
        };
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts
    if namespace == "contentScripts" {
        let Some((registered_content_scripts, files)) = context
            .registered_content_scripts
            .filter(|_| context.manifest_version == 2)
        else {
            return Answer::Error("contentScripts is only available in Manifest V2".to_owned());
        };
        let permissions = context.permissions;
        return match registered_content_scripts.handle_content_scripts(
            context.document,
            function,
            &arguments,
            files,
            |pattern| permissions::grant_hosts_of(permissions, pattern),
        ) {
            Ok(result) => Answer::Result(result),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "userScripts" && context.manifest_version == 3 {
        let Some((scripts, files)) = context
            .user_scripts
            .filter(|_| !context.is_content_script && context.permissions.has("userScripts"))
        else {
            return Answer::Error("userScripts is not available".into());
        };
        return match scripts.handle(function, &arguments, files) {
            Ok(value) => Answer::Result(value),
            Err(error) => Answer::Error(error),
        };
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy
    if namespace == "userScripts" {
        let Some((registered_content_scripts, files)) = context
            .registered_content_scripts
            .filter(|_| context.has_user_scripts_key && !context.is_content_script)
        else {
            return Answer::Error("userScripts is not available".to_owned());
        };
        let permissions = context.permissions;
        return match registered_content_scripts.handle_user_scripts(
            context.document,
            function,
            &arguments,
            files,
            |pattern| permissions::grant_hosts_of(permissions, pattern),
        ) {
            Ok(result) => Answer::Result(result),
            Err(error) => Answer::Error(error),
        };
    }
    if browser_settings::is_namespace(namespace) {
        if context.is_content_script {
            return Answer::Error(format!("{namespace} is not available to content scripts"));
        }
        // INTEROP: The setting also applies to private windows, as in other browsers.
        if namespace == "proxy" && function == "set" && !context.is_private_browsing_allowed {
            return Answer::Error("proxy.settings requires private browsing permission.".to_owned());
        }
        return match browser_settings::handle(
            context.extension_id,
            namespace,
            function,
            &arguments,
            context.permissions,
        ) {
            Ok(result) => Answer::Result(result.to_string()),
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "permissions" {
        if context.is_content_script {
            return Answer::Error("permissions is not available to content scripts".to_owned());
        }
        return match permissions::handle(
            context.manifest_version,
            context.permissions,
            context.optional_permissions,
            context.granted_optional_permissions,
            function,
            &arguments,
        ) {
            Ok(permissions::Outcome::Answer(result)) => Answer::Result(result.to_string()),
            Ok(permissions::Outcome::Request(asked)) => {
                Answer::RequestPermissions(permissions::to_json(&asked).to_string())
            }
            Ok(permissions::Outcome::Remove(removed)) => {
                Answer::RemovePermissions(permissions::to_json(&removed).to_string())
            }
            Err(error) => Answer::Error(error),
        };
    }
    if namespace == "webNavigation" {
        let Some(web_navigation) = context.web_navigation else {
            return Answer::Error("The extension does not have the webNavigation permission".to_owned());
        };
        return match web_navigation.handle(context.document, function, &arguments) {
            Ok(()) => Answer::Result("null".to_owned()),
            Err(error) => Answer::Error(error),
        };
    }
    let answer = match (namespace, function) {
        ("runtime", "getPlatformInfo") => {
            expect_no_arguments(&arguments).map(|()| Answer::Result(platform_info().to_string()))
        }
        ("runtime", "sendMessage") => send_message(context.extension_id, &arguments),
        ("runtime", "connect") => connect(context.extension_id, &arguments),
        ("runtime", "postPortMessage") => match &arguments[..] {
            [port_id, message] => port_id_of(port_id).map(|port_id| Answer::PostPortMessage {
                port_id,
                message_json: message.to_string(),
            }),
            _ => Err("Wrong number of arguments".to_owned()),
        },
        ("runtime", "disconnectPort") => match &arguments[..] {
            [port_id] => port_id_of(port_id).map(Answer::DisconnectPort),
            _ => Err("Wrong number of arguments".to_owned()),
        },
        ("runtime", "reload") => expect_no_arguments(&arguments).map(|()| Answer::Reload),
        ("runtime", "setUninstallURL") if !context.is_content_script => {
            set_uninstall_url(context.uninstall_url, &arguments)
        }
        ("omnibox", "setDefaultSuggestion") if !context.is_content_script => {
            use super::ui_text::{MAX_TITLE_LENGTH, sanitize_ui_text};

            match &arguments[..] {
                [Value::String(description)] if !description.is_empty() => {
                    Ok(Answer::Omnibox(sanitize_ui_text(description, MAX_TITLE_LENGTH)))
                }
                _ => Err("Expected a non-empty description".to_owned()),
            }
        }
        ("omnibox", "suggest") if !context.is_content_script => omnibox_suggestions(&arguments),
        ("browsingData", "remove") => {
            if context.is_content_script || !context.permissions.has("browsingData") {
                return Answer::Error("The extension does not have the browsingData permission".to_owned());
            }
            super::browsing_data::request(&arguments)
        }
        ("notifications", _) => {
            if context.is_content_script || !context.permissions.has("notifications") {
                return Answer::Error("The extension does not have the notifications permission".to_owned());
            }
            notification_request(function, &arguments)
        }
        ("i18n", "detectLanguage") => match &arguments[..] {
            [Value::String(text)] => Ok(Answer::DetectLanguage(text.clone())),
            _ => Err("Expected a text to detect the language of".to_owned()),
        },
        ("i18n", "getPreferredSystemLanguages") => expect_no_arguments(&arguments)
            .map(|()| Answer::Result(json!(system_languages(context.system_languages)).to_string())),
        ("runtime", "connectNative") if !context.is_content_script => connect_native(&context, &arguments),
        ("identity", "launchWebAuthFlow") => {
            if context.is_content_script || !context.permissions.has("identity") {
                return Answer::Error("This document can't use the identity API".to_owned());
            }
            super::identity::launch(context.extension_id, &arguments).map(Answer::LaunchWebAuthFlow)
        }
        ("dns", "resolve") if !context.permissions.has("dns") => {
            Err("The extension does not have the dns permission".to_owned())
        }
        ("dns", "resolve") => dns::resolve(&arguments).map(|resolution| match resolution {
            dns::Resolution::Record(json) => Answer::Result(json),
            dns::Resolution::LookUp(host) => Answer::ResolveHost(host),
        }),
        _ => Err(format!("{namespace}.{function}() is not supported")),
    };
    answer.unwrap_or_else(Answer::Error)
}

/// The longest JSON of the arguments of the function of the namespace, or none if the Hub has no such function.
fn arguments_limit(namespace: &str, function: &str) -> Option<usize> {
    match (namespace, function) {
        ("commands", "getAll" | "reset" | "update" | "openShortcutSettings") => Some(SMALL_ARGUMENTS_LENGTH),
        ("runtime", "getPlatformInfo" | "openOptionsPage") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: Each character of the URL may take six bytes of JSON, as an escape.
        ("runtime", "setUninstallURL") => Some(6 * MAX_UNINSTALL_URL_LENGTH + 16),
        ("runtime", "sendMessage" | "postPortMessage") => Some(MAX_ARGUMENTS_LENGTH),
        ("runtime" | "tabs", "connect") => Some(MAX_CONNECT_ARGUMENTS_LENGTH),
        ("runtime", "disconnectPort" | "reload" | "connectNative") => Some(SMALL_ARGUMENTS_LENGTH),
        (
            "storage.local" | "storage.sync" | "storage.session",
            "get" | "getBytesInUse" | "set" | "remove" | "clear",
        ) => Some(MAX_ARGUMENTS_LENGTH),
        ("storage.local" | "storage.sync" | "storage.session", "getKeys" | "setAccessLevel") => {
            Some(SMALL_ARGUMENTS_LENGTH)
        }
        ("declarativeNetRequest", "getEnabledRulesets" | "getAvailableStaticRuleCount") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: The filter of a listener may have many URL patterns.
        (
            "declarativeNetRequest",
            "getSessionRules"
            | "getDynamicRules"
            | "updateSessionRules"
            | "updateDynamicRules"
            | "isRegexSupported"
            | "updateEnabledRulesets"
            | "getDisabledRuleIds"
            | "updateStaticRules",
        ) => Some(MAX_ARGUMENTS_LENGTH),
        ("webRequest", "addListener") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        ("webRequest", "removeListener") => Some(SMALL_ARGUMENTS_LENGTH),
        ("proxy", "addListener") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        ("proxy", "removeListener") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: The filter of a listener may have many URL filters.
        ("webNavigation", "addListener") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        ("webNavigation", "removeListener" | "getFrame" | "getAllFrames") => Some(SMALL_ARGUMENTS_LENGTH),
        ("idle", "queryState" | "setDetectionInterval" | "addListener" | "removeListener") => {
            Some(SMALL_ARGUMENTS_LENGTH)
        }
        ("management", "getSelf" | "getAll" | "get") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: The URLs of tabs, and the patterns of a query, may be long.
        ("tabs", "query" | "create" | "update") => Some(MAX_TABS_URL_ARGUMENTS_LENGTH),
        ("search", "query" | "search") => Some(MAX_TABS_URL_ARGUMENTS_LENGTH),
        ("search", "get") => Some(SMALL_ARGUMENTS_LENGTH),
        ("tabs", "remove") => Some(MAX_TABS_REMOVE_ARGUMENTS_LENGTH),
        // NB: The names of alarms have up to 1024 characters.
        ("alarms", "create" | "get" | "clear") => Some(MAX_ALARMS_ARGUMENTS_LENGTH),
        ("alarms", "getAll" | "clearAll") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: The origins of a permissions object may be many URL patterns.
        ("permissions", "contains" | "request" | "remove") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        ("permissions", "getAll") => Some(SMALL_ARGUMENTS_LENGTH),
        ("identity", "launchWebAuthFlow") => Some(MAX_TABS_URL_ARGUMENTS_LENGTH),
        ("dns", "resolve") => Some(SMALL_ARGUMENTS_LENGTH),
        ("sessions", "getRecentlyClosed" | "restore" | "forgetClosedTab" | "forgetClosedWindow") => {
            Some(SMALL_ARGUMENTS_LENGTH)
        }
        (
            "sessions",
            "getTabValue" | "setTabValue" | "removeTabValue" | "getWindowValue" | "setWindowValue"
            | "removeWindowValue",
        ) => Some(MAX_ARGUMENTS_LENGTH),
        // NB: JSON writes a character of the text in at most six bytes.
        ("history", "search") => Some(SMALL_ARGUMENTS_LENGTH + 6 * history::MAX_TEXT_LENGTH),
        ("history", "addUrl" | "deleteUrl") => Some(MAX_HISTORY_ARGUMENTS_LENGTH),
        ("browsingData", "remove") => Some(SMALL_ARGUMENTS_LENGTH),
        ("history", "deleteAll") => Some(SMALL_ARGUMENTS_LENGTH),
        ("theme", "getCurrent" | "reset") => Some(SMALL_ARGUMENTS_LENGTH),
        ("theme", "update") => Some(64 * 1024),
        ("topSites", "get") => Some(SMALL_ARGUMENTS_LENGTH),
        ("bookmarks", "create" | "update" | "move") => Some(MAX_BOOKMARK_EDIT_ARGUMENTS_LENGTH),
        ("bookmarks", "getTree" | "getSubTree" | "getChildren" | "getRecent" | "remove" | "removeTree") => {
            Some(SMALL_ARGUMENTS_LENGTH)
        }
        // NB: A query has a text, a URL and a title.
        ("bookmarks", "search") => Some(SMALL_ARGUMENTS_LENGTH + 3 * 6 * bookmarks::MAX_QUERY_LENGTH),
        // NB: The IDs of the bookmarks of the browser are short.
        ("bookmarks", "get") => Some(MAX_TABS_REMOVE_ARGUMENTS_LENGTH),
        ("cookies", "get" | "getAll" | "set" | "remove") => Some(MAX_COOKIES_ARGUMENTS_LENGTH),
        ("cookies", "getAllCookieStores") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: The URL of a download may be a long data: URL, which downloads checks once parsed. JSON writes a byte
        //     of a URL in at most two, as only quotes and backslashes need escaping in one.
        ("downloads", "download") => Some(SMALL_ARGUMENTS_LENGTH + 2 * downloads::MAX_URL_LENGTH),
        ("downloads", "search" | "erase") => Some(MAX_COOKIES_ARGUMENTS_LENGTH),
        ("downloads", "cancel" | "pause" | "resume") => Some(SMALL_ARGUMENTS_LENGTH),
        ("omnibox", "setDefaultSuggestion" | "suggest") => Some(MAX_ACTION_ARGUMENTS_LENGTH),
        ("notifications", "create" | "update" | "clear") => Some(MAX_NOTIFICATION_ARGUMENTS_LENGTH),
        ("notifications", "getAll") => Some(SMALL_ARGUMENTS_LENGTH),
        // The renderer sends at most PageTranslation::MAXIMUM_LANGUAGE_SAMPLE_LENGTH UTF-16 code units.
        ("i18n", "detectLanguage") => Some(SMALL_ARGUMENTS_LENGTH + 6 * 4096),
        ("i18n", "getPreferredSystemLanguages") => Some(SMALL_ARGUMENTS_LENGTH),
        // NB: An item may have many URL patterns.
        ("menus", "create" | "update") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        // NB: JSON writes a byte of an ID in at most six.
        ("menus", "remove") => Some(SMALL_ARGUMENTS_LENGTH + 6 * menus::MAX_ID_LENGTH),
        ("menus", "removeAll" | "refresh") => Some(SMALL_ARGUMENTS_LENGTH),
        (namespace, "get" | "set" | "clear") if browser_settings::is_namespace(namespace) => {
            Some(SMALL_ARGUMENTS_LENGTH)
        }
        ("tabs", "sendMessage" | "executeScript" | "insertCSS" | "removeCSS") => Some(MAX_ARGUMENTS_LENGTH),
        ("scripting", "executeScript" | "insertCSS" | "removeCSS") => Some(MAX_ARGUMENTS_LENGTH),
        ("contentScripts", "register") => Some(MAX_ARGUMENTS_LENGTH),
        ("contentScripts", "unregister") => Some(SMALL_ARGUMENTS_LENGTH),
        ("userScripts", "register") => Some(MAX_ARGUMENTS_LENGTH),
        ("userScripts", "configureWorld") => Some(SMALL_ARGUMENTS_LENGTH),
        ("userScripts", "unregister" | "getScripts") => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        // NB: Registered content scripts may have many match patterns.
        (
            "scripting",
            "registerContentScripts"
            | "getRegisteredContentScripts"
            | "updateContentScripts"
            | "unregisterContentScripts",
        ) => Some(MAX_WEB_REQUEST_FILTER_LENGTH),
        ("tabs", "get" | "getCurrent" | "reload" | "addListener" | "removeListener") => Some(SMALL_ARGUMENTS_LENGTH),
        (
            "tabs",
            "duplicate" | "goBack" | "goForward" | "getZoom" | "setZoom" | "getZoomSettings" | "setZoomSettings"
            | "warmup" | "detectLanguage" | "captureVisibleTab" | "captureTab",
        ) => Some(SMALL_ARGUMENTS_LENGTH),
        ("tabs", "discard" | "move" | "moveInSuccession" | "highlight" | "ungroup" | "hide" | "show") => {
            Some(MAX_TABS_REMOVE_ARGUMENTS_LENGTH)
        }
        // NB: A new window may open many long URLs.
        ("windows", "create") => Some(MAX_TABS_URL_ARGUMENTS_LENGTH),
        (
            "windows",
            "get" | "getCurrent" | "getLastFocused" | "getAll" | "update" | "remove" | "addListener" | "removeListener",
        ) => Some(SMALL_ARGUMENTS_LENGTH),
        (
            "sidebarAction",
            "getPanel" | "setPanel" | "getTitle" | "setTitle" | "isOpen" | "open" | "close" | "toggle",
        ) => Some(MAX_ACTION_ARGUMENTS_LENGTH),
        (
            "sidePanel",
            "setOptions" | "getOptions" | "getPanelBehavior" | "setPanelBehavior" | "open" | "close" | "getLayout",
        ) => Some(MAX_ACTION_ARGUMENTS_LENGTH),
        ("action" | "browserAction" | "pageAction" | "sidebarAction", "setIcon") => Some(MAX_SET_ICON_ARGUMENTS_LENGTH),
        (
            "action" | "browserAction" | "pageAction",
            "setTitle" | "setBadgeText" | "setBadgeBackgroundColor" | "setBadgeTextColor" | "setPopup",
        ) => Some(MAX_ACTION_ARGUMENTS_LENGTH),
        (
            "action" | "browserAction" | "pageAction",
            "getTitle"
            | "getBadgeText"
            | "getBadgeBackgroundColor"
            | "getBadgeTextColor"
            | "getPopup"
            | "enable"
            | "disable"
            | "isEnabled"
            | "show"
            | "hide"
            | "isShown"
            | "getUserSettings"
            | "openPopup",
        ) => Some(SMALL_ARGUMENTS_LENGTH),
        _ => None,
    }
}

/// Checks a request to the function of the namespace before the Hub reads its arguments: that the Hub has the function,
/// and that the JSON of its arguments, of the length in bytes of UTF-8, is not too long for it.
pub fn check_request(namespace: &str, function: &str, arguments_length: usize) -> Result<(), String> {
    // NB: The names come from a page that may be compromised, so the error repeats only short ones.
    if namespace.len() > MAX_NAME_LENGTH || function.len() > MAX_NAME_LENGTH {
        return Err("The name of the function is too long".to_owned());
    }
    let Some(limit) = arguments_limit(namespace, function) else {
        return Err(format!("{namespace}.{function}() is not supported"));
    };
    if arguments_length > limit {
        return Err(format!("The arguments are longer than {limit} bytes of UTF-8"));
    }
    Ok(())
}

/// Reads the arguments of a request to the function of the namespace, a JSON array, once check_request() passes.
pub fn read_arguments(namespace: &str, function: &str, arguments_json: &str) -> Result<Vec<Value>, String> {
    check_request(namespace, function, arguments_json.len())?;
    match parse_json(arguments_json, "The arguments are")? {
        Value::Array(arguments) => Ok(arguments),
        _ => Err("The arguments are not a list".to_owned()),
    }
}

/// Checks that the details have only the properties, as other browsers check them against their schema.
pub(super) fn expect_properties(details: &Map<String, Value>, properties: &[&str]) -> Result<(), String> {
    match details.keys().find(|key| !properties.contains(&key.as_str())) {
        Some(key) => Err(format!(
            "Unexpected property \"{}\"",
            key.chars().take(64).collect::<String>()
        )),
        None => Ok(()),
    }
}

/// Parses JSON that a page sent, or says why the Hub does not read it, with the subject of the error, such as "The
/// arguments are".
// NB: The page counts the length of JSON in UTF-16 code units, and the Hub in bytes of UTF-8, so JSON with characters
//     outside ASCII can pass the page's check and fail the Hub's. serde_json also refuses JSON that nests deeper than
//     128, and the escape of a lone surrogate, which JSON.stringify() makes of a string with one.
fn parse_json(json: &str, subject: &str) -> Result<Value, String> {
    if json.len() > MAX_ARGUMENTS_LENGTH {
        return Err(format!("{subject} longer than {MAX_ARGUMENTS_LENGTH} bytes of UTF-8"));
    }
    serde_json::from_str::<Value>(json).map_err(|error| format!("{subject} not valid JSON: {error}"))
}

/// Why the text is not JSON that a page may answer a message with, if it is not.
pub fn response_error(json: &str) -> Option<String> {
    parse_json(json, "The response is").err()
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
fn send_message(extension_id: &str, arguments: &[Value]) -> Result<Answer, String> {
    let [target, message, options] = arguments else {
        return Err("Wrong number of arguments".to_owned());
    };
    if !options.is_null() && !options.is_object() {
        return Err("The options are not an object".to_owned());
    }
    // FIXME: Let extensions send messages to other extensions.
    if !target.is_null() && target.as_str() != Some(extension_id) {
        return Err(NO_RECEIVER_ERROR.to_owned());
    }
    message_json(message).map(Answer::SendMessage)
}

pub(super) fn message_json(message: &Value) -> Result<String, String> {
    if !message.is_string() {
        return Err("The message is not a string".to_owned());
    }
    Ok(message.to_string())
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connect
fn connect(extension_id: &str, arguments: &[Value]) -> Result<Answer, String> {
    let [target, connect_info] = arguments else {
        return Err("Wrong number of arguments".to_owned());
    };
    // FIXME: Let extensions connect to other extensions.
    if !target.is_null() && target.as_str() != Some(extension_id) {
        return Err(NO_RECEIVER_ERROR.to_owned());
    }
    Ok(Answer::Connect(port_name_of(connect_info)?))
}

/// The name of a port, as JSON, from the connectInfo of runtime.connect() or tabs.connect(), which is "" if it has
/// none.
pub fn port_name_of(connect_info: &Value) -> Result<String, String> {
    let name = match connect_info {
        Value::Null => None,
        Value::Object(object) => object.get("name"),
        _ => return Err("The connectInfo is not an object".to_owned()),
    };
    match name {
        None | Some(Value::Null) => Ok("\"\"".to_owned()),
        Some(Value::String(name)) => Ok(Value::String(name.clone()).to_string()),
        Some(_) => Err("The name of the port is not a string".to_owned()),
    }
}

/// The ID of a port, which the Hub gave out, as a page sent it.
fn port_id_of(value: &Value) -> Result<u64, String> {
    value.as_u64().ok_or_else(|| "The port ID is not valid".to_owned())
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage
fn storage_request(
    storage: Option<&mut ExtensionStorage>,
    is_content_script: bool,
    area: &str,
    function: &str,
    arguments: &[Value],
) -> Result<Answer, String> {
    let Some(storage) = storage else {
        return Err("The extension does not have the storage permission".to_owned());
    };
    let Some(area) = AreaName::parse(area) else {
        return Err(format!("storage.{area} is not supported"));
    };
    // https://developer.chrome.com/docs/extensions/reference/api/storage#method-StorageArea-setAccessLevel
    if function == "setAccessLevel" {
        if is_content_script {
            return Err("Context cannot set the storage access level".to_owned());
        }
        let level = match arguments {
            [Value::Object(options)] => options.get("accessLevel").and_then(Value::as_str),
            _ => None,
        };
        let Some(level) = level.and_then(AccessLevel::parse) else {
            return Err("The access level is not one".to_owned());
        };
        storage.set_access_level(area, level)?;
        return Ok(Answer::Result("null".to_owned()));
    }
    // NB: The extension may keep an area from its content scripts, which run in the processes of web pages.
    if is_content_script && storage.access_level(area) == AccessLevel::TrustedContexts {
        return Err("Access to storage is not allowed from this context.".to_owned());
    }
    Ok(match storage.handle(area, function, arguments)? {
        Outcome::Result(json) => Answer::Result(json),
        Outcome::Changed(event_arguments) => Answer::StorageChanged(event_arguments),
    })
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connectNative
fn connect_native(context: &Context, arguments: &[Value]) -> Result<Answer, String> {
    if !context.permissions.has("nativeMessaging") {
        return Err("The extension does not have the nativeMessaging permission".to_owned());
    }
    let [Value::String(name)] = arguments else {
        return Err("The name of the native application is not a string".to_owned());
    };
    if !native_messaging::is_valid_name(name) {
        return Err("Invalid native messaging host name specified.".to_owned());
    }
    let host = native_messaging::find_host(context.native_messaging_directories, name, context.extension_id);
    // FIXME: A host is not found if the path of the directory with its manifest is not UTF-8, as the answer is JSON.
    let paths = host
        .as_ref()
        .and_then(|host| Some((host.executable_path.to_str()?, host.manifest_path.to_str()?)));
    // The call resolves with null for a host that is not there, or that the extension may not start. Each namespace
    // has its own error for that, which the page makes.
    let Some((path, manifest_path)) = paths else {
        return Ok(Answer::Result("null".to_owned()));
    };
    Ok(Answer::ConnectNative(
        json!({ "path": path, "manifestPath": manifest_path }).to_string(),
    ))
}

fn expect_no_arguments(arguments: &[Value]) -> Result<(), String> {
    if !matches!(arguments, [] | [Value::Null]) {
        return Err("Too many arguments".to_owned());
    }
    Ok(())
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/PlatformInfo
fn platform_info() -> Value {
    let os = if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "windows") {
        "win"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "openbsd") {
        "openbsd"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86-64"
    } else if cfg!(target_arch = "x86") {
        "x86-32"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "riscv64") {
        "riscv64"
    } else if cfg!(target_arch = "arm") {
        "arm"
    } else {
        "noarch"
    };
    json!({ "os": os, "arch": arch })
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    const ID: &str = "test@extensions.tests.ladybird.org";
    static NO_PERMISSIONS: Permissions = Permissions {
        api: Vec::new(),
        hosts: Vec::new(),
        data_collection: Vec::new(),
    };

    fn context(storage: Option<&mut ExtensionStorage>) -> Context<'_> {
        Context {
            extension_id: ID,
            document: (1, 1),
            is_content_script: false,
            storage,
            rules: None,
            web_requests: None,
            alarms: None,
            menus: None,
            web_navigation: None,
            registered_content_scripts: None,
            user_scripts: None,
            manifest_version: 2,
            has_user_scripts_key: false,
            permissions: &NO_PERMISSIONS,
            optional_permissions: &NO_PERMISSIONS,
            granted_optional_permissions: &NO_PERMISSIONS,
            is_private_browsing_allowed: false,
            system_languages: "",
            uninstall_url: None,
            native_messaging_directories: &[],
        }
    }

    #[test]
    fn the_uninstall_url_is_an_http_or_https_url_of_bounded_length() {
        let mut uninstall_url = None;
        let mut set = |url: &str| {
            let context = Context {
                uninstall_url: Some(&mut uninstall_url),
                ..context(None)
            };
            handle_request(context, "runtime", "setUninstallURL", &json!([url]).to_string())
        };
        assert!(!is_error(&set("https://example.com/bye")));
        assert!(is_error(&set("ftp://example.com/")));
        assert!(is_error(&set("not a URL")));
        assert!(is_error(&set(&format!("https://example.com/{}", "a".repeat(1024)))));
        // NB: A URL whose characters JSON escapes to six bytes each still fits.
        let escaped = format!("https://example.com/#{}", "\u{1}".repeat(1002));
        assert!(!is_error(&set(&escaped)));
        assert!(!is_error(&set("https://example.com/bye")));
        assert_eq!(uninstall_url.as_deref(), Some("https://example.com/bye"));
        let mut set = |arguments: &str| {
            let context = Context {
                uninstall_url: Some(&mut uninstall_url),
                ..context(None)
            };
            handle_request(context, "runtime", "setUninstallURL", arguments)
        };
        assert!(is_error(&set("[1]")));
        assert!(!is_error(&set(r#"[""]"#)));
        assert_eq!(uninstall_url, None);
    }

    fn is_error(answer: &Answer) -> bool {
        matches!(answer, Answer::Error(_))
    }

    #[test]
    fn system_languages_go_only_to_a_script_that_asks() {
        // NB: BrowserInfo, which the bootstrap of pages and content scripts comes from, has no languages of the system.
        let languages = |is_content_script: bool, system_languages: &str| {
            let context = Context {
                is_content_script,
                system_languages,
                ..context(None)
            };
            handle_request(context, "i18n", "getPreferredSystemLanguages", "[]")
        };
        assert_eq!(
            languages(false, "sv-SE,en-GB"),
            Answer::Result(r#"["sv-SE","en-GB"]"#.to_owned())
        );
        assert_eq!(languages(true, "sv-SE"), Answer::Result(r#"["sv-SE"]"#.to_owned()));
        assert_eq!(languages(false, ""), Answer::Result(r#"["en-US"]"#.to_owned()));
        assert!(is_error(&handle_request(
            context(None),
            "i18n",
            "getPreferredSystemLanguages",
            "[1]"
        )));
    }

    #[test]
    fn platform_info_takes_no_arguments() {
        let Answer::Result(info) = handle_request(context(None), "runtime", "getPlatformInfo", "[]") else {
            panic!("getPlatformInfo() fails");
        };
        let info: Value = serde_json::from_str(&info).unwrap();
        assert!(info["os"].is_string());
        assert!(info["arch"].is_string());
        assert!(info.get("nacl_arch").is_none());
        if cfg!(target_arch = "aarch64") {
            assert_eq!(info["arch"], "arm64");
        } else if cfg!(target_arch = "x86_64") {
            assert_eq!(info["arch"], "x86-64");
        } else if cfg!(target_arch = "riscv64") {
            assert_eq!(info["arch"], "riscv64");
        }
        assert!(!is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            "[null]"
        )));
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            "[1]"
        )));
    }

    #[test]
    fn ports_have_names_and_ids_that_the_hub_gave_out() {
        let request = |function: &str, arguments: &str| handle_request(context(None), "runtime", function, arguments);
        assert_eq!(request("connect", "[null,null]"), Answer::Connect("\"\"".to_owned()));
        assert_eq!(
            request("connect", &format!(r#"["{ID}",{{"name":"a\"b"}}]"#)),
            Answer::Connect(r#""a\"b""#.to_owned())
        );
        assert_eq!(
            request("connect", r#"["other@example.org",null]"#),
            Answer::Error(NO_RECEIVER_ERROR.to_owned())
        );
        assert!(is_error(&request("connect", r#"[null,{"name":1}]"#)));
        assert!(is_error(&request("connect", "[null,1]")));
        assert!(is_error(&request("connect", "[null]")));
        for message in [r#"{"a":[1]}"#, r#""YWJj""#] {
            assert_eq!(
                request("postPortMessage", &format!("[7,{message}]")),
                Answer::PostPortMessage {
                    port_id: 7,
                    message_json: message.to_owned()
                }
            );
        }
        assert!(is_error(&request("postPortMessage", r#"[-1,1]"#)));
        assert!(is_error(&request("postPortMessage", r#"["7",1]"#)));
        assert_eq!(request("disconnectPort", "[7]"), Answer::DisconnectPort(7));
        assert!(is_error(&request("disconnectPort", "[1.5]")));
        assert_eq!(request("reload", "[]"), Answer::Reload);
        let long_name = format!(r#"[null,{{"name":"{}"}}]"#, "a".repeat(MAX_CONNECT_ARGUMENTS_LENGTH));
        assert!(is_error(&request("connect", &long_name)));
    }

    #[test]
    fn one_time_messages_are_opaque_strings() {
        let send = |arguments: &str| handle_request(context(None), "runtime", "sendMessage", arguments);
        assert!(is_error(&send("[null,{},null]")));
        assert_eq!(
            send(r#"[null,"not a record",null]"#),
            Answer::SendMessage(r#""not a record""#.to_owned())
        );
        assert!(check_request("runtime", "sendMessage", MAX_ARGUMENTS_LENGTH + 1).is_err());
    }

    #[test]
    fn messages_go_only_to_the_extension_itself() {
        let message = Answer::SendMessage(r#""YWJj""#.to_owned());
        assert_eq!(
            handle_request(context(None), "runtime", "sendMessage", r#"[null,"YWJj",null]"#),
            message
        );
        let to_itself = format!(r#"["{ID}","YWJj",{{}}]"#);
        assert_eq!(
            handle_request(context(None), "runtime", "sendMessage", &to_itself),
            message
        );
        assert_eq!(
            handle_request(
                context(None),
                "runtime",
                "sendMessage",
                r#"["other@example.org",1,null]"#
            ),
            Answer::Error(NO_RECEIVER_ERROR.to_owned())
        );
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "sendMessage",
            "[null,1]"
        )));
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "sendMessage",
            "[null,1,2]"
        )));
    }

    #[test]
    fn a_native_application_is_one_of_a_host_that_allows_the_extension() {
        let directory = TemporaryDirectory::new("api-native-messaging");
        let path = directory.path.join("app");
        let manifest = |name: &str, extension_id: &str| {
            let manifest = json!({ "name": name, "path": path, "type": "stdio", "allowed_extensions": [extension_id] });
            directory.write(&format!("{name}.json"), &manifest.to_string());
        };
        manifest("com.example.app", ID);
        manifest("com.example.other_app", "other@example.org");
        let directories = [directory.path.clone()];

        let request = |permissions: &Permissions, is_content_script: bool, arguments: &str| {
            let mut context = context(None);
            context.permissions = permissions;
            context.is_content_script = is_content_script;
            context.native_messaging_directories = &directories;
            handle_request(context, "runtime", "connectNative", arguments)
        };
        let native_messaging = Permissions {
            api: vec!["nativeMessaging".to_owned()],
            ..Permissions::default()
        };
        let host = json!({ "path": path, "manifestPath": directory.path.join("com.example.app.json") });
        assert_eq!(
            request(&native_messaging, false, r#"["com.example.app"]"#),
            Answer::ConnectNative(host.to_string())
        );
        for name in ["com.example.other_app", "com.example.app_1", "Com.example"] {
            assert_eq!(
                request(&native_messaging, false, &format!("[{name:?}]")),
                Answer::Result("null".to_owned()),
                "{name}"
            );
        }
        for name in ["", "com..example", ".com", "com.", "com example"] {
            assert_eq!(
                request(&native_messaging, false, &format!("[{name:?}]")),
                Answer::Error("Invalid native messaging host name specified.".to_owned()),
                "{name}"
            );
        }
        assert!(is_error(&request(&native_messaging, false, "[1]")));
        assert!(is_error(&request(&native_messaging, true, r#"["com.example.app"]"#)));
        assert_eq!(
            request(&NO_PERMISSIONS, false, r#"["com.example.app"]"#),
            Answer::Error("The extension does not have the nativeMessaging permission".to_owned())
        );
    }

    #[test]
    fn alarms_need_the_permission() {
        assert_eq!(
            handle_request(context(None), "alarms", "getAll", "[]"),
            Answer::Error("The extension does not have the alarms permission".to_owned())
        );
        let mut alarms = ExtensionAlarms::default();
        let mut context = context(None);
        context.alarms = Some(&mut alarms);
        assert_eq!(
            handle_request(context, "alarms", "getAll", "[]"),
            Answer::Result("[]".to_owned())
        );
    }

    #[test]
    fn content_scripts_use_only_the_areas_that_the_extension_opens_to_them() {
        let mut storage = ExtensionStorage::new(None, false);
        let mut request = |is_content_script: bool, namespace: &str, function: &str, arguments: &str| {
            let mut context = context(Some(&mut storage));
            context.is_content_script = is_content_script;
            handle_request(context, namespace, function, arguments)
        };
        let refused = Answer::Error("Access to storage is not allowed from this context.".to_owned());
        assert_eq!(
            request(true, "storage.local", "get", "[null]"),
            Answer::Result("{}".to_owned())
        );
        assert_eq!(request(true, "storage.session", "get", "[null]"), refused);
        assert_eq!(
            request(
                true,
                "storage.local",
                "setAccessLevel",
                r#"[{"accessLevel":"TRUSTED_CONTEXTS"}]"#
            ),
            Answer::Error("Context cannot set the storage access level".to_owned())
        );
        let set = |level: &str| format!(r#"[{{"accessLevel":"{level}"}}]"#);
        assert_eq!(
            request(false, "storage.local", "setAccessLevel", &set("TRUSTED_CONTEXTS")),
            Answer::Result("null".to_owned())
        );
        assert_eq!(request(true, "storage.local", "get", "[null]"), refused);
        assert_eq!(request(true, "storage.local", "set", r#"[{"a":1}]"#), refused);
        assert_eq!(
            request(false, "storage.local", "get", "[null]"),
            Answer::Result("{}".to_owned())
        );
        assert!(is_error(&request(
            false,
            "storage.local",
            "setAccessLevel",
            &set("ALL")
        )));
        request(
            false,
            "storage.session",
            "setAccessLevel",
            &set("TRUSTED_AND_UNTRUSTED_CONTEXTS"),
        );
        assert_eq!(
            request(true, "storage.session", "get", "[null]"),
            Answer::Result("{}".to_owned())
        );
    }

    #[test]
    fn storage_needs_the_permission() {
        let mut storage = ExtensionStorage::new(None, false);
        assert_eq!(
            handle_request(context(Some(&mut storage)), "storage.local", "set", r#"[{"a":1}]"#),
            Answer::StorageChanged(Some(r#"[{"a":{"newValue":1}},"local"]"#.to_owned()))
        );
        assert_eq!(
            handle_request(context(Some(&mut storage)), "storage.local", "get", r#"["a"]"#),
            Answer::Result(r#"{"a":1}"#.to_owned())
        );
        assert!(is_error(&handle_request(
            context(Some(&mut storage)),
            "storage.other",
            "get",
            "[null]"
        )));
        assert_eq!(
            handle_request(context(None), "storage.local", "get", "[null]"),
            Answer::Error("The extension does not have the storage permission".to_owned())
        );
    }

    #[test]
    fn only_an_extension_page_with_identity_can_start_a_flow() {
        let permissions = Permissions {
            api: vec!["identity".to_owned()],
            ..Default::default()
        };
        let launch = |permissions: &Permissions, is_content_script| {
            let mut caller = context(None);
            caller.permissions = permissions;
            caller.is_content_script = is_content_script;
            handle_request(
                caller,
                "identity",
                "launchWebAuthFlow",
                r#"[{"url":"https://example.org/"}]"#,
            )
        };
        assert!(is_error(&launch(&NO_PERMISSIONS, false)));
        assert!(is_error(&launch(&permissions, true)));
        assert!(!is_error(&launch(&permissions, false)));
    }

    #[test]
    fn identity_checks_the_decoded_redirect_against_the_callers_id() {
        let permissions = Permissions {
            api: vec!["identity".to_owned()],
            ..Default::default()
        };
        let launch = |url: &str| {
            let mut caller = context(None);
            caller.permissions = &permissions;
            caller.extension_id = "abc";
            handle_request(
                caller,
                "identity",
                "launchWebAuthFlow",
                &json!([{ "url": url }]).to_string(),
            )
        };
        let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
        let start = "https://example.org/?redirect_uri=";
        let host = format!("{hash}.extensions.allizom.org");
        assert!(!is_error(&launch(&format!("{start}https%3A%2F%2F{host}%2Fdone"))));
        assert!(!is_error(&launch(&format!(
            "{start}http://127.0.0.1/mozoauth2/{hash}/done"
        ))));
        for redirect in [
            format!("https://{host}.example.org/"),
            format!("https://{host}@example.org/"),
            format!("https://{host}:8000/"),
            format!("http://127.0.0.1:8000/mozoauth2/{hash}"),
            format!("http://127.0.0.1/mozoauth2/{hash}/../other"),
            "https://other.extensions.allizom.org/".to_owned(),
        ] {
            assert_eq!(
                launch(&format!("{start}{redirect}")),
                Answer::Error("redirect_uri not allowed".to_owned())
            );
        }
        assert_eq!(
            launch(&format!("{start}%")),
            Answer::Error("redirect_uri is invalid".to_owned())
        );
        assert_eq!(
            launch("file:///home"),
            Answer::Error("details.url is invalid".to_owned())
        );
    }

    #[test]
    fn requests_that_are_not_understood_fail() {
        assert_eq!(
            handle_request(context(None), "runtime", "nothing", "[]"),
            Answer::Error("runtime.nothing() is not supported".to_owned())
        );
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            "{}"
        )));
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            "["
        )));
        assert!(is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            &"[".repeat(100_000)
        )));
        assert!(response_error("{").is_some_and(|error| error.starts_with("The response is not valid JSON")));
        assert!(response_error("[1]").is_none());
        assert!(response_error(&format!("{}{}", "[".repeat(200), "]".repeat(200))).is_some());
        assert!(response_error(r#""\ud800""#).is_some());
    }

    #[test]
    fn requests_are_checked_before_their_arguments_are_read() {
        let long_name = "a".repeat(MAX_NAME_LENGTH + 1);
        for (namespace, function) in [(long_name.as_str(), "getPlatformInfo"), ("runtime", long_name.as_str())] {
            assert_eq!(
                handle_request(context(None), namespace, function, "["),
                Answer::Error("The name of the function is too long".to_owned())
            );
        }
        assert_eq!(
            handle_request(context(None), "nothing", "nothing", "["),
            Answer::Error("nothing.nothing() is not supported".to_owned())
        );
        let long_arguments = format!("[{}]", " ".repeat(SMALL_ARGUMENTS_LENGTH));
        assert_eq!(
            handle_request(context(None), "runtime", "getPlatformInfo", &long_arguments),
            Answer::Error(format!(
                "The arguments are longer than {SMALL_ARGUMENTS_LENGTH} bytes of UTF-8"
            ))
        );
        let arguments = format!("[{}]", " ".repeat(SMALL_ARGUMENTS_LENGTH - 2));
        assert!(!is_error(&handle_request(
            context(None),
            "runtime",
            "getPlatformInfo",
            &arguments
        )));
        // NB: remove() takes every ID that create() takes, whose JSON may be six times as long.
        let id = "\u{1}".repeat(menus::MAX_ID_LENGTH);
        assert!(read_arguments("menus", "remove", &json!([id]).to_string()).is_ok());
        // NB: The ID of a user script may be as long as what register() takes.
        let ids = json!([{ "ids": ["a".repeat(SMALL_ARGUMENTS_LENGTH)] }]).to_string();
        for function in ["getScripts", "unregister"] {
            assert!(read_arguments("userScripts", function, &ids).is_ok());
        }
    }
}
