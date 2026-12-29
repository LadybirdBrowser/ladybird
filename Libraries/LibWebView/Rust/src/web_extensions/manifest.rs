/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The manifest.json of a WebExtension, Manifest V2 or V3. Manifest V3 is read as the format of extensions that run as
//! the ones of moz-extension: URLs do: the background is a page, made from `background.scripts` if it names no page,
//! and never a service worker.
//!
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json

use std::fmt;

use libwebcommon_rust::web_extensions::content_script::{ContentScriptMatcher, ContentScriptMatcherInit};
use libwebcommon_rust::web_extensions::match_pattern::{MatchPattern, MatchPatternSet};
use serde_json::{Map, Value};

use super::permission_text::is_data_collection_permission;

/// The most bytes that the text of a manifest.json may take. The manifest comes from the extension's directory, so this
/// bounds the memory and time that reading it takes.
pub const MAX_MANIFEST_LENGTH: usize = 1024 * 1024;
/// The most bytes that all strings of the manifest may take once its messages are put in.
pub const MAX_LOCALIZED_MANIFEST_LENGTH: usize = 16 * 1024 * 1024;
/// The most bytes that the version of a manifest may take.
pub const MAX_VERSION_LENGTH: usize = 128;
/// The most bytes that the name of a locale may take, as in "en" or "pt_BR".
pub const MAX_LOCALE_LENGTH: usize = 32;
/// The most match patterns and globs that a manifest may have, in its content scripts, page action and permissions. Each
/// one is checked against the URL of every document the extension might touch.
pub const MAX_MATCH_PATTERNS: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestErrorKind {
    Invalid,
    /// The manifest asks for what the browser does not have.
    Unsupported,
    TooLarge,
}

/// What is wrong with a manifest, and at which key, such as "content_scripts[1].matches".
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManifestError {
    pub key: String,
    pub message: String,
    pub kind: ManifestErrorKind,
}

impl ManifestError {
    pub(crate) fn new(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            message: message.into(),
            kind: ManifestErrorKind::Invalid,
        }
    }

    fn unsupported(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: ManifestErrorKind::Unsupported,
            ..Self::new(key, message)
        }
    }

    fn too_large(message: impl Into<String>) -> Self {
        Self {
            kind: ManifestErrorKind::TooLarge,
            ..Self::new("", message)
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.key.is_empty() {
            return formatter.write_str(&self.message);
        }
        write!(formatter, "{}: {}", self.key, self.message)
    }
}

type Result<T> = std::result::Result<T, ManifestError>;

/// An icon in each size it comes in, or one for every size.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Icon {
    Any(String),
    Sizes(Vec<(u32, String)>),
}

/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/background
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Background {
    Page {
        page: String,
        persistent: bool,
    },
    Scripts {
        scripts: Vec<String>,
        is_module: bool,
        persistent: bool,
    },
}

/// The toolbar button is browser_action in Manifest V2 and action in Manifest V3. In either version, page_action
/// takes its place if the extension has only a page action.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/browser_action
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/action
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/page_action
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrowserAction {
    pub is_page_action: bool,
    pub theme_icons: Vec<ThemeIcon>,
    pub default_disabled: bool,
    pub show_matches: MatchPatternSet,
    pub hide_matches: MatchPatternSet,
    pub default_icon: Option<Icon>,
    pub default_title: Option<String>,
    pub default_popup: Option<String>,
    pub default_area: Option<String>,
    pub browser_style: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeIcon {
    pub size: u32,
    pub light: String,
    pub dark: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SidebarAction {
    pub default_panel: String,
    pub default_title: Option<String>,
    pub default_icon: Option<Icon>,
    pub open_at_install: bool,
}

/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/commands
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: Option<String>,
    // Kept as the manifest has it, with a key for each platform.
    pub suggested_key: Option<Value>,
}

/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts#run_at
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RunAt {
    DocumentStart,
    DocumentEnd,
    #[default]
    DocumentIdle,
}

/// The world that the scripts of an entry of content_scripts run in: one of the extension's own, with the API of content
/// scripts, or the page's own, with what the page has, and that the page can see and change.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts#world
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ContentScriptWorld {
    #[default]
    Isolated,
    Main,
}

/// An entry of content_scripts, with the paths of its files as the manifest names them.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContentScriptEntry {
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub include_globs: Option<Vec<String>>,
    pub exclude_globs: Option<Vec<String>>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: RunAt,
    pub world: ContentScriptWorld,
    pub all_frames: bool,
    pub match_about_blank: bool,
    pub match_origin_as_fallback: bool,
}

/// The options page: options_ui, or options_page, which always opens in a tab.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/options_ui
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/options_page
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OptionsUi {
    pub page: String,
    pub open_in_tab: bool,
    pub browser_style: Option<bool>,
}

/// The permissions of permissions or optional_permissions: the names of APIs, and the match patterns of hosts. In
/// Manifest V3, the hosts are those of host_permissions or optional_host_permissions.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/permissions
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/host_permissions
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Permissions {
    pub api: Vec<String>,
    pub hosts: Vec<String>,
    /// The kinds of data that the extension shares with its developer, such as "locationInfo", as the required or the
    /// optional list of browser_specific_settings.gecko.data_collection_permissions names them.
    pub data_collection: Vec<String>,
}

impl Permissions {
    /// Whether the manifest asks for the API permission, such as "storage".
    pub fn has(&self, permission: &str) -> bool {
        self.api.iter().any(|name| name == permission)
    }

    /// Whether the extension may share the kind of data with its developer.
    pub fn has_data_collection(&self, kind: &str) -> bool {
        self.data_collection.iter().any(|name| name == kind)
    }

    pub fn is_empty(&self) -> bool {
        self.api.is_empty() && self.hosts.is_empty() && self.data_collection.is_empty()
    }
}

/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/browser_specific_settings
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrowserSpecificSettings {
    pub id: Option<String>,
    pub strict_min_version: Option<String>,
    pub strict_max_version: Option<String>,
    // Kept as the manifest has it.
    pub value: Option<Value>,
}

/// Files of an extension that pages other than the extension's own may load, and which pages may load them.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/web_accessible_resources
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WebAccessibleResourcesEntry {
    /// The paths of the files, relative to the extension's directory, in which "*" stands for any run of characters.
    pub resources: Vec<String>,
    /// Who may load the files: anyone, in Manifest V2, or the pages that the entry names, in Manifest V3.
    pub allowed: Option<WebAccessibleResourcesRequesters>,
}

/// The pages that an entry of web_accessible_resources of Manifest V3 lets load its files: those whose URLs `matches`
/// matches, and those of the extensions of `extension_ids`, in which "*" stands for every extension.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WebAccessibleResourcesRequesters {
    pub matches: Vec<String>,
    pub extension_ids: Vec<String>,
}

/// The default Content Security Policy of the pages of a Manifest V2 extension.
pub const DEFAULT_CONTENT_SECURITY_POLICY: &str = "script-src 'self'; object-src 'self';";

/// The default Content Security Policy of the pages of a Manifest V3 extension.
pub const DEFAULT_CONTENT_SECURITY_POLICY_V3: &str = "script-src 'self'; upgrade-insecure-requests;";

/// The policy that the pages of a Manifest V3 extension run under besides their own, so that, whatever their own
/// allows, they run no inline script, and no script from outside the extension.
pub const BASE_CONTENT_SECURITY_POLICY_V3: &str = "script-src 'self' 'wasm-unsafe-eval';";

// The directives that decide where scripts come from: a custom policy must keep each of them to the extension's own
// files.
const SCRIPT_DIRECTIVES: &[&str] = &[
    "default-src",
    "script-src",
    "script-src-elem",
    "script-src-attr",
    "worker-src",
    "child-src",
];

/// Checks a custom `content_security_policy` of a Manifest V2 extension, or `content_security_policy.extension_pages`
/// of a Manifest V3 one, and says what is wrong with it.
///
/// The policy must have a `script-src` or `default-src` directive, `script-src` must allow 'self', and the directives
/// that decide where scripts come from may allow only the keywords 'self', 'none', 'unsafe-eval' and
/// 'wasm-unsafe-eval', and hash sources. `*`, nonces, 'unsafe-inline', 'strict-dynamic', `data:` and other sources
/// would let the extension run code that is not in its package, so a policy with any of them is not used. An
/// `object-src` directive may allow only 'self' and 'none', and a policy with a control character or a comma is not
/// used either.
///
/// INTEROP: A Manifest V2 policy may also name what other browsers take there: https hosts, http and https sources of
///          localhost and 127.0.0.1, moz-extension hosts, and the schemes `blob:` and `filesystem:`. The base policy
///          that such a policy runs together with still loads no script from any of those hosts.
///
/// So the policy that the extension's pages run under never lets them run scripts or load plugin content from outside
/// the extension's package: a custom policy without `script-src` or `object-src` gets the default directive for it.
///
/// A Manifest V3 extension may not allow 'unsafe-eval', and none of the sources above either.
pub fn check_content_security_policy(policy: &str, manifest_version: u64) -> std::result::Result<(), String> {
    // NB: A comma separates policies, and a line break could end the header that carries the policy. CSP drops a
    //     directive with a character that is not ASCII, so that the engine would not use what is checked here.
    if policy
        .chars()
        .any(|character| !character.is_ascii() || character.is_control() || character == ',')
    {
        return Err("The policy must have only ASCII characters, and no control character or comma".to_owned());
    }
    let mut seen_directives: Vec<String> = Vec::new();
    let mut has_script_or_default_src = false;
    for directive in policy.split(';') {
        let mut tokens = directive.split_ascii_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        // As in CSP, only the first directive of a name counts.
        if seen_directives.contains(&name) {
            continue;
        }
        seen_directives.push(name.clone());
        if name == "object-src" {
            let mut sources = tokens;
            if let Some(source) =
                sources.find(|source| !matches!(source.to_ascii_lowercase().as_str(), "'self'" | "'none'"))
            {
                return Err(format!(
                    "'object-src' must not allow '{source}': only 'self' and 'none' are allowed"
                ));
            }
            continue;
        }
        if !SCRIPT_DIRECTIVES.contains(&name.as_str()) {
            continue;
        }
        let mut allows_self = false;
        for source in tokens {
            let lowercase = source.to_ascii_lowercase();
            match lowercase.as_str() {
                "'self'" => allows_self = true,
                "'unsafe-eval'" if manifest_version >= 3 => {
                    return Err(format!(
                        "'{name}' must not allow 'unsafe-eval' in Manifest V3: only 'self', 'none', \
                         'wasm-unsafe-eval' and hash sources are allowed"
                    ));
                }
                "'none'" | "'unsafe-eval'" | "'wasm-unsafe-eval'" => {}
                _ if is_hash_source(&lowercase) => {}
                _ if manifest_version < 3 && is_other_manifest_v2_source(&lowercase) => {}
                _ if manifest_version < 3 => {
                    return Err(format!(
                        "'{name}' must not allow '{source}': only 'self', 'none', 'unsafe-eval', \
                         'wasm-unsafe-eval', hash sources, https hosts, localhost, moz-extension hosts, blob: and \
                         filesystem: are allowed"
                    ));
                }
                _ => {
                    return Err(format!(
                        "'{name}' must not allow '{source}': only 'self', 'none', 'unsafe-eval', \
                         'wasm-unsafe-eval' and hash sources are allowed"
                    ));
                }
            }
        }
        if name == "script-src" && !allows_self {
            return Err("'script-src' must allow 'self'".to_owned());
        }
        if name == "script-src" || name == "default-src" {
            has_script_or_default_src = true;
        }
    }
    if !has_script_or_default_src {
        return Err("A 'script-src' or 'default-src' directive is required".to_owned());
    }
    Ok(())
}

// Whether a source that is not a keyword or hash is one that other browsers take in a Manifest V2 policy.
fn is_other_manifest_v2_source(source: &str) -> bool {
    if matches!(source, "blob:" | "filesystem:") {
        return true;
    }
    let Some((scheme, rest)) = source.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', ':']).next().unwrap_or("");
    let is_local = matches!(host, "localhost" | "127.0.0.1");
    match scheme {
        "http" => is_local,
        // NB: Other browsers refuse a wildcard over a public suffix. Without the list here, a wildcard is taken only
        //     over a host with at least two labels.
        "https" => {
            is_local
                || match host.strip_prefix("*.") {
                    Some(rest) => is_host_of_labels(rest) && rest.trim_end_matches('.').contains('.'),
                    None => is_host_of_labels(host),
                }
        }
        "moz-extension" => is_host_of_labels(host),
        _ => false,
    }
}

// Whether the host is non-empty labels without a wildcard, with at most one dot at its end.
fn is_host_of_labels(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty() && host.split('.').all(|label| !label.is_empty() && !label.contains('*'))
}

fn is_hash_source(source: &str) -> bool {
    ["'sha256-", "'sha384-", "'sha512-"]
        .iter()
        .any(|prefix| source.starts_with(prefix) && source.ends_with('\'') && source.len() > prefix.len() + 1)
}

// Adds the directives of the default policy that a custom policy does not have.
fn with_default_directives(policy: &str) -> String {
    let has_directive = |wanted: &str| {
        policy.split(';').any(|directive| {
            directive
                .split_ascii_whitespace()
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        })
    };
    let mut policy = policy.trim_end().trim_end_matches(';').trim_end().to_owned();
    for name in ["script-src", "object-src"] {
        if !has_directive(name) {
            policy.push_str(&format!("; {name} 'self'"));
        }
    }
    policy
}

/// The policy that the pages of a Manifest V2 extension with a custom policy run under besides it, so that, whatever
/// hosts the custom policy names, they load scripts only from the extension's package and from the blob: URLs that its
/// own pages create: remote hosts load nothing. It allows nothing else that the custom policy does not allow itself: it
/// takes only the hash sources, `blob:`, 'unsafe-eval' and 'wasm-unsafe-eval' of the custom policy's directives that
/// decide where scripts come from.
/// AD-HOC: Other browsers' base policy also allows https://*, http://localhost:*, http://127.0.0.1:*, filesystem: and
///         'unsafe-inline'.
fn manifest_v2_base_content_security_policy(policy: &str) -> String {
    let mut seen_directives: Vec<String> = Vec::new();
    let mut base = "script-src 'self'".to_owned();
    for directive in policy.split(';') {
        let mut tokens = directive.split_ascii_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        // As in CSP, only the first directive of a name counts.
        if seen_directives.contains(&name) {
            continue;
        }
        seen_directives.push(name.clone());
        if !SCRIPT_DIRECTIVES.contains(&name.as_str()) {
            continue;
        }
        for source in tokens {
            let lowercase = source.to_ascii_lowercase();
            let is_taken = is_hash_source(&lowercase)
                || matches!(lowercase.as_str(), "blob:" | "'unsafe-eval'" | "'wasm-unsafe-eval'");
            if is_taken && !base.split(' ').any(|taken| taken == source) {
                base.push(' ');
                base.push_str(source);
            }
        }
    }
    base.push(';');
    base
}

/// The policy that the pages and workers of a Manifest V2 extension run under.
///
/// INTEROP: Manifest V2 extensions compile WebAssembly under a policy without 'wasm-unsafe-eval', as they could
///          before CSP covered WebAssembly. So the directive that governs it gets 'wasm-unsafe-eval' when it allows
///          neither that nor 'unsafe-eval'. String eval stays blocked unless the policy has 'unsafe-eval'.
fn extension_pages_content_security_policy(policy: &str) -> String {
    let directives: Vec<&str> = policy.split(';').collect();
    let names: Vec<String> = directives
        .iter()
        .map(|directive| {
            directive
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        })
        .collect();
    // WebAssembly compilation consults the first 'script-src', else the first 'default-src'.
    let governing = names
        .iter()
        .position(|name| name == "script-src")
        .or_else(|| names.iter().position(|name| name == "default-src"));
    let Some(index) = governing else {
        return policy.to_owned();
    };
    let allows_wasm = directives[index].split_ascii_whitespace().skip(1).any(|source| {
        source.eq_ignore_ascii_case("'unsafe-eval'") || source.eq_ignore_ascii_case("'wasm-unsafe-eval'")
    });
    if allows_wasm {
        return policy.to_owned();
    }
    let mut directives: Vec<String> = directives.iter().map(|directive| (*directive).to_owned()).collect();
    let directive = &mut directives[index];
    let trimmed_length = directive.trim_end().len();
    directive.insert_str(trimmed_length, " 'wasm-unsafe-eval'");
    directives.join(";")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub manifest_version: u64,
    pub name: String,
    pub short_name: Option<String>,
    pub version: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub default_locale: Option<String>,
    pub icons: Vec<(u32, String)>,
    pub background: Option<Background>,
    pub browser_action: Option<BrowserAction>,
    pub commands: Vec<Command>,
    pub content_scripts: Vec<ContentScriptEntry>,
    pub options_ui: Option<OptionsUi>,
    pub new_tab_page: Option<String>,
    pub permissions: Permissions,
    /// The host permissions that only content scripts give, which keep_approved_hosts() may take away again.
    content_script_hosts: Vec<String>,
    pub optional_permissions: Permissions,
    pub web_accessible_resources: Vec<WebAccessibleResourcesEntry>,
    pub browser_specific_settings: BrowserSpecificSettings,
    /// The manifest's custom policy, if it has one that `check_content_security_policy()` takes.
    pub content_security_policy: Option<String>,
    /// Why the manifest's custom policy is not used, if it is not.
    pub content_security_policy_error: Option<String>,
    // What `content_security_policy()` gives.
    extension_pages_content_security_policy: String,
    pub sidebar_action: Option<SidebarAction>,
    pub side_panel: Option<String>,
    /// The legacy user scripts of Manifest V2.
    pub user_scripts: Option<UserScripts>,
    /// Whether the manifest's incognito key keeps the user from letting the extension run in private windows.
    pub incognito_not_allowed: bool,
    /// The keys of the manifest that are not modeled above, as the manifest has them.
    pub other_keys: Map<String, Value>,
    /// What the manifest has that is not used, such as a host permission that is not a valid match pattern.
    pub warnings: Vec<String>,
}

const MODELED_KEYS: &[&str] = &[
    "manifest_version",
    "name",
    "short_name",
    "version",
    "description",
    "author",
    "default_locale",
    "icons",
    "background",
    "browser_action",
    "page_action",
    "action",
    "commands",
    "content_scripts",
    "options_ui",
    "options_page",
    "chrome_url_overrides",
    "permissions",
    "optional_permissions",
    "host_permissions",
    "optional_host_permissions",
    "web_accessible_resources",
    "browser_specific_settings",
    "applications",
    "content_security_policy",
    "sidebar_action",
    "side_panel",
    "user_scripts",
    "incognito",
];

/// Parses the text of a manifest.json into its JSON object, which is to be localized before it is read.
pub fn parse_json(text: &str) -> Result<Map<String, Value>> {
    if text.len() > MAX_MANIFEST_LENGTH {
        return Err(ManifestError::too_large(format!(
            "The manifest is longer than {MAX_MANIFEST_LENGTH} bytes"
        )));
    }
    // A UTF-8 byte order mark may start the file.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = strip_line_comments(text);
    let value: Value =
        serde_json::from_str(&text).map_err(|error| ManifestError::new("", format!("Invalid JSON: {error}")))?;
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(ManifestError::new("", "The manifest is not a JSON object")),
    }
}

/// The JSON text with each "//" comment outside of a string replaced by spaces, up to the end of its line.
///
/// INTEROP: Manifests and their messages may have "//" comments, though JSON has none. Block comments stay invalid
///          JSON. Spaces keep the line and column of what follows, for the error messages of the JSON parser.
pub(crate) fn strip_line_comments(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else if character == '"' {
            in_string = true;
        } else if character == '/' && characters.peek() == Some(&'/') {
            result.push(' ');
            while let Some(&next) = characters.peek() {
                if next == '\n' || next == '\r' {
                    break;
                }
                result.push(' ');
                characters.next();
            }
            continue;
        }
        result.push(character);
    }
    result
}

/// The default_locale of a manifest's JSON object, which says where its messages are before it can be localized.
pub fn default_locale(object: &Map<String, Value>) -> Result<Option<String>> {
    let locale = Reader::new(object, "").string("default_locale")?;
    // NB: The locale names a directory under _locales, so it may not name any other path.
    if let Some(locale) = &locale
        && !is_valid_locale(locale)
    {
        return Err(ManifestError::new(
            "default_locale",
            format!("Expected a locale of 1 to {MAX_LOCALE_LENGTH} ASCII letters, digits, \"_\" and \"-\""),
        ));
    }
    Ok(locale)
}

fn is_valid_locale(locale: &str) -> bool {
    !locale.is_empty()
        && locale.len() <= MAX_LOCALE_LENGTH
        && locale
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Replaces "__MSG_name__" in each string of the manifest, its keys left alone.
pub fn localize(value: &mut Value, localize_string: &dyn Fn(&str) -> Option<String>) -> Result<()> {
    fn localize_value(
        value: &mut Value,
        localize_string: &dyn Fn(&str) -> Option<String>,
        length: &mut usize,
    ) -> Result<()> {
        let too_long = || ManifestError::too_large("The localized manifest is too long");
        match value {
            Value::String(string) if string.contains("__MSG_") => {
                *string = localize_string(string).ok_or_else(too_long)?;
                *length += string.len();
                if *length > MAX_LOCALIZED_MANIFEST_LENGTH {
                    return Err(too_long());
                }
            }
            Value::Array(values) => {
                for value in values {
                    localize_value(value, localize_string, length)?;
                }
            }
            Value::Object(object) => {
                for value in object.values_mut() {
                    localize_value(value, localize_string, length)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    localize_value(value, localize_string, &mut 0)
}

// Reads the values of a JSON object, naming each key it finds fault with by its path from the manifest.
struct Reader<'a> {
    object: &'a Map<String, Value>,
    path: String,
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/incognito
fn read_incognito(reader: &Reader, warnings: &mut Vec<String>) -> bool {
    match reader.value("incognito").map(|value| value.as_str()) {
        None | Some(Some("spanning")) => false,
        Some(Some("not_allowed")) => true,
        // NB: As other browsers do, "split" is not supported and is read as "not_allowed", which mixes no state of
        //     private windows with that of the others.
        Some(Some("split")) => {
            warnings.push(
                "incognito: \"split\" is not supported, so the extension does not run in private windows".to_owned(),
            );
            true
        }
        // NB: An extension with any other value loaded before the key was read, so it still does, kept out of private
        //     windows.
        Some(_) => {
            warnings.push(
                "incognito: Expected \"spanning\", \"split\" or \"not_allowed\", so the extension does not run in \
                 private windows"
                    .to_owned(),
            );
            true
        }
    }
}

impl<'a> Reader<'a> {
    fn new(object: &'a Map<String, Value>, path: &str) -> Self {
        Self {
            object,
            path: path.to_owned(),
        }
    }

    fn key_path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    fn value(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key).filter(|value| !value.is_null())
    }

    fn string(&self, key: &str) -> Result<Option<String>> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::String(string)) => Ok(Some(string.clone())),
            Some(_) => Err(ManifestError::new(self.key_path(key), "Expected a string")),
        }
    }

    fn required_string(&self, key: &str) -> Result<String> {
        self.string(key)?
            .ok_or_else(|| ManifestError::new(self.key_path(key), "Required, but missing"))
    }

    fn boolean(&self, key: &str) -> Result<Option<bool>> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(ManifestError::new(self.key_path(key), "Expected a boolean")),
        }
    }

    fn string_list(&self, key: &str) -> Result<Option<Vec<String>>> {
        let Some(value) = self.value(key) else {
            return Ok(None);
        };
        let Value::Array(values) = value else {
            return Err(ManifestError::new(self.key_path(key), "Expected an array of strings"));
        };
        values
            .iter()
            .enumerate()
            .map(|(index, value)| match value {
                Value::String(string) => Ok(string.clone()),
                _ => Err(ManifestError::new(
                    format!("{}[{index}]", self.key_path(key)),
                    "Expected a string",
                )),
            })
            .collect::<Result<Vec<_>>>()
            .map(Some)
    }

    fn object(&self, key: &str) -> Result<Option<Reader<'a>>> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::Object(object)) => Ok(Some(Reader::new(object, &self.key_path(key)))),
            Some(_) => Err(ManifestError::new(self.key_path(key), "Expected an object")),
        }
    }

    fn icon_sizes(&self, key: &str) -> Result<Option<Vec<(u32, String)>>> {
        let Some(icons) = self.object(key)? else {
            return Ok(None);
        };
        let mut sizes = Vec::new();
        for (size, path) in icons.object {
            let key_path = icons.key_path(size);
            let size = size
                .parse::<u32>()
                .map_err(|_| ManifestError::new(&key_path, "Expected an icon size in pixels"))?;
            let Value::String(path) = path else {
                return Err(ManifestError::new(&key_path, "Expected a string"));
            };
            sizes.push((size, path.clone()));
        }
        sizes.sort();
        Ok(Some(sizes))
    }
}

impl Manifest {
    /// Reads a manifest from its JSON object, once its strings are localized.
    pub fn from_json(object: &Map<String, Value>) -> Result<Self> {
        let reader = Reader::new(object, "");

        let manifest_version = match reader.value("manifest_version") {
            None => return Err(ManifestError::new("manifest_version", "Required, but missing")),
            Some(value) => value
                .as_u64()
                .ok_or_else(|| ManifestError::new("manifest_version", "Expected an integer"))?,
        };
        if manifest_version != 2 && manifest_version != 3 {
            return Err(ManifestError::unsupported(
                "manifest_version",
                format!("Manifest version {manifest_version} is not supported, only versions 2 and 3 are"),
            ));
        }

        let mut warnings = Vec::new();
        // INTEROP: A key of the other manifest version is not used, with a warning, rather than make the manifest
        //          invalid.
        let keys_of_other_version: &[&str] = if manifest_version >= 3 {
            &["browser_action", "applications", "user_scripts"]
        } else {
            &["action", "host_permissions", "optional_host_permissions"]
        };
        for key in keys_of_other_version {
            if reader.value(key).is_some() {
                warnings.push(format!("{key}: Is not used in Manifest V{manifest_version}"));
            }
        }

        let mut permissions = read_permissions(&reader, "permissions")?;
        let mut optional_permissions = read_permissions(&reader, "optional_permissions")?;
        if manifest_version >= 3 {
            if permissions.has("userScripts") {
                permissions.api.retain(|name| name != "userScripts");
                warnings.push("permissions: userScripts belongs in optional_permissions".to_owned());
            }
            // NB: In Manifest V3, hosts go in host_permissions. A host in permissions is not a permission.
            for host in permissions.hosts.drain(..) {
                warnings.push(format!(
                    "permissions: \"{host}\" is not used: hosts go in host_permissions in Manifest V3"
                ));
            }
            // FIXME: Manifest V3 lets the user decide which hosts an extension has, which needs a prompt that asks.
            //        Until there is one, the hosts of host_permissions are granted as those of permissions in Manifest
            //        V2 are.
            permissions.hosts = reader.string_list("host_permissions")?.unwrap_or_default();
            optional_permissions
                .hosts
                .extend(reader.string_list("optional_host_permissions")?.unwrap_or_default());
        }
        (permissions.data_collection, optional_permissions.data_collection) =
            read_data_collection_permissions(&reader, &mut warnings)?;

        let mut manifest = Manifest {
            manifest_version,
            name: reader.required_string("name")?,
            short_name: reader.string("short_name")?,
            version: reader.required_string("version")?,
            description: reader.string("description")?,
            author: reader.string("author")?,
            default_locale: default_locale(object)?,
            icons: reader.icon_sizes("icons")?.unwrap_or_default(),
            background: read_background(&reader, manifest_version, &mut warnings)?,
            browser_action: read_browser_action(&reader, manifest_version)?,
            commands: read_commands(&reader)?,
            content_scripts: read_content_scripts(&reader, &mut warnings)?,
            options_ui: read_options_ui(&reader)?,
            new_tab_page: read_new_tab_page(&reader)?,
            permissions,
            content_script_hosts: Vec::new(),
            optional_permissions,
            web_accessible_resources: read_web_accessible_resources(&reader, manifest_version)?,
            browser_specific_settings: read_browser_specific_settings(&reader)?,
            content_security_policy: None,
            content_security_policy_error: None,
            extension_pages_content_security_policy: String::new(),
            sidebar_action: read_sidebar_action(&reader)?,
            side_panel: reader
                .object("side_panel")?
                .map(|panel| panel_path(&panel, "default_path"))
                .transpose()?,
            user_scripts: if manifest_version >= 3 {
                None
            } else {
                read_user_scripts(&reader)?
            },
            incognito_not_allowed: read_incognito(&reader, &mut warnings),
            other_keys: Map::new(),
            warnings,
        };

        if manifest.name.trim().is_empty() {
            return Err(ManifestError::new("name", "Must not be empty"));
        }
        if manifest.version.is_empty() || manifest.version.len() > MAX_VERSION_LENGTH {
            return Err(ManifestError::new(
                "version",
                format!("Expected a version of 1 to {MAX_VERSION_LENGTH} bytes"),
            ));
        }
        // INTEROP: Other browsers load extensions whose version is not dot-separated integers, such as "1.0-beta".
        if !is_valid_version(&manifest.version) {
            manifest.warnings.push(format!(
                "version: \"{}\" is not one to four dot-separated integers",
                manifest.version
            ));
        }

        // A custom policy that would let the extension run code from outside its package is not used: the extension
        // loads, under the default policy, and the error says why.
        if let Some(policy) = read_content_security_policy(&reader, manifest_version)? {
            match check_content_security_policy(&policy, manifest_version) {
                Ok(()) => manifest.content_security_policy = Some(policy),
                Err(error) => manifest.content_security_policy_error = Some(error),
            }
        }
        manifest.extension_pages_content_security_policy = if manifest_version >= 3 {
            // NB: The base policy applies as well, as a second policy of the same header.
            let policy = match &manifest.content_security_policy {
                Some(policy) => with_default_directives(policy),
                None => DEFAULT_CONTENT_SECURITY_POLICY_V3.to_owned(),
            };
            format!("{policy}, {BASE_CONTENT_SECURITY_POLICY_V3}")
        } else {
            match &manifest.content_security_policy {
                // NB: The base policy applies as well, as a second policy of the same header.
                Some(policy) => {
                    let policy = extension_pages_content_security_policy(&with_default_directives(policy));
                    let base = manifest_v2_base_content_security_policy(&policy);
                    format!("{policy}, {base}")
                }
                None => extension_pages_content_security_policy(DEFAULT_CONTENT_SECURITY_POLICY),
            }
        };

        manifest.drop_invalid_host_permissions();
        manifest.check_match_patterns()?;
        manifest.grant_hosts_of_content_scripts();

        for (key, value) in object {
            if !MODELED_KEYS.contains(&key.as_str()) {
                manifest.other_keys.insert(key.clone(), value.clone());
            }
        }
        Ok(manifest)
    }

    /// The policy that the extension's pages and workers run under.
    pub fn content_security_policy(&self) -> &str {
        &self.extension_pages_content_security_policy
    }

    // Checks that there are not too many match patterns and globs, and that each of them is valid, so that what the
    // browser later matches against URLs is known to parse.
    fn check_match_patterns(&self) -> Result<()> {
        let content_script_patterns: usize = self
            .content_scripts
            .iter()
            .map(|entry| {
                entry.matches.len()
                    + entry.exclude_matches.len()
                    + entry.include_globs.as_ref().map_or(0, Vec::len)
                    + entry.exclude_globs.as_ref().map_or(0, Vec::len)
            })
            .sum();
        let web_accessible_resources_patterns: usize = self
            .web_accessible_resources
            .iter()
            .filter_map(|entry| entry.allowed.as_ref())
            .map(|allowed| allowed.matches.len())
            .sum();
        let page_action_patterns = self
            .browser_action
            .as_ref()
            .map_or(0, |action| action.show_matches.len() + action.hide_matches.len());
        let count = content_script_patterns
            + page_action_patterns
            + web_accessible_resources_patterns
            + self.permissions.hosts.len()
            + self.optional_permissions.hosts.len();
        if count > MAX_MATCH_PATTERNS {
            return Err(ManifestError::too_large(format!(
                "The manifest has more than {MAX_MATCH_PATTERNS} match patterns and globs"
            )));
        }

        fn strings(list: &[String]) -> Vec<&str> {
            list.iter().map(String::as_str).collect()
        }
        for (index, entry) in self.content_scripts.iter().enumerate() {
            let init = ContentScriptMatcherInit {
                matches: strings(&entry.matches),
                exclude_matches: strings(&entry.exclude_matches),
                include_globs: entry.include_globs.as_deref().map(strings),
                exclude_globs: entry.exclude_globs.as_deref().map(strings),
                all_frames: entry.all_frames,
                match_about_blank: entry.match_about_blank,
            };
            ContentScriptMatcher::new(&init)
                .map_err(|error| ManifestError::new(format!("content_scripts[{index}]"), error.to_string()))?;
        }
        Ok(())
    }

    // INTEROP: In Manifest V3, the patterns that the content scripts match are host permissions too, as in other
    //          browsers, which grant them with the host permissions at install. Manifest V2 grants only its permissions.
    fn grant_hosts_of_content_scripts(&mut self) {
        if self.manifest_version < 3 {
            return;
        }
        for pattern in self.content_scripts.iter().flat_map(|entry| entry.matches.iter()) {
            if !self.permissions.hosts.contains(pattern) {
                self.permissions.hosts.push(pattern.clone());
                self.content_script_hosts.push(pattern.clone());
            }
        }
    }

    /// Keeps of the hosts that only content scripts give those that the user approved as the extension was installed,
    /// if the install recorded them. An install that recorded none was made before such hosts were granted, and the
    /// user never approved them, so it keeps none.
    pub fn keep_approved_hosts(&mut self, approved_hosts: Option<&[String]>) {
        let content_script_hosts = std::mem::take(&mut self.content_script_hosts);
        let is_approved = |host: &String| approved_hosts.is_some_and(|approved| approved.contains(host));
        self.permissions
            .hosts
            .retain(|host| !content_script_hosts.contains(host) || is_approved(host));
        self.content_script_hosts = content_script_hosts.into_iter().filter(is_approved).collect();
    }

    // INTEROP: A host permission that is not a valid match pattern is left out with a warning, as in other browsers,
    //          since extensions carry permissions for other browsers too. It does not make the manifest invalid.
    fn drop_invalid_host_permissions(&mut self) {
        let warnings = &mut self.warnings;
        let (key, optional_key) = if self.manifest_version >= 3 {
            ("host_permissions", "optional_permissions or optional_host_permissions")
        } else {
            ("permissions", "optional_permissions")
        };
        for (key, permissions) in [
            (key, &mut self.permissions),
            (optional_key, &mut self.optional_permissions),
        ] {
            permissions.hosts.retain(|host| match MatchPattern::parse(host) {
                Ok(_) => true,
                Err(error) => {
                    warnings.push(format!("{key}: \"{host}\" is not used: {error}"));
                    false
                }
            });
        }
    }
}

// A version is one to four dot-separated integers of at most nine digits, as in "1.9.15.101". Versions such as
// "1.0b1" were once allowed, and are still taken where the parts start with a digit.
fn is_valid_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 4
        && parts.iter().all(|part| {
            part.len() <= 9
                && part.starts_with(|character: char| character.is_ascii_digit())
                && part.chars().all(|character| character.is_ascii_alphanumeric())
        })
}

fn read_background(
    reader: &Reader<'_>,
    manifest_version: u64,
    warnings: &mut Vec<String>,
) -> Result<Option<Background>> {
    let Some(background) = reader.object("background")? else {
        return Ok(None);
    };
    // NB: In Manifest V3, the background page is started and stopped as events need it, whatever the manifest says.
    let persistent = if manifest_version >= 3 {
        if background.value("persistent").is_some() {
            warnings.push("background.persistent: Is not used in Manifest V3".to_owned());
        }
        false
    } else {
        background.boolean("persistent")?.unwrap_or(true)
    };
    let page = background.string("page")?;
    let scripts = background.string_list("scripts")?;
    let is_module = match background.string("type")?.as_deref() {
        None | Some("classic") => false,
        Some("module") => true,
        Some(_) => {
            return Err(ManifestError::new(
                background.key_path("type"),
                "Expected \"classic\" or \"module\"",
            ));
        }
    };
    let has_service_worker = background.value("service_worker").is_some();
    // INTEROP: A background with a page or scripts as well as a service worker runs the page, so that one manifest can
    //          serve browsers that have service worker backgrounds and those that do not.
    if has_service_worker && (page.is_some() || scripts.is_some()) {
        warnings.push(format!(
            "{}: Is not used, as the background has \"page\" or \"scripts\"",
            background.key_path("service_worker")
        ));
    }
    match (page, scripts) {
        (Some(_), Some(_)) => Err(ManifestError::new(
            "background",
            "Only one of \"page\" and \"scripts\" may be given",
        )),
        (Some(page), None) => Ok(Some(Background::Page { page, persistent })),
        (None, Some(scripts)) => Ok(Some(Background::Scripts {
            scripts,
            is_module,
            persistent,
        })),
        (None, None) if has_service_worker => {
            background.string("service_worker")?;
            Err(ManifestError::unsupported(
                background.key_path("service_worker"),
                "Background service workers are not supported: the background needs \"scripts\" or \"page\"",
            ))
        }
        (None, None) => Err(ManifestError::new("background", "Expected \"page\" or \"scripts\"")),
    }
}

fn read_icon(reader: &Reader<'_>, key: &str) -> Result<Option<Icon>> {
    match reader.value(key) {
        None => Ok(None),
        Some(Value::String(path)) => Ok(Some(Icon::Any(path.clone()))),
        Some(Value::Object(_)) => Ok(reader.icon_sizes(key)?.map(Icon::Sizes)),
        Some(_) => Err(ManifestError::new(
            reader.key_path(key),
            "Expected a string or an object",
        )),
    }
}

fn read_theme_icons(action: &Reader<'_>) -> Result<Vec<ThemeIcon>> {
    let Some(value) = action.value("theme_icons") else {
        return Ok(Vec::new());
    };
    let key = action.key_path("theme_icons");
    let icons = value
        .as_array()
        .filter(|icons| !icons.is_empty())
        .ok_or_else(|| ManifestError::new(&key, "Expected a nonempty array"))?;
    icons
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("{key}[{index}]");
            let object = value
                .as_object()
                .ok_or_else(|| ManifestError::new(&path, "Expected an object"))?;
            let icon = Reader::new(object, &path);
            let size = icon
                .value("size")
                .and_then(Value::as_u64)
                .and_then(|size| u32::try_from(size).ok())
                .ok_or_else(|| ManifestError::new(icon.key_path("size"), "Expected an icon size in pixels"))?;
            Ok(ThemeIcon {
                size,
                light: icon.required_string("light")?,
                dark: icon.required_string("dark")?,
            })
        })
        .collect()
}

fn read_browser_action(reader: &Reader<'_>, manifest_version: u64) -> Result<Option<BrowserAction>> {
    let key = if manifest_version >= 3 {
        "action"
    } else {
        "browser_action"
    };
    let mut is_page_action = false;
    let mut action = reader.object(key)?;
    if action.is_none() {
        action = reader.object("page_action")?;
        is_page_action = action.is_some();
    }
    let Some(action) = action else {
        return Ok(None);
    };
    let page_action_patterns = |key| -> Result<MatchPatternSet> {
        if !is_page_action {
            return Ok(MatchPatternSet::default());
        }
        let patterns = action.string_list(key)?.unwrap_or_default();
        MatchPatternSet::parse_naming_invalid(patterns.iter().map(String::as_str))
            .map_err(|error| ManifestError::new(action.key_path(key), error))
    };
    let default_disabled = if manifest_version >= 3 && !is_page_action {
        match action.string("default_state")?.as_deref() {
            None | Some("enabled") => false,
            Some("disabled") => true,
            Some(_) => {
                return Err(ManifestError::new(
                    action.key_path("default_state"),
                    "Expected \"enabled\" or \"disabled\"",
                ));
            }
        }
    } else {
        false
    };
    Ok(Some(BrowserAction {
        is_page_action,
        theme_icons: if is_page_action {
            Vec::new()
        } else {
            read_theme_icons(&action)?
        },
        default_disabled,
        show_matches: page_action_patterns("show_matches")?,
        hide_matches: page_action_patterns("hide_matches")?,
        default_icon: read_icon(&action, "default_icon")?,
        default_title: action.string("default_title")?,
        default_popup: action.string("default_popup")?,
        default_area: action.string("default_area")?,
        browser_style: action.boolean("browser_style")?,
    }))
}

fn panel_path(reader: &Reader<'_>, key: &str) -> Result<String> {
    let path = reader.required_string(key)?;
    super::popup::popup_url_path_of(&path)
        .map_err(|_| ManifestError::new(reader.key_path(key), "Expected a path inside the extension"))?;
    Ok(path)
}

fn read_sidebar_action(reader: &Reader<'_>) -> Result<Option<SidebarAction>> {
    let Some(action) = reader.object("sidebar_action")? else {
        return Ok(None);
    };
    Ok(Some(SidebarAction {
        default_panel: panel_path(&action, "default_panel")?,
        default_title: action.string("default_title")?,
        default_icon: read_icon(&action, "default_icon")?,
        open_at_install: action.boolean("open_at_install")?.unwrap_or(true),
    }))
}

fn read_commands(reader: &Reader<'_>) -> Result<Vec<Command>> {
    let Some(commands) = reader.object("commands")? else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    for name in commands.object.keys() {
        let Some(command) = commands.object(name)? else {
            continue;
        };
        result.push(Command {
            name: name.clone(),
            description: command.string("description")?,
            suggested_key: command.value("suggested_key").cloned(),
        });
    }
    Ok(result)
}

fn read_content_scripts(reader: &Reader<'_>, warnings: &mut Vec<String>) -> Result<Vec<ContentScriptEntry>> {
    let Some(value) = reader.value("content_scripts") else {
        return Ok(Vec::new());
    };
    let Value::Array(entries) = value else {
        return Err(ManifestError::new("content_scripts", "Expected an array"));
    };
    let mut content_scripts = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let content_script = {
            let path = format!("content_scripts[{index}]");
            let Value::Object(object) = entry else {
                return Err(ManifestError::new(path, "Expected an object"));
            };
            let entry = Reader::new(object, &path);
            let matches = entry
                .string_list("matches")?
                .ok_or_else(|| ManifestError::new(entry.key_path("matches"), "Required, but missing"))?;
            if matches.is_empty() {
                return Err(ManifestError::new(entry.key_path("matches"), "Must not be empty"));
            }
            let run_at = match entry.string("run_at")?.as_deref() {
                None | Some("document_idle") => RunAt::DocumentIdle,
                Some("document_start") => RunAt::DocumentStart,
                Some("document_end") => RunAt::DocumentEnd,
                Some(_) => {
                    return Err(ManifestError::new(
                        entry.key_path("run_at"),
                        "Expected \"document_start\", \"document_end\" or \"document_idle\"",
                    ));
                }
            };
            let world = match entry.string("world")?.as_deref() {
                None | Some("ISOLATED") => ContentScriptWorld::Isolated,
                Some("MAIN") => ContentScriptWorld::Main,
                Some(_) => {
                    return Err(ManifestError::new(
                        entry.key_path("world"),
                        "Expected \"ISOLATED\" or \"MAIN\"",
                    ));
                }
            };
            let match_origin_as_fallback = entry.boolean("match_origin_as_fallback")?;
            let match_about_blank = entry.boolean("match_about_blank")?.unwrap_or(false);
            let content_script = ContentScriptEntry {
                matches,
                exclude_matches: entry.string_list("exclude_matches")?.unwrap_or_default(),
                include_globs: entry.string_list("include_globs")?,
                exclude_globs: entry.string_list("exclude_globs")?,
                js: entry.string_list("js")?.unwrap_or_default(),
                css: entry.string_list("css")?.unwrap_or_default(),
                run_at,
                world,
                all_frames: entry.boolean("all_frames")?.unwrap_or(false),
                match_about_blank: match_about_blank && match_origin_as_fallback.is_none(),
                match_origin_as_fallback: match_origin_as_fallback.unwrap_or(false),
            };
            if content_script.js.is_empty() && content_script.css.is_empty() {
                warnings.push(format!("{path}: Has no \"js\" or \"css\" files, so it is not used"));
                continue;
            }
            content_script
        };
        content_scripts.push(content_script);
    }
    Ok(content_scripts)
}

// NB: options_page names the page only if options_ui does not. The Hub checks that the page is a file of the extension
//     as it loads it, as it does for the popup.
/// The user_scripts key of Manifest V2, whose api_script is a file of the extension that runs as a content script
/// before the user scripts that the extension registers in a document.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/user_scripts
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserScripts {
    pub api_script: Option<String>,
}

fn read_user_scripts(reader: &Reader<'_>) -> Result<Option<UserScripts>> {
    let Some(user_scripts) = reader.object("user_scripts")? else {
        return Ok(None);
    };
    Ok(Some(UserScripts {
        api_script: user_scripts.string("api_script")?,
    }))
}

fn read_new_tab_page(reader: &Reader<'_>) -> Result<Option<String>> {
    let Some(overrides) = reader.object("chrome_url_overrides")? else {
        return Ok(None);
    };
    let Some(page) = overrides.string("newtab")? else {
        return Ok(None);
    };
    // A value that names no file of the extension leaves the new tab page as it is, and the extension still loads.
    let Ok(path) = super::popup::popup_url_path_of(&page) else {
        return Ok(None);
    };
    if super::resource_path::decode_url_path(path.split(['?', '#']).next().unwrap_or_default()).is_err() {
        return Ok(None);
    }
    Ok(Some(path))
}

fn read_options_ui(reader: &Reader<'_>) -> Result<Option<OptionsUi>> {
    let options_page = reader.string("options_page")?;
    let Some(options) = reader.object("options_ui")? else {
        return Ok(options_page.map(|page| OptionsUi {
            page,
            open_in_tab: true,
            browser_style: None,
        }));
    };
    Ok(Some(OptionsUi {
        page: options.required_string("page")?,
        open_in_tab: options.boolean("open_in_tab")?.unwrap_or(false),
        browser_style: options.boolean("browser_style")?,
    }))
}

// A permission that is a match pattern names hosts. Every match pattern has a ":" after its scheme, or is <all_urls>.
fn is_host_permission(permission: &str) -> bool {
    permission == "<all_urls>" || permission.contains(':')
}

fn read_permissions(reader: &Reader<'_>, key: &str) -> Result<Permissions> {
    let mut permissions = Permissions::default();
    for permission in reader.string_list(key)?.unwrap_or_default() {
        if is_host_permission(&permission) {
            permissions.hosts.push(permission);
        } else {
            permissions.api.push(permission);
        }
    }
    Ok(permissions)
}

/// The most entries of a list of data_collection_permissions that are read. Only twelve kinds are known, and each is kept
/// once, so this bounds only the work of reading a long list.
const MAX_DATA_COLLECTION_ENTRIES: usize = 1024;

// The kinds of data that the extension shares with its developer: those that it needs to work, and those that the user
// may let it share. A kind that is not known is left out with a warning, and "none" says that it needs none.
// NB: A list of the wrong shape is not used, with a warning, rather than make the manifest invalid, as the key was not
//     read before.
// https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/
fn read_data_collection_permissions(
    reader: &Reader<'_>,
    warnings: &mut Vec<String>,
) -> Result<(Vec<String>, Vec<String>)> {
    let Some(settings) = reader.object(browser_specific_settings_key(reader))? else {
        return Ok(Default::default());
    };
    let Some(gecko) = settings.object("gecko")? else {
        return Ok(Default::default());
    };
    let lists_path = gecko.key_path("data_collection_permissions");
    let lists = match gecko.value("data_collection_permissions") {
        None => return Ok(Default::default()),
        Some(Value::Object(lists)) => lists,
        Some(_) => {
            warnings.push(format!("{lists_path}: Expected an object, so it is not used"));
            return Ok(Default::default());
        }
    };
    let mut read = |key: &str| -> Vec<String> {
        let key_path = format!("{lists_path}.{key}");
        let entries = match lists.get(key) {
            None => return Vec::new(),
            Some(Value::Array(entries)) => entries,
            Some(_) => {
                warnings.push(format!("{key_path}: Expected an array of strings, so it is not used"));
                return Vec::new();
            }
        };
        if entries.len() > MAX_DATA_COLLECTION_ENTRIES {
            warnings.push(format!(
                "{key_path}: Only the first {MAX_DATA_COLLECTION_ENTRIES} entries are used"
            ));
        }
        let mut kinds: Vec<String> = Vec::new();
        for (index, entry) in entries.iter().take(MAX_DATA_COLLECTION_ENTRIES).enumerate() {
            let Value::String(kind) = entry else {
                warnings.push(format!("{key_path}[{index}]: Expected a string, so it is not used"));
                continue;
            };
            if key == "required" && kind == "none" {
                continue;
            }
            if !is_data_collection_permission(kind, key == "optional") {
                warnings.push(format!("{key_path}: \"{kind}\" is not used"));
            } else if !kinds.contains(kind) {
                kinds.push(kind.clone());
            }
        }
        kinds
    };
    Ok((read("required"), read("optional")))
}

fn read_web_accessible_resources(
    reader: &Reader<'_>,
    manifest_version: u64,
) -> Result<Vec<WebAccessibleResourcesEntry>> {
    const KEY: &str = "web_accessible_resources";
    if manifest_version < 3 {
        return match reader.string_list(KEY) {
            Ok(resources) => Ok(resources
                .map(|resources| {
                    vec![WebAccessibleResourcesEntry {
                        resources,
                        allowed: None,
                    }]
                })
                .unwrap_or_default()),
            Err(_) => Err(ManifestError::new(KEY, "Expected an array of paths, as in Manifest V2")),
        };
    }
    let Some(value) = reader.value(KEY) else {
        return Ok(Vec::new());
    };
    let Value::Array(entries) = value else {
        return Err(ManifestError::new(
            KEY,
            "Expected an array of objects, as in Manifest V3",
        ));
    };
    let mut result = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("{KEY}[{index}]");
        let Value::Object(object) = entry else {
            return Err(ManifestError::new(path, "Expected an object, as in Manifest V3"));
        };
        let entry = Reader::new(object, &path);
        let resources = entry
            .string_list("resources")?
            .ok_or_else(|| ManifestError::new(entry.key_path("resources"), "Required, but missing"))?;
        let matches = entry.string_list("matches")?;
        let extension_ids = entry.string_list("extension_ids")?;
        // NB: An entry that names no one who may load its files is a mistake, not one that lets anyone load them.
        if matches.is_none() && extension_ids.is_none() {
            return Err(ManifestError::new(
                path,
                "Requires one of \"matches\" or \"extension_ids\"",
            ));
        }
        let matches = matches.unwrap_or_default();
        for (pattern_index, pattern) in matches.iter().enumerate() {
            MatchPattern::parse(pattern).map_err(|error| {
                ManifestError::new(
                    format!("{}[{pattern_index}]", entry.key_path("matches")),
                    error.to_string(),
                )
            })?;
        }
        let extension_ids = extension_ids.unwrap_or_default();
        if let Some(id_index) = extension_ids
            .iter()
            .position(|id| id != "*" && !is_valid_extension_id(id))
        {
            return Err(ManifestError::new(
                format!("{}[{id_index}]", entry.key_path("extension_ids")),
                "Expected an extension ID or \"*\"",
            ));
        }
        result.push(WebAccessibleResourcesEntry {
            resources,
            allowed: Some(WebAccessibleResourcesRequesters { matches, extension_ids }),
        });
    }
    Ok(result)
}

// The custom policy of the extension's pages: content_security_policy in Manifest V2, and its extension_pages in
// Manifest V3. A policy of the form of the other version is not used, and neither are the policies of sandboxed pages,
// as the browser has none.
fn read_content_security_policy(reader: &Reader<'_>, manifest_version: u64) -> Result<Option<String>> {
    const KEY: &str = "content_security_policy";
    if manifest_version < 3 {
        return reader.string(KEY);
    }
    match reader.value(KEY) {
        None => Ok(None),
        Some(Value::Object(_)) => {
            let Some(policies) = reader.object(KEY)? else {
                return Ok(None);
            };
            policies.string("sandbox")?;
            policies.string("extension_pages")
        }
        Some(_) => Err(ManifestError::new(
            KEY,
            "Expected an object with \"extension_pages\", as in Manifest V3",
        )),
    }
}

// https://extensionworkshop.com/documentation/develop/extensions-and-the-add-on-id/
// An ID is an email-like string, or a GUID in braces, of at most 80 characters.
pub fn is_valid_extension_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 80 {
        return false;
    }
    let is_id_character = |character: char| character.is_ascii_alphanumeric() || "-._".contains(character);
    if let Some(guid) = id.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
        let groups: Vec<&str> = guid.split('-').collect();
        return groups.len() == 5
            && groups
                .iter()
                .zip([8, 4, 4, 4, 12])
                .all(|(group, length)| group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit()));
    }
    match id.split_once('@') {
        Some((local, domain)) => {
            !domain.is_empty() && local.chars().all(is_id_character) && domain.chars().all(is_id_character)
        }
        None => false,
    }
}

/// The end of the IDs that the browser makes for extensions that declare none, which no manifest may declare.
pub const UNDECLARED_ID_SUFFIX: &str = "@unpacked-extension";

/// The ID that the manifest's JSON object declares, if any, which needs none of its messages.
pub fn declared_id(object: &Map<String, Value>) -> Result<Option<String>> {
    read_declared_id(&Reader::new(object, ""))
}

fn browser_specific_settings_key(reader: &Reader<'_>) -> &'static str {
    // "applications" is the older name of the key, which Manifest V3 does not have.
    let is_manifest_version_3 = reader.value("manifest_version").and_then(Value::as_u64) == Some(3);
    if reader.value("browser_specific_settings").is_some() || is_manifest_version_3 {
        "browser_specific_settings"
    } else {
        "applications"
    }
}

// NB: This reads only the ID, as the other keys of the settings are read once the manifest is localized.
fn read_declared_id(reader: &Reader<'_>) -> Result<Option<String>> {
    let Some(settings) = reader.object(browser_specific_settings_key(reader))? else {
        return Ok(None);
    };
    let Some(gecko) = settings.object("gecko")? else {
        return Ok(None);
    };
    let id = gecko.string("id")?;
    if let Some(id) = &id
        && !is_valid_extension_id(id)
    {
        return Err(ManifestError::new(
            gecko.key_path("id"),
            "Expected an ID such as \"name@example.com\" or a GUID in braces",
        ));
    }
    if id.as_ref().is_some_and(|id| id.ends_with(UNDECLARED_ID_SUFFIX)) {
        return Err(ManifestError::new(
            gecko.key_path("id"),
            format!("IDs that end with \"{UNDECLARED_ID_SUFFIX}\" are for extensions that declare none"),
        ));
    }
    // NB: The ID that an extension is bound to is the one the manifest declares, before its messages fill it in.
    if id.as_ref().is_some_and(|id| id.contains("__MSG_")) {
        return Err(ManifestError::new(gecko.key_path("id"), "An ID may not name a message"));
    }
    Ok(id)
}

fn read_browser_specific_settings(reader: &Reader<'_>) -> Result<BrowserSpecificSettings> {
    let key = browser_specific_settings_key(reader);
    let Some(settings) = reader.object(key)? else {
        return Ok(BrowserSpecificSettings::default());
    };
    let mut result = BrowserSpecificSettings {
        value: reader.value(key).cloned(),
        id: read_declared_id(reader)?,
        ..Default::default()
    };
    if let Some(gecko) = settings.object("gecko")? {
        result.strict_min_version = gecko.string("strict_min_version")?;
        result.strict_max_version = gecko.string("strict_max_version")?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Manifest> {
        Manifest::from_json(&parse_json(text)?)
    }

    fn error_of(text: &str) -> ManifestError {
        parse(text).expect_err("the manifest is not valid")
    }

    #[test]
    fn only_the_id_is_read_before_localization() {
        let object = parse_json(
            r#"{ "browser_specific_settings": { "gecko": { "id": "a@example.com", "strict_min_version": 128 } } }"#,
        )
        .unwrap();
        assert_eq!(declared_id(&object).unwrap().as_deref(), Some("a@example.com"));
    }

    #[test]
    fn incognito_says_whether_the_extension_may_run_in_private_windows() {
        let with =
            |value: &str| format!(r#"{{ "manifest_version": 2, "name": "T", "version": "1", "incognito": {value} }}"#);
        let manifest = parse(r#"{ "manifest_version": 2, "name": "T", "version": "1" }"#).unwrap();
        assert!(!manifest.incognito_not_allowed);
        assert!(!parse(&with(r#""spanning""#)).unwrap().incognito_not_allowed);
        assert!(parse(&with(r#""not_allowed""#)).unwrap().incognito_not_allowed);
        let split = parse(&with(r#""split""#)).unwrap();
        assert!(split.incognito_not_allowed);
        assert_eq!(split.warnings.len(), 1);
        for other in [r#""sometimes""#, "true"] {
            let manifest = parse(&with(other)).unwrap();
            assert!(manifest.incognito_not_allowed);
            assert_eq!(manifest.warnings.len(), 1);
        }
    }

    #[test]
    fn line_comments_are_ignored() {
        let manifest = parse(concat!(
            "// A comment before the manifest.\n",
            "{\n",
            "  \"manifest_version\": 2, // A comment after a value.\n",
            "  \"name\": \"Test // not a comment\",\n",
            "  \"version\": \"1.0\",\n",
            "  \"description\": \"\\\"// still a string\\\\\" // A comment after an escaped quote.\n",
            "}\n",
            "// No line break after this comment.",
        ))
        .unwrap();
        assert_eq!(manifest.name, "Test // not a comment");
        assert_eq!(manifest.description, Some("\"// still a string\\".to_string()));
        let manifest =
            parse("{ // A comment that a CR ends.\r\"manifest_version\": 2, \"name\": \"CR\", \"version\": \"1\" }");
        assert_eq!(manifest.unwrap().name, "CR");
    }

    #[test]
    fn block_comments_are_invalid() {
        assert_eq!(error_of(&format!("/* A comment. */ {MINIMAL}")).key, "");
        assert!(parse_json("{ \"a\": 1 } /").is_err());
    }

    const MINIMAL: &str = r#"{ "manifest_version": 2, "name": "Test", "version": "1.0" }"#;

    #[test]
    fn a_minimal_manifest_is_valid() {
        let manifest = parse(MINIMAL).unwrap();
        assert_eq!(manifest.name, "Test");
        assert_eq!(manifest.version, "1.0");
        assert_eq!(manifest.background, None);
        assert_eq!(
            manifest.content_security_policy(),
            "script-src 'self' 'wasm-unsafe-eval'; object-src 'self';"
        );
    }

    fn policy_of(policy: &str) -> Manifest {
        parse(&format!(
            r#"{{ "manifest_version": 2, "name": "T", "version": "1", "content_security_policy": {} }}"#,
            serde_json::to_string(policy).unwrap()
        ))
        .unwrap()
    }

    #[test]
    fn a_custom_policy_lets_webassembly_compile() {
        let manifest = policy_of("script-src 'self'; object-src 'self'; img-src *");
        assert_eq!(manifest.content_security_policy_error, None);
        assert_eq!(
            manifest.content_security_policy(),
            "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'; img-src *, script-src 'self' 'wasm-unsafe-eval';"
        );

        // A custom policy without 'script-src' or 'object-src' gets the default directive for it.
        assert_eq!(
            policy_of("default-src 'self'").content_security_policy(),
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; object-src 'self', script-src 'self' \
             'wasm-unsafe-eval';"
        );
        assert_eq!(
            policy_of("script-src 'self';").content_security_policy(),
            "script-src 'self' 'wasm-unsafe-eval'; object-src 'self', script-src 'self' 'wasm-unsafe-eval';"
        );

        // 'unsafe-eval' allows WebAssembly too, and is kept only where the manifest asks for it.
        assert_eq!(
            policy_of("script-src 'self' 'unsafe-eval'; object-src 'self'").content_security_policy(),
            "script-src 'self' 'unsafe-eval'; object-src 'self', script-src 'self' 'unsafe-eval';"
        );
        assert!(
            !policy_of("script-src 'self'")
                .content_security_policy()
                .contains("'unsafe-eval'")
        );
    }

    #[test]
    fn a_custom_policy_that_allows_code_from_elsewhere_is_not_used() {
        for policy in [
            "script-src 'self' https:",
            "script-src 'self' example.com",
            "script-src 'self' http://example.com",
            "script-src 'self' https://*",
            "script-src 'self' https://*.com",
            "script-src 'self' https://*.com.",
            "script-src 'self' https://*..com",
            "script-src 'self' https://a..example.com",
            "script-src 'self' https://example.com..",
            "script-src 'self' https://*.example.*",
            "script-src 'self' https://\u{e9}.example; object-src 'self'",
            "script-src 'self' 'unsafe-eval'; img-src https://\u{e9}.example",
            "script-src https://\u{e9}.example; script-src 'self' 'unsafe-eval'",
            "script-src 'self'; script-src 'self' 'unsafe-inline' https://\u{e9}.example",
            "script-src 'self' \u{a0}'unsafe-eval'",
            "script-src 'self' ftp://example.com",
            "script-src 'self' moz-extension://*",
            "script-src 'self' *",
            "script-src 'self' data:",
            "script-src 'self' 'unsafe-inline'",
            "script-src 'self' 'nonce-abc'",
            "script-src 'self' 'strict-dynamic'",
            "default-src *; script-src 'self'",
            "script-src 'self'; script-src-attr 'unsafe-inline'",
            "script-src 'self'; object-src https://example.com",
            "script-src 'self'; object-src *",
            "script-src 'self'\r\nobject-src *",
            "script-src 'self'\nobject-src 'self'",
            "script-src 'self', script-src *",
            "script-src-elem 'self'; object-src 'self'",
            "script-src https://example.com",
            "script-src 'none'",
            "object-src 'self'",
            "",
        ] {
            let manifest = policy_of(policy);
            assert!(manifest.content_security_policy_error.is_some(), "{policy}");
            assert_eq!(manifest.content_security_policy, None, "{policy}");
            assert_eq!(
                manifest.content_security_policy(),
                "script-src 'self' 'wasm-unsafe-eval'; object-src 'self';",
                "{policy}"
            );
        }
        assert_eq!(
            policy_of("script-src 'self' http://example.com")
                .content_security_policy_error
                .as_deref(),
            Some(
                "'script-src' must not allow 'http://example.com': only 'self', 'none', 'unsafe-eval', \
                 'wasm-unsafe-eval', hash sources, https hosts, localhost, moz-extension hosts, blob: and filesystem: \
                 are allowed"
            )
        );

        // Hash sources, and directives that do not decide where scripts come from, are taken.
        let manifest = policy_of("script-src 'self' 'sha256-abc='; style-src https://example.com");
        assert_eq!(manifest.content_security_policy_error, None);
    }

    #[test]
    fn a_manifest_v2_policy_may_name_hosts_that_its_base_policy_still_blocks() {
        for policy in [
            "script-src 'self' 'unsafe-eval' https://example.com; object-src 'self'",
            "script-src 'self' https://*.example.com:443/path",
            "script-src 'self' http://localhost:8000 http://127.0.0.1 https://localhost",
            "script-src 'self' moz-extension://abc blob: filesystem:",
            "script-src 'self'; worker-src https://example.com; child-src blob:",
            "script-src 'self' https://*.example.com. https://example.com.",
        ] {
            let manifest = policy_of(policy);
            assert_eq!(manifest.content_security_policy_error, None, "{policy}");
            let base = manifest
                .content_security_policy()
                .split(", ")
                .nth(1)
                .unwrap()
                .to_owned();
            assert!(
                !base.contains("http") && !base.contains("moz-extension"),
                "{policy}: {base}"
            );
        }

        // The base policy grants only what the extension's own policy allows, and only once, as the engine reads it:
        // CSP ignores a second directive of a name, and directive names in any case are the same.
        assert_eq!(
            policy_of(
                "SCRIPT-SRC 'self' 'sha256-abc=' blob:; script-src 'self' 'unsafe-eval'; worker-src blob: 'sha256-abc='"
            )
            .content_security_policy(),
            "SCRIPT-SRC 'self' 'sha256-abc=' blob: 'wasm-unsafe-eval'; script-src 'self' 'unsafe-eval'; worker-src \
             blob: 'sha256-abc='; object-src 'self', script-src 'self' 'sha256-abc=' blob: 'wasm-unsafe-eval';"
        );
        assert_eq!(
            policy_of("script-src 'self' 'unsafe-eval'; default-src 'wasm-unsafe-eval'").content_security_policy(),
            "script-src 'self' 'unsafe-eval'; default-src 'wasm-unsafe-eval'; object-src 'self', script-src 'self' \
             'unsafe-eval' 'wasm-unsafe-eval';"
        );
    }

    #[test]
    fn a_full_manifest_is_read() {
        let manifest = parse(
            r#"{
                "author": "Someone",
                "background": { "page": "background.html" },
                "browser_action": {
                    "browser_style": false,
                    "default_area": "navbar",
                    "default_icon": { "32": "img/32.png", "16": "img/16.png" },
                    "default_title": "Title",
                    "default_popup": "popup.html"
                },
                "browser_specific_settings": { "gecko": { "id": "test@example.com", "strict_min_version": "128.0" } },
                "commands": {
                    "_execute_browser_action": {},
                    "open": { "description": "Open", "suggested_key": { "default": "Ctrl+Shift+Y" } }
                },
                "content_scripts": [
                    {
                        "matches": ["http://*/*", "https://*/*"],
                        "exclude_matches": ["https://example.com/*"],
                        "include_globs": ["*a*"],
                        "js": ["/js/a.js", "js/b.js"],
                        "css": ["a.css"],
                        "all_frames": true,
                        "match_about_blank": true,
                        "run_at": "document_start"
                    },
                    { "matches": ["https://example.org/*"], "js": ["c.js"] }
                ],
                "content_security_policy": "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'",
                "default_locale": "en",
                "description": "Description",
                "icons": { "128": "img/128.png", "16": "img/16.png" },
                "manifest_version": 2,
                "name": "Full",
                "options_ui": { "page": "options.html", "open_in_tab": true },
                "optional_permissions": ["downloads", "*://*.example.com/*"],
                "permissions": ["storage", "tabs", "<all_urls>", "file:///*"],
                "short_name": "F",
                "sidebar_action": { "default_panel": "panel.html" },
                "version": "1.9.15.101",
                "web_accessible_resources": ["/web_accessible_resources/*"],
                "homepage_url": "https://example.com/"
            }"#,
        )
        .unwrap();

        assert_eq!(manifest.short_name.as_deref(), Some("F"));
        assert_eq!(manifest.author.as_deref(), Some("Someone"));
        assert_eq!(
            manifest.icons,
            [(16, "img/16.png".to_owned()), (128, "img/128.png".to_owned())]
        );
        assert_eq!(
            manifest.background,
            Some(Background::Page {
                page: "background.html".to_owned(),
                persistent: true
            })
        );
        let action = manifest.browser_action.as_ref().unwrap();
        assert_eq!(
            action.default_icon,
            Some(Icon::Sizes(vec![
                (16, "img/16.png".to_owned()),
                (32, "img/32.png".to_owned())
            ]))
        );
        assert_eq!(action.default_popup.as_deref(), Some("popup.html"));
        assert_eq!(action.browser_style, Some(false));
        assert_eq!(
            manifest.browser_specific_settings.id.as_deref(),
            Some("test@example.com")
        );
        assert_eq!(manifest.commands.len(), 2);
        assert_eq!(manifest.commands[1].description.as_deref(), Some("Open"));
        assert!(manifest.commands[1].suggested_key.is_some());

        assert_eq!(manifest.content_scripts.len(), 2);
        let first = &manifest.content_scripts[0];
        assert_eq!(first.js, ["/js/a.js", "js/b.js"]);
        assert_eq!(first.include_globs.as_deref(), Some(&["*a*".to_owned()][..]));
        assert_eq!(first.exclude_globs, None);
        assert_eq!(first.run_at, RunAt::DocumentStart);
        assert!(first.all_frames && first.match_about_blank);
        let second = &manifest.content_scripts[1];
        assert_eq!(second.run_at, RunAt::DocumentIdle);
        assert!(!second.all_frames && !second.match_about_blank);

        assert_eq!(manifest.permissions.api, ["storage", "tabs"]);
        assert_eq!(manifest.permissions.hosts, ["<all_urls>", "file:///*"]);
        assert_eq!(manifest.optional_permissions.api, ["downloads"]);
        assert_eq!(manifest.optional_permissions.hosts, ["*://*.example.com/*"]);
        assert_eq!(
            manifest.web_accessible_resources,
            [WebAccessibleResourcesEntry {
                resources: vec!["/web_accessible_resources/*".to_owned()],
                allowed: None
            }]
        );
        assert_eq!(
            manifest.content_security_policy(),
            "script-src 'self' 'wasm-unsafe-eval'; object-src 'self', script-src 'self' 'wasm-unsafe-eval';"
        );
        assert_eq!(manifest.options_ui.as_ref().unwrap().page, "options.html");
        assert!(manifest.sidebar_action.is_some());
        assert_eq!(manifest.other_keys.len(), 1);
        assert!(manifest.other_keys.contains_key("homepage_url"));
    }

    #[test]
    fn background_scripts_are_read() {
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "background": { "scripts": ["a.js", "b.js"], "persistent": false, "type": "module" } }"#,
        )
        .unwrap();
        assert_eq!(
            manifest.background,
            Some(Background::Scripts {
                scripts: vec!["a.js".to_owned(), "b.js".to_owned()],
                is_module: true,
                persistent: false
            })
        );
    }

    #[test]
    fn only_manifest_versions_2_and_3_are_supported() {
        assert_eq!(
            error_of(r#"{ "manifest_version": 4, "name": "T", "version": "1" }"#).key,
            "manifest_version"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 1, "name": "T", "version": "1" }"#).key,
            "manifest_version"
        );
        assert_eq!(error_of(r#"{ "name": "T", "version": "1" }"#).key, "manifest_version");
        assert_eq!(
            error_of(r#"{ "manifest_version": "2", "name": "T", "version": "1" }"#).key,
            "manifest_version"
        );
        assert_eq!(
            parse(r#"{ "manifest_version": 3, "name": "T", "version": "1" }"#)
                .unwrap()
                .manifest_version,
            3
        );
    }

    #[test]
    fn only_newtab_overrides_a_browser_page() {
        let manifest = manifest_v3(r#""chrome_url_overrides": {"bookmarks": "b.html", "history": "h.html"}"#).unwrap();
        assert_eq!(manifest.new_tab_page, None);
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "chrome_url_overrides": { "newtab": "./pages/a.txt?q=a#top", "history": "h.html" } }"#,
        )
        .unwrap();
        assert_eq!(manifest.new_tab_page.as_deref(), Some("/pages/a.txt?q=a#top"));
    }

    #[test]
    fn a_new_tab_override_that_names_no_package_path_is_ignored() {
        for value in [
            r#""""#,
            r#""https://example.org/tab.html""#,
            r#""//example.org/tab.html""#,
            r#""../tab.html""#,
            r#""a/%2e%2E/tab.html""#,
            r#""a%2fb.html""#,
            r#""about:newtab""#,
        ] {
            let keys = format!(r#""chrome_url_overrides": {{"newtab": {value}}}"#);
            assert_eq!(manifest_v3(&keys).unwrap().new_tab_page, None, "{value}");
        }
        assert_eq!(
            manifest_v3(r#""chrome_url_overrides": {"newtab": 42}"#)
                .unwrap_err()
                .key,
            "chrome_url_overrides.newtab"
        );
        assert_eq!(
            manifest_v3(r#""chrome_url_overrides": []"#).unwrap_err().key,
            "chrome_url_overrides"
        );
    }

    fn manifest_v3(keys: &str) -> Result<Manifest> {
        let separator = if keys.is_empty() { "" } else { "," };
        parse(&format!(
            r#"{{ "manifest_version": 3, "name": "T", "version": "1"{separator} {keys} }}"#
        ))
    }

    #[test]
    fn manifest_origin_fallback_takes_precedence_over_blank_matching() {
        let manifest = manifest_v3(
            r#""content_scripts": [
                { "matches": ["https://a.example/*"], "js": ["a.js"], "match_origin_as_fallback": true },
                { "matches": ["https://a.example/*"], "js": ["b.js"], "match_origin_as_fallback": false,
                  "match_about_blank": true }
            ]"#,
        )
        .unwrap();
        let entries = &manifest.content_scripts;
        assert!(entries[0].match_origin_as_fallback);
        assert!(!entries[0].match_about_blank);
        assert!(!entries[1].match_origin_as_fallback);
        assert!(!entries[1].match_about_blank);
    }

    #[test]
    fn user_scripts_is_optional_only_in_manifest_v3() {
        let manifest =
            manifest_v3(r#""permissions": ["storage", "userScripts"], "optional_permissions": ["userScripts"]"#)
                .unwrap();
        assert_eq!(manifest.permissions.api, ["storage"]);
        assert_eq!(manifest.optional_permissions.api, ["userScripts"]);
        assert!(manifest.warnings.iter().any(|warning| warning.contains("userScripts")));
    }

    #[test]
    fn manifest_v3_hosts_come_from_host_permissions() {
        let manifest = manifest_v3(
            r#""permissions": ["storage", "https://in-permissions.example/*", "<all_urls>"],
               "host_permissions": ["https://example.com/*", "not a pattern"],
               "optional_permissions": ["tabs", "https://optional.example/*"],
               "optional_host_permissions": ["https://optional-host.example/*"]"#,
        )
        .unwrap();
        assert_eq!(manifest.permissions.api, ["storage"]);
        assert_eq!(manifest.permissions.hosts, ["https://example.com/*"]);
        assert_eq!(manifest.optional_permissions.api, ["tabs"]);
        assert_eq!(
            manifest.optional_permissions.hosts,
            ["https://optional.example/*", "https://optional-host.example/*"]
        );
        assert_eq!(manifest.warnings.len(), 3, "{:?}", manifest.warnings);

        // Manifest V2 has no host_permissions.
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["https://example.com/*"],
                 "host_permissions": ["https://other.example/*"] }"#,
        )
        .unwrap();
        assert_eq!(manifest.permissions.hosts, ["https://example.com/*"]);
        assert_eq!(manifest.warnings, ["host_permissions: Is not used in Manifest V2"]);
    }

    #[test]
    fn the_hosts_of_content_scripts_are_granted() {
        let entries = r#"[{ "matches": ["https://cs.example/*", "https://example.com/*"], "js": ["a.js"] },
                          { "matches": ["https://cs.example/*"], "js": ["b.js"] }]"#;
        let manifest = manifest_v3(&format!(
            r#""host_permissions": ["https://example.com/*"], "content_scripts": {entries}"#
        ))
        .unwrap();
        assert_eq!(
            manifest.permissions.hosts,
            ["https://example.com/*", "https://cs.example/*"]
        );
        let manifest = parse(&format!(
            r#"{{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": {entries} }}"#
        ))
        .unwrap();
        assert!(manifest.permissions.hosts.is_empty());
    }

    #[test]
    fn only_approved_hosts_of_content_scripts_are_kept() {
        let entries = r#"[{ "matches": ["https://cs.example/*", "https://other.example/*"], "js": ["a.js"] }]"#;
        let manifest = manifest_v3(&format!(
            r#""host_permissions": ["https://example.com/*"], "content_scripts": {entries}"#
        ))
        .unwrap();
        let mut approved = manifest.clone();
        approved.keep_approved_hosts(Some(&["https://cs.example/*".to_owned()]));
        assert_eq!(
            approved.permissions.hosts,
            ["https://example.com/*", "https://cs.example/*"]
        );
        let mut unrecorded = manifest;
        unrecorded.keep_approved_hosts(None);
        assert_eq!(unrecorded.permissions.hosts, ["https://example.com/*"]);
    }

    #[test]
    fn side_panel_requires_a_local_default_path() {
        for panel in [r#"{}"#, r#"{ "default_path": "//example.org/panel" }"#] {
            let error = manifest_v3(&format!(r#""side_panel": {panel}"#)).unwrap_err();
            assert_eq!(error.key, "side_panel.default_path");
        }
    }

    #[test]
    fn sidebar_action_defaults() {
        let sidebar = manifest_v3(r#""sidebar_action": { "default_panel": "panel.html" }"#)
            .unwrap()
            .sidebar_action
            .unwrap();
        assert_eq!(sidebar.default_panel, "panel.html");
        assert!(sidebar.open_at_install);
        assert_eq!(sidebar.default_title, None);
        assert_eq!(sidebar.default_icon, None);

        let sidebar = parse(
            r#"{
            "manifest_version": 2, "name": "T", "version": "1",
            "sidebar_action": {
                "default_panel": "/panel.html?view=reading",
                "default_title": "Reading list",
                "default_icon": { "32": "icon.png" },
                "open_at_install": false
            }
        }"#,
        )
        .unwrap()
        .sidebar_action
        .unwrap();
        assert_eq!(
            sidebar.default_icon,
            Some(Icon::Sizes(vec![(32, "icon.png".to_owned())]))
        );
        assert_eq!(sidebar.default_title.as_deref(), Some("Reading list"));
        assert!(!sidebar.open_at_install);
    }

    #[test]
    fn sidebar_action_requires_a_panel_of_the_extension() {
        for (action, key) in [
            (r#"{}"#, "default_panel"),
            (r#"{ "default_panel": "https://example.org/" }"#, "default_panel"),
            (r#"{ "default_panel": "a", "default_title": false }"#, "default_title"),
            (r#"{ "default_panel": "a", "default_icon": [] }"#, "default_icon"),
            (r#"{ "default_panel": "a", "open_at_install": 1 }"#, "open_at_install"),
        ] {
            let error = manifest_v3(&format!(r#""sidebar_action": {action}"#)).unwrap_err();
            assert_eq!(error.key, format!("sidebar_action.{key}"));
        }
    }

    #[test]
    fn manifest_v3_action_default_state() {
        for (action, disabled) in [
            (r#"{}"#, false),
            (r#"{ "default_state": "enabled" }"#, false),
            (r#"{ "default_state": "disabled" }"#, true),
        ] {
            let manifest = manifest_v3(&format!(r#""action": {action}"#)).unwrap();
            assert_eq!(manifest.browser_action.unwrap().default_disabled, disabled);
        }
        let error = manifest_v3(r#""action": { "default_state": "hidden" }"#).unwrap_err();
        assert_eq!(error.key, "action.default_state");
    }

    #[test]
    fn theme_icons_override_manifest_icons_for_action() {
        let manifest = manifest_v3(
            r#""icons": {"32":"fallback.png"}, "action": {"theme_icons": [
                {"size":32, "light":"light.svg", "dark":"dark.svg"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            super::super::toolbar::action_icon_path(&manifest, 32, false),
            Some("dark.svg")
        );
    }

    #[test]
    fn theme_icons_require_a_size_and_both_paths() {
        for (icons, key) in [
            ("[]", ""),
            (r#"[{"size":32, "dark":"a"}]"#, "[0].light"),
            (r#"[{"size":32, "light":"a", "dark":false}]"#, "[0].dark"),
            (r#"[{"size":"32", "light":"a", "dark":"b"}]"#, "[0].size"),
        ] {
            let error = manifest_v3(&format!(r#""action": {{"theme_icons": {icons}}}"#)).unwrap_err();
            assert_eq!(error.key, format!("action.theme_icons{key}"));
        }
    }

    #[test]
    fn the_toolbar_button_is_the_action_of_the_manifest_version() {
        let manifest = manifest_v3(
            r#""action": { "default_popup": "popup.html", "default_title": "Title", "default_icon": "icon.png" },
               "browser_action": { "default_popup": "other.html" }"#,
        )
        .unwrap();
        let action = manifest.browser_action.unwrap();
        assert_eq!(action.default_popup.as_deref(), Some("popup.html"));
        assert_eq!(action.default_title.as_deref(), Some("Title"));
        assert_eq!(action.default_icon, Some(Icon::Any("icon.png".to_owned())));
        assert_eq!(manifest.warnings, ["browser_action: Is not used in Manifest V3"]);

        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "action": { "default_popup": "popup.html" } }"#,
        )
        .unwrap();
        assert_eq!(manifest.browser_action, None);
        assert_eq!(manifest.warnings, ["action: Is not used in Manifest V2"]);
    }

    #[test]
    fn page_action_patterns_are_validated() {
        for key in ["show_matches", "hide_matches"] {
            let error = manifest_v3(&format!(r#""page_action": {{ "{key}": ["invalid"] }}"#)).unwrap_err();
            assert_eq!(error.key, format!("page_action.{key}"));
        }
        let patterns = vec![r#""https://example.org/*""#; MAX_MATCH_PATTERNS].join(",");
        let error = manifest_v3(&format!(
            r#""page_action": {{ "show_matches": [{patterns}], "hide_matches": ["https://example.org/hidden/*"] }}"#,
        ))
        .unwrap_err();
        assert!(error.message.contains("match patterns"));
    }

    #[test]
    fn a_page_action_is_the_toolbar_button_without_a_browser_action() {
        let page_action = |keys: &str| {
            parse(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1", {keys} }}"#
            ))
            .unwrap()
            .browser_action
            .unwrap()
        };
        let action = page_action(r#""page_action": { "default_popup": "page.html" }"#);
        assert!(action.is_page_action);
        assert_eq!(action.default_popup.as_deref(), Some("page.html"));
        let action = page_action(r#""page_action": {}, "browser_action": { "default_popup": "browser.html" }"#);
        assert!(!action.is_page_action);
        assert_eq!(action.default_popup.as_deref(), Some("browser.html"));
        let manifest = manifest_v3(r#""page_action": {}"#).unwrap();
        assert!(manifest.browser_action.unwrap().is_page_action);
        assert!(manifest.warnings.is_empty());
        let manifest = manifest_v3(r#""page_action": {}, "action": {}"#).unwrap();
        assert!(!manifest.browser_action.unwrap().is_page_action);
        assert!(manifest.warnings.is_empty());
        let manifest = manifest_v3(r#""page_action": {}, "browser_action": {}"#).unwrap();
        assert!(manifest.browser_action.unwrap().is_page_action);
        assert_eq!(manifest.warnings, ["browser_action: Is not used in Manifest V3"]);
    }

    #[test]
    fn manifest_v3_backgrounds_are_pages() {
        let manifest =
            manifest_v3(r#""background": { "scripts": ["a.js"], "type": "module", "persistent": true }"#).unwrap();
        assert_eq!(
            manifest.background,
            Some(Background::Scripts {
                scripts: vec!["a.js".to_owned()],
                is_module: true,
                persistent: false
            })
        );
        assert_eq!(manifest.warnings, ["background.persistent: Is not used in Manifest V3"]);

        let manifest = manifest_v3(r#""background": { "scripts": ["a.js"], "service_worker": "worker.js" }"#).unwrap();
        assert!(matches!(manifest.background, Some(Background::Scripts { .. })));
        assert_eq!(manifest.warnings.len(), 1);

        let error = manifest_v3(r#""background": { "service_worker": "worker.js" }"#).unwrap_err();
        assert_eq!(error.key, "background.service_worker");
        assert!(error.message.contains("service workers are not supported"), "{error}");
    }

    #[test]
    fn manifest_v3_policies_are_stricter() {
        let manifest = manifest_v3("").unwrap();
        assert_eq!(
            manifest.content_security_policy(),
            "script-src 'self'; upgrade-insecure-requests;, script-src 'self' 'wasm-unsafe-eval';"
        );

        let manifest =
            manifest_v3(r#""content_security_policy": { "extension_pages": "script-src 'self' 'wasm-unsafe-eval'" }"#)
                .unwrap();
        assert_eq!(manifest.content_security_policy_error, None);
        assert_eq!(
            manifest.content_security_policy(),
            "script-src 'self' 'wasm-unsafe-eval'; object-src 'self', script-src 'self' 'wasm-unsafe-eval';"
        );

        // 'unsafe-eval' and code from elsewhere are not allowed, so the default policy applies.
        for policy in [
            "script-src 'self' 'unsafe-eval'",
            "script-src 'self' https://example.com",
        ] {
            let manifest = manifest_v3(&format!(
                r#""content_security_policy": {{ "extension_pages": "{policy}" }}"#
            ))
            .unwrap();
            assert!(manifest.content_security_policy_error.is_some(), "{policy}");
            assert!(
                manifest
                    .content_security_policy()
                    .starts_with(DEFAULT_CONTENT_SECURITY_POLICY_V3)
            );
        }

        // The policy of Manifest V2 is a string, which Manifest V3 does not take.
        assert_eq!(
            manifest_v3(r#""content_security_policy": "script-src 'self'""#)
                .unwrap_err()
                .key,
            "content_security_policy"
        );
    }

    #[test]
    fn manifest_v3_web_accessible_resources_name_who_may_load_them() {
        let manifest = manifest_v3(
            r#""web_accessible_resources": [
                { "resources": ["a/*"], "matches": ["https://example.com/*"] },
                { "resources": ["b.png"], "extension_ids": ["friend@example.com", "*"] }
            ]"#,
        )
        .unwrap();
        assert_eq!(
            manifest.web_accessible_resources,
            [
                WebAccessibleResourcesEntry {
                    resources: vec!["a/*".to_owned()],
                    allowed: Some(WebAccessibleResourcesRequesters {
                        matches: vec!["https://example.com/*".to_owned()],
                        extension_ids: Vec::new()
                    })
                },
                WebAccessibleResourcesEntry {
                    resources: vec!["b.png".to_owned()],
                    allowed: Some(WebAccessibleResourcesRequesters {
                        matches: Vec::new(),
                        extension_ids: vec!["friend@example.com".to_owned(), "*".to_owned()]
                    })
                }
            ]
        );

        for (keys, key) in [
            (
                r#""web_accessible_resources": [{ "resources": ["a"] }]"#,
                "web_accessible_resources[0]",
            ),
            (
                r#""web_accessible_resources": [{ "resources": ["a"], "matches": ["not a pattern"] }]"#,
                "web_accessible_resources[0].matches[0]",
            ),
            (
                r#""web_accessible_resources": [{ "resources": ["a"], "extension_ids": ["not an ID"] }]"#,
                "web_accessible_resources[0].extension_ids[0]",
            ),
            (r#""web_accessible_resources": ["a"]"#, "web_accessible_resources[0]"),
            (
                r#""web_accessible_resources": [{ "matches": ["<all_urls>"] }]"#,
                "web_accessible_resources[0].resources",
            ),
        ] {
            assert_eq!(manifest_v3(keys).unwrap_err().key, key, "{keys}");
        }
    }

    #[test]
    fn the_options_page_comes_from_options_ui_or_options_page() {
        let manifest = manifest_v3(r#""options_page": "options.html""#).unwrap();
        assert_eq!(
            manifest.options_ui,
            Some(OptionsUi {
                page: "options.html".to_owned(),
                open_in_tab: true,
                browser_style: None
            })
        );
        let manifest =
            manifest_v3(r#""options_page": "other.html", "options_ui": { "page": "options.html" }"#).unwrap();
        assert_eq!(manifest.options_ui.unwrap().page, "options.html");
    }

    #[test]
    fn content_scripts_name_their_world() {
        let manifest = manifest_v3(
            r#""content_scripts": [
                { "matches": ["<all_urls>"], "js": ["isolated.js"], "world": "ISOLATED" },
                { "matches": ["<all_urls>"], "js": ["main.js"], "world": "MAIN" }
            ]"#,
        )
        .unwrap();
        assert_eq!(manifest.content_scripts.len(), 2);
        assert_eq!(manifest.content_scripts[0].world, ContentScriptWorld::Isolated);
        assert_eq!(manifest.content_scripts[1].world, ContentScriptWorld::Main);
        assert!(manifest.warnings.is_empty());
        assert_eq!(
            manifest_v3(r#""content_scripts": [{ "matches": ["<all_urls>"], "js": ["a.js"], "world": "OTHER" }]"#)
                .unwrap_err()
                .key,
            "content_scripts[0].world"
        );
    }

    #[test]
    fn user_scripts_are_of_manifest_v2_only() {
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "user_scripts": { "api_script": "a.js" } }"#,
        )
        .unwrap();
        assert_eq!(manifest.user_scripts.unwrap().api_script.as_deref(), Some("a.js"));
        let manifest = parse(r#"{ "manifest_version": 2, "name": "T", "version": "1", "user_scripts": {} }"#).unwrap();
        assert_eq!(manifest.user_scripts, Some(UserScripts { api_script: None }));
        assert_eq!(
            parse(r#"{ "manifest_version": 2, "name": "T", "version": "1", "user_scripts": { "api_script": 1 } }"#)
                .unwrap_err()
                .key,
            "user_scripts.api_script"
        );
        let manifest = manifest_v3(r#""user_scripts": { "api_script": "a.js" }"#).unwrap();
        assert_eq!(manifest.user_scripts, None);
        assert_eq!(manifest.warnings, ["user_scripts: Is not used in Manifest V3"]);
    }

    #[test]
    fn manifest_v3_has_no_applications_key() {
        let manifest = manifest_v3(r#""applications": { "gecko": { "id": "old@example.com" } }"#).unwrap();
        assert_eq!(manifest.browser_specific_settings.id, None);
        assert_eq!(manifest.warnings, ["applications: Is not used in Manifest V3"]);
        let manifest = manifest_v3(r#""browser_specific_settings": { "gecko": { "id": "new@example.com" } }"#).unwrap();
        assert_eq!(
            manifest.browser_specific_settings.id.as_deref(),
            Some("new@example.com")
        );
    }

    #[test]
    fn invalid_manifests_say_what_is_wrong() {
        assert_eq!(error_of("[]").message, "The manifest is not a JSON object");
        assert!(error_of("{ \"manifest_version\": ").message.starts_with("Invalid JSON"));
        assert_eq!(error_of(r#"{ "manifest_version": 2, "version": "1" }"#).key, "name");
        assert_eq!(error_of(r#"{ "manifest_version": 2, "name": "T" }"#).key, "version");
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "" }"#).key,
            "version"
        );
        assert_eq!(
            error_of(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "{}" }}"#,
                "1".repeat(MAX_VERSION_LENGTH + 1)
            ))
            .key,
            "version"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": 5, "version": "1" }"#).message,
            "Expected a string"
        );
        assert_eq!(
            error_of(
                r#"{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": [{ "js": ["a.js"] }] }"#
            )
            .key,
            "content_scripts[0].matches"
        );
        assert_eq!(
            error_of(
                r#"{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": [{ "matches": ["<all_urls>"], "js": [1] }] }"#
            )
            .key,
            "content_scripts[0].js[0]"
        );
        assert_eq!(
            error_of(
                r#"{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": [{ "matches": ["<all_urls>"], "js": ["a.js"], "run_at": "later" }] }"#
            )
            .key,
            "content_scripts[0].run_at"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "page": "a.html", "scripts": ["a.js"] } }"#)
                .key,
            "background"
        );
        assert_eq!(
            error_of(
                r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "service_worker": "a.js" } }"#
            )
            .key,
            "background.service_worker"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "1", "web_accessible_resources": [{ "resources": ["a"] }] }"#)
                .key,
            "web_accessible_resources"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_specific_settings": { "gecko": { "id": "no-at-sign" } } }"#)
                .key,
            "browser_specific_settings.gecko.id"
        );
        assert_eq!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "1", "icons": { "big": "a.png" } }"#).key,
            "icons.big"
        );
    }

    #[test]
    fn match_patterns_and_globs_are_checked() {
        let with_content_script = |entry: &str| {
            format!(r#"{{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": [{entry}] }}"#)
        };
        assert_eq!(
            error_of(&with_content_script(
                r#"{ "matches": ["https://*.*.org/*"], "js": ["a.js"] }"#
            ))
            .key,
            "content_scripts[0]"
        );
        assert_eq!(
            error_of(&with_content_script(
                r#"{ "matches": ["<all_urls>"], "exclude_matches": ["ftp*://a/*"], "js": ["a.js"] }"#
            ))
            .key,
            "content_scripts[0]"
        );
        let long_glob = serde_json::to_string(&"*".repeat(5000)).unwrap();
        assert_eq!(
            error_of(&with_content_script(&format!(
                r#"{{ "matches": ["<all_urls>"], "include_globs": [{long_glob}], "js": ["a.js"] }}"#
            )))
            .key,
            "content_scripts[0]"
        );

        // A host permission that is not a valid match pattern is left out, with a warning.
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "permissions": ["storage", "https://*.*.org/*", "https://a.org/*"],
                 "optional_permissions": ["http:/a/"] }"#,
        )
        .unwrap();
        assert_eq!(manifest.permissions.api, ["storage"]);
        assert_eq!(manifest.permissions.hosts, ["https://a.org/*"]);
        assert!(manifest.optional_permissions.hosts.is_empty());
        assert_eq!(manifest.warnings.len(), 2);
        assert!(manifest.warnings[0].starts_with("permissions: \"https://*.*.org/*\" is not used"));
        assert!(manifest.warnings[1].starts_with("optional_permissions: \"http:/a/\""));
        assert!(parse(MINIMAL).unwrap().warnings.is_empty());
    }

    #[test]
    fn the_size_of_a_manifest_is_bounded() {
        let patterns = |count: usize| {
            let patterns: Vec<String> = (0..count).map(|index| format!(r#""https://a{index}.org/*""#)).collect();
            format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1", "permissions": [{}] }}"#,
                patterns.join(", ")
            )
        };
        assert!(parse(&patterns(MAX_MATCH_PATTERNS)).is_ok());
        assert!(
            error_of(&patterns(MAX_MATCH_PATTERNS + 1))
                .message
                .contains("match patterns")
        );

        let padding = " ".repeat(MAX_MANIFEST_LENGTH);
        assert!(error_of(&format!("{MINIMAL}{padding}")).message.contains("longer than"));
    }

    #[test]
    fn versions_that_are_not_integers_give_a_warning() {
        for version in ["1.0-beta", "2.1.0+build", "1.0.0-rc.1", "one"] {
            let manifest = parse(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "{version}" }}"#
            ))
            .unwrap();
            assert_eq!(manifest.version, version);
            assert_eq!(manifest.warnings.len(), 1, "{version}");
            assert!(manifest.warnings[0].starts_with("version:"));
        }
        assert!(
            parse(r#"{ "manifest_version": 2, "name": "T", "version": "1.9.15.101" }"#)
                .unwrap()
                .warnings
                .is_empty()
        );
    }

    #[test]
    fn a_content_script_without_files_is_left_out() {
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "content_scripts": [
                 { "matches": ["<all_urls>"] },
                 { "matches": ["<all_urls>"], "js": ["a.js"] } ] }"#,
        )
        .unwrap();
        assert_eq!(manifest.content_scripts.len(), 1);
        assert_eq!(manifest.content_scripts[0].js, ["a.js"]);
        assert_eq!(manifest.warnings.len(), 1);
        assert!(manifest.warnings[0].starts_with("content_scripts[0]:"));
    }

    #[test]
    fn keys_keep_the_order_of_the_manifest() {
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                 "zeta": 1, "alpha": 2,
                 "commands": { "toggle": {}, "open": {}, "_execute_browser_action": {} } }"#,
        )
        .unwrap();
        let names: Vec<&str> = manifest.commands.iter().map(|command| command.name.as_str()).collect();
        assert_eq!(names, ["toggle", "open", "_execute_browser_action"]);
        let keys: Vec<&str> = manifest.other_keys.keys().map(String::as_str).collect();
        assert_eq!(keys, ["zeta", "alpha"]);
    }

    #[test]
    fn the_default_locale_names_only_a_locale() {
        let with_locale = |locale: &str| {
            parse(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1", "default_locale": {} }}"#,
                serde_json::to_string(locale).unwrap()
            ))
        };
        for locale in ["en", "pt_BR", "zh-TW"] {
            assert_eq!(with_locale(locale).unwrap().default_locale.as_deref(), Some(locale));
        }
        for locale in [
            "",
            "../../etc",
            "en/US",
            "en US",
            "é",
            &"a".repeat(MAX_LOCALE_LENGTH + 1),
        ] {
            assert_eq!(with_locale(locale).unwrap_err().key, "default_locale", "{locale}");
        }
        let object = parse_json(r#"{ "default_locale": ".." }"#).unwrap();
        assert!(default_locale(&object).is_err());
    }

    #[test]
    fn extension_ids_are_validated() {
        assert!(is_valid_extension_id("uBlock0@raymondhill.net"));
        assert!(is_valid_extension_id("{0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51}"));
        assert!(!is_valid_extension_id("{0b4e6b7a-6c1e-4f43-a8cf}"));
        assert!(!is_valid_extension_id("name@"));
        assert!(!is_valid_extension_id("a b@example.com"));
        assert!(!is_valid_extension_id(&format!("{}@example.com", "a".repeat(80))));
        assert!(
            error_of(r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_specific_settings": { "gecko": { "id": "0123456789abcdef@unpacked-extension" } } }"#)
                .message
                .contains("@unpacked-extension")
        );
        let object =
            parse_json(r#"{ "browser_specific_settings": { "gecko": { "id": "__MSG_id__@example.com" } } }"#).unwrap();
        assert_eq!(
            declared_id(&object).unwrap_err().message,
            "An ID may not name a message"
        );
    }

    #[test]
    fn strings_are_localized_before_the_manifest_is_read() {
        let mut object = parse_json(
            r#"{ "manifest_version": 2, "name": "__MSG_name__", "version": "1",
                 "commands": { "__MSG_key__": { "description": "__MSG_description__" } } }"#,
        )
        .unwrap();
        let mut value = Value::Object(object);
        localize(&mut value, &|text| {
            Some(
                text.replace("__MSG_name__", "Localized")
                    .replace("__MSG_description__", "D"),
            )
        })
        .unwrap();
        let Value::Object(localized) = value else {
            unreachable!()
        };
        object = localized;
        let manifest = Manifest::from_json(&object).unwrap();
        assert_eq!(manifest.name, "Localized");
        assert_eq!(manifest.commands[0].name, "__MSG_key__");
        assert_eq!(manifest.commands[0].description.as_deref(), Some("D"));
    }

    #[test]
    fn a_localized_manifest_is_bounded() {
        let strings: Vec<String> = (0..17).map(|index| format!(r#""k{index}": "__MSG_m__""#)).collect();
        let object = parse_json(&format!("{{ {} }}", strings.join(", "))).unwrap();
        let megabyte = "x".repeat(1024 * 1024);
        assert!(localize(&mut Value::Object(object.clone()), &|_| Some(megabyte.clone())).is_err());
        assert!(localize(&mut Value::Object(object.clone()), &|_| Some("short".to_owned())).is_ok());
        // A string that is too long by itself.
        assert!(localize(&mut Value::Object(object), &|_| None).is_err());
    }

    #[test]
    fn data_collection_permissions_are_read_from_the_gecko_settings() {
        let manifest = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_specific_settings": { "gecko": {
                "data_collection_permissions": {
                    "required": ["none", "locationInfo", "technicalAndInteraction", "locationInfo"],
                    "optional": ["technicalAndInteraction", "searchTerms", "somethingNew"] } } } }"#,
        )
        .unwrap();
        assert_eq!(manifest.permissions.data_collection, ["locationInfo"]);
        assert_eq!(
            manifest.optional_permissions.data_collection,
            ["technicalAndInteraction", "searchTerms"]
        );
        assert_eq!(
            manifest.warnings,
            [
                "browser_specific_settings.gecko.data_collection_permissions.required: \"technicalAndInteraction\" is \
                 not used",
                "browser_specific_settings.gecko.data_collection_permissions.optional: \"somethingNew\" is not used",
            ]
        );
        let none = parse(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                "applications": { "gecko": { "data_collection_permissions": { "required": ["none"] } } } }"#,
        )
        .unwrap();
        assert!(none.permissions.is_empty() && none.optional_permissions.is_empty());
    }

    #[test]
    fn data_collection_permissions_of_the_wrong_shape_are_not_used() {
        let lists_of = |lists: &str| {
            parse(&format!(
                r#"{{ "manifest_version": 3, "name": "T", "version": "1", "browser_specific_settings": {{ "gecko": {{
                    "data_collection_permissions": {lists} }} }} }}"#
            ))
            .unwrap()
        };
        let long = format!(
            r#"{{ "optional": ["{}"] }}"#,
            vec!["searchTerms"; MAX_DATA_COLLECTION_ENTRIES + 1].join(r#"", ""#)
        );
        let manifest = lists_of(&long);
        assert_eq!(manifest.optional_permissions.data_collection, ["searchTerms"]);
        assert_eq!(
            manifest.warnings,
            [format!(
                "browser_specific_settings.gecko.data_collection_permissions.optional: Only the first \
                 {MAX_DATA_COLLECTION_ENTRIES} entries are used"
            )]
        );
        let manifest = lists_of(r#"{ "required": "locationInfo", "optional": [1, "searchTerms"] }"#);
        assert!(manifest.permissions.data_collection.is_empty());
        assert_eq!(manifest.optional_permissions.data_collection, ["searchTerms"]);
        assert_eq!(
            manifest.warnings,
            [
                "browser_specific_settings.gecko.data_collection_permissions.required: Expected an array of strings, \
                 so it is not used",
                "browser_specific_settings.gecko.data_collection_permissions.optional[0]: Expected a string, so it is \
                 not used",
            ]
        );
        let manifest = lists_of(r#"["locationInfo"]"#);
        assert!(manifest.permissions.is_empty());
        assert_eq!(
            manifest.warnings,
            ["browser_specific_settings.gecko.data_collection_permissions: Expected an object, so it is not used"]
        );
    }
}
