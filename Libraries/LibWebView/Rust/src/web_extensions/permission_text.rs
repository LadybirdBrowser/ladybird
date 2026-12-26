/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an extension may do, in plain words, as the browser tells the user before an install and on about:extensions.
//!
//! The text is the browser's own, but it names what the manifest asks for, such as sites and permissions, which are
//! made fit to show with escape_ui_text(), so that no part of the manifest can look like more of the browser's text.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use libwebcommon_rust::web_extensions::match_pattern::{MatchPattern, PatternHosts, PatternSchemes};

use super::manifest::{Manifest, Permissions};
use super::ui_text::escape_ui_text;

/// The groups of what an extension may do, in the order that the browser shows them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PermissionGroupKind {
    /// The sites whose pages it may read and change.
    Sites,
    /// What gives it access to the user's data or control over the browser.
    Sensitive,
    /// What does little harm, such as storing its own data.
    Other,
    /// The permissions that the browser has no words for, by their names.
    Unknown,
}

pub const USER_SCRIPTS_WARNING: &str = "Lets the extension run scripts that aren\u{2019}t part of it, and that nobody may have reviewed, on the sites it has access to. Allow this only if you trust the extension and its scripts.";

impl PermissionGroupKind {
    pub const ALL: [Self; 4] = [Self::Sites, Self::Sensitive, Self::Other, Self::Unknown];

    pub fn heading(self) -> &'static str {
        match self {
            Self::Sites => "Websites",
            Self::Sensitive => "Browser and data",
            Self::Other => "Other",
            Self::Unknown => "Not recognized by Ladybird",
        }
    }
}

/// A group of lines of what an extension may do, each fit to show as plain text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionGroup {
    pub kind: PermissionGroupKind,
    pub lines: Vec<String>,
}

/// What a manifest asks for, each grant once, in the order of the manifest. An update is compared by its grants, not by
/// how they are worded, and each grant is kept as the manifest has it, even where a broader one covers it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Grants {
    permissions: Vec<String>,
    host_patterns: Vec<String>,
    content_scripts: Vec<ContentScriptScope>,
    data_collection: Vec<String>,
}

/// Where a content script runs, as all of what decides it.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ContentScriptScope {
    matches: Vec<String>,
    exclude_matches: Vec<String>,
    include_globs: Option<Vec<String>>,
    exclude_globs: Option<Vec<String>>,
    all_frames: bool,
    match_about_blank: bool,
    match_origin_as_fallback: bool,
}

/// A grant, by which the grants of two versions are compared.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum GrantKey<'a> {
    Permission(&'a str),
    /// webRequest and webRequestBlocking together, which only together let listeners block and change requests.
    BlockingWebRequest,
    HostPermission(&'a str),
    ContentScript(&'a ContentScriptScope),
    DataCollection(&'a str),
}

impl Grants {
    /// The grants of the permissions, as permissions.request() asks for them.
    pub fn of_permissions(permissions: &Permissions) -> Self {
        Self {
            permissions: permissions.api.clone(),
            host_patterns: permissions.hosts.clone(),
            content_scripts: Vec::new(),
            data_collection: permissions.data_collection.clone(),
        }
    }

    pub fn of_manifest(manifest: &Manifest) -> Self {
        let mut seen_permissions = HashSet::new();
        let mut seen_host_patterns = HashSet::new();
        let mut seen_content_scripts = HashSet::new();
        let scopes = manifest.content_scripts.iter().map(|entry| ContentScriptScope {
            matches: entry.matches.clone(),
            exclude_matches: entry.exclude_matches.clone(),
            include_globs: entry.include_globs.clone(),
            exclude_globs: entry.exclude_globs.clone(),
            all_frames: entry.all_frames,
            match_about_blank: entry.match_about_blank,
            match_origin_as_fallback: entry.match_origin_as_fallback,
        });
        Self {
            permissions: (manifest.permissions.api.iter())
                .filter(|name| seen_permissions.insert(name.as_str()))
                .cloned()
                .collect(),
            host_patterns: (manifest.permissions.hosts.iter())
                .filter(|pattern| seen_host_patterns.insert(pattern.as_str()))
                .cloned()
                .collect(),
            content_scripts: scopes
                .filter(|scope| seen_content_scripts.insert(scope.clone()))
                .collect(),
            data_collection: manifest.permissions.data_collection.clone(),
        }
    }

    fn has_blocking_web_request(&self) -> bool {
        ["webRequest", "webRequestBlocking"]
            .iter()
            .all(|name| self.permissions.iter().any(|permission| permission == name))
    }

    fn keys(&self) -> HashSet<GrantKey<'_>> {
        let mut keys: HashSet<GrantKey> = self.permissions.iter().map(|name| GrantKey::Permission(name)).collect();
        if self.has_blocking_web_request() {
            keys.insert(GrantKey::BlockingWebRequest);
        }
        keys.extend(
            self.host_patterns
                .iter()
                .map(|pattern| GrantKey::HostPermission(pattern)),
        );
        keys.extend(self.content_scripts.iter().map(GrantKey::ContentScript));
        keys.extend(self.data_collection.iter().map(|kind| GrantKey::DataCollection(kind)));
        keys
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Rank {
    Sensitive,
    Other,
}

// What each permission lets an extension do. A permission that is not here is shown by its name.
// NB: webRequestBlocking is told with webRequest, as it only matters with it.
const FEATURES: &[(&str, Rank, &str)] = &[
    (
        "activeTab",
        Rank::Other,
        "Read and change the current page when you use it",
    ),
    ("alarms", Rank::Other, "Schedule tasks"),
    ("bookmarks", Rank::Sensitive, "Read and change your bookmarks"),
    ("browserSettings", Rank::Sensitive, "See your browser settings"),
    ("browsingData", Rank::Sensitive, "Clear your browsing data"),
    ("clipboardRead", Rank::Sensitive, "Read your clipboard"),
    ("clipboardWrite", Rank::Other, "Write to your clipboard"),
    ("contextMenus", Rank::Other, "Add menu items"),
    ("cookies", Rank::Sensitive, "Read and change cookies"),
    ("declarativeNetRequest", Rank::Sensitive, "Block content on websites"),
    (
        "declarativeNetRequestFeedback",
        Rank::Sensitive,
        "See what websites load",
    ),
    (
        "declarativeNetRequestWithHostAccess",
        Rank::Sensitive,
        "See, block, and change what websites load",
    ),
    ("dns", Rank::Sensitive, "Look up the addresses of websites"),
    ("downloads", Rank::Sensitive, "Download files and manage your downloads"),
    ("history", Rank::Sensitive, "Read and change your history"),
    ("identity", Rank::Other, "Ask you to sign in to accounts"),
    ("idle", Rank::Other, "Know when you’re away"),
    ("management", Rank::Sensitive, "Manage your other extensions"),
    ("menus", Rank::Other, "Add menu items"),
    (
        "menus.overrideContext",
        Rank::Other,
        "Customize the menus of its own pages",
    ),
    (
        "nativeMessaging",
        Rank::Sensitive,
        "Exchange messages with other programs on your computer",
    ),
    ("notifications", Rank::Other, "Show notifications"),
    ("privacy", Rank::Sensitive, "Change your privacy settings"),
    ("proxy", Rank::Sensitive, "Change how Ladybird connects to the internet"),
    ("scripting", Rank::Sensitive, "Run scripts on websites"),
    ("search", Rank::Other, "Run web searches"),
    ("sessions", Rank::Sensitive, "See and reopen recently closed tabs"),
    ("sidePanel", Rank::Other, "Show a side panel"),
    ("storage", Rank::Other, "Save its own data"),
    ("tabs", Rank::Sensitive, "See your open tabs"),
    ("theme", Rank::Other, "Change the browser theme"),
    ("topSites", Rank::Sensitive, "See your most visited sites"),
    ("unlimitedStorage", Rank::Other, "Save unlimited data"),
    (
        "userScripts",
        Rank::Sensitive,
        "Run scripts that aren’t part of it on websites",
    ),
    ("webNavigation", Rank::Sensitive, "See the pages you visit"),
    ("webRequest", Rank::Sensitive, "See what websites load"),
    (
        "webRequestAuthProvider",
        Rank::Sensitive,
        "Answer the sign-in prompts of websites",
    ),
    (
        "webRequestBlocking",
        Rank::Sensitive,
        "See, block, and change what websites load",
    ),
    (
        "webRequestFilterResponse",
        Rank::Sensitive,
        "See, block, and change what websites load",
    ),
];

// The kinds of data that an extension may share with its developer, by the words that tell the user of them, as
// browser_specific_settings.gecko.data_collection_permissions names them. The last is only ever optional.
// https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/
const DATA_COLLECTION: &[(&str, Rank, &str)] = &[
    ("authenticationInfo", Rank::Sensitive, "sign-in information"),
    ("bookmarksInfo", Rank::Sensitive, "bookmarks"),
    ("browsingActivity", Rank::Sensitive, "browsing activity"),
    (
        "financialAndPaymentInfo",
        Rank::Sensitive,
        "financial and payment information",
    ),
    ("healthInfo", Rank::Sensitive, "health information"),
    ("locationInfo", Rank::Sensitive, "location"),
    ("personalCommunications", Rank::Sensitive, "personal messages"),
    ("personallyIdentifyingInfo", Rank::Sensitive, "personal details"),
    ("searchTerms", Rank::Sensitive, "search terms"),
    ("websiteActivity", Rank::Sensitive, "website activity"),
    ("websiteContent", Rank::Sensitive, "website content"),
    ("technicalAndInteraction", Rank::Other, "technical and usage data"),
];

pub(crate) const OPTIONAL_ONLY_DATA_COLLECTION: &str = "technicalAndInteraction";

pub(crate) fn common_data_collection_permissions() -> Vec<&'static str> {
    DATA_COLLECTION
        .iter()
        .map(|&(name, _, _)| name)
        .filter(|&name| name != OPTIONAL_ONLY_DATA_COLLECTION)
        .collect()
}

/// Whether the manifest may name the kind of data as one that the extension shares with its developer, in its optional
/// list or in its required one.
pub(crate) fn is_data_collection_permission(kind: &str, is_optional: bool) -> bool {
    DATA_COLLECTION.iter().any(|(name, _, _)| *name == kind) && (is_optional || kind != OPTIONAL_ONLY_DATA_COLLECTION)
}

// The permissions that the browser knows of, which let an extension do nothing that needs telling the user of.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/permissions
const SILENT_PERMISSIONS: &[&str] = &["contextualIdentities", "publicSuffix", "tabGroups", "tabHide"];

pub fn is_silent(permission: &str) -> bool {
    SILENT_PERMISSIONS.contains(&permission)
}

const ALL_WEBSITES_LINE: &str = "Read and change every website you visit, including what you type";

// Whether the pattern, as the extension uses it, reaches every website, which is any page of any http or https host.
pub(crate) fn covers_all_websites(pattern: &str, is_host_permission: bool) -> bool {
    let Ok(pattern) = MatchPattern::parse(pattern) else {
        return false;
    };
    ["http", "https"].into_iter().any(|scheme| {
        if is_host_permission {
            pattern.matches_every_host_with_scheme(scheme)
        } else {
            pattern.matches_all_urls_with_scheme(scheme)
        }
    })
}

// How much a match pattern covers, lowest for the broadest, so that the broadest are listed first: all URLs, then all
// websites, then every host of a scheme, then a domain with all its subdomains, the shorter domain first, then single
// hosts.
pub(crate) fn breadth_of_pattern(pattern: &str) -> (u8, usize) {
    // NB: "<all_urls>" also matches URLs of other schemes than those of websites, as file: URLs.
    if pattern == "<all_urls>" {
        return (0, 0);
    }
    if covers_all_websites(pattern, false) {
        return (0, 1);
    }
    let Ok(parsed) = MatchPattern::parse(pattern) else {
        return (4, 0);
    };
    match parsed.hosts() {
        PatternHosts::Any => (1, 0),
        PatternHosts::DomainAndSubdomains(domain) => (2, domain.split('.').count()),
        PatternHosts::Exact(_) => (3, 0),
    }
}

fn is_website_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss")
}

// The line for the sites of a pattern, if the line for all websites does not tell them already. A host permission
// grants every page of the hosts it matches, whatever the path, while content scripts run only in the pages whose URL
// the pattern matches.
fn site_line(pattern: &str, is_host_permission: bool, all_websites: bool, all_urls: bool) -> Option<String> {
    let raw = escape_ui_text(pattern);
    let Ok(parsed) = MatchPattern::parse(pattern) else {
        return Some(format!("Read and change pages matching {raw}"));
    };
    let schemes = parsed.schemes();
    if all_websites {
        match schemes {
            PatternSchemes::Websites => return None,
            PatternSchemes::One(scheme) if is_website_scheme(scheme) => return None,
            _ => {}
        }
    }
    match schemes {
        PatternSchemes::One("file") if all_urls => return None,
        PatternSchemes::One("file") => return Some("Read and change your local files".to_owned()),
        PatternSchemes::AllUrls => return Some("Read and change your local files and other pages".to_owned()),
        PatternSchemes::One(scheme) if !is_website_scheme(scheme) => {
            return Some(format!("Read and change pages matching {raw}"));
        }
        _ => {}
    }
    // NB: A path or a port narrows what the pattern reaches to parts of its sites. Any host of one scheme of websites
    //     is not all websites, which only the patterns that covers_all_websites() takes are.
    let narrowed = !(is_host_permission || parsed.matches_every_path()) || parsed.has_port();
    Some(match (parsed.hosts(), narrowed) {
        (PatternHosts::Any, _) => "Read and change some pages on every website".to_owned(),
        (PatternHosts::DomainAndSubdomains(domain), false) => {
            format!("Read and change all {} sites", escape_ui_text(domain))
        }
        (PatternHosts::DomainAndSubdomains(domain), true) => {
            format!("Read and change parts of all {} sites", escape_ui_text(domain))
        }
        (PatternHosts::Exact(host), false) => format!("Read and change {}", escape_ui_text(host)),
        (PatternHosts::Exact(host), true) => format!("Read and change parts of {}", escape_ui_text(host)),
    })
}

/// What the extension with the manifest may do, in groups, in the order of PermissionGroupKind::ALL, without the
/// groups that are empty. The sites are those of its host permissions and those that its content scripts run on, since
/// a content script can read and change the pages it runs in, the broadest first. For Manifest V3, the host permissions
/// are told as granted, as they are as the extension loads.
pub fn describe_permissions(manifest: &Manifest) -> Vec<PermissionGroup> {
    describe_grants(&Grants::of_manifest(manifest))
}

/// What the grants allow, in groups, as describe_permissions() tells them.
pub fn describe_grants(grants: &Grants) -> Vec<PermissionGroup> {
    // NB: A manifest can ask for a great many permissions and patterns, so each is looked up in a set, and each pattern
    //     is parsed once to sort them.
    let mut is_host_permission_by_pattern: HashMap<&str, bool> = HashMap::new();
    let mut patterns: Vec<&str> = Vec::new();
    for pattern in &grants.host_patterns {
        if is_host_permission_by_pattern.insert(pattern, true).is_none() {
            patterns.push(pattern);
        }
    }
    for pattern in grants.content_scripts.iter().flat_map(|scope| scope.matches.iter()) {
        if let Entry::Vacant(entry) = is_host_permission_by_pattern.entry(pattern) {
            entry.insert(false);
            patterns.push(pattern);
        }
    }
    patterns.sort_by_cached_key(|pattern| (breadth_of_pattern(pattern), *pattern));
    let all_websites = patterns
        .iter()
        .any(|pattern| covers_all_websites(pattern, is_host_permission_by_pattern[pattern]));

    let mut sites = Lines::default();
    if all_websites {
        sites.add(ALL_WEBSITES_LINE.to_owned());
    }
    // NB: The line for all URLs tells of local files already.
    let all_urls = patterns.iter().any(|pattern| {
        MatchPattern::parse(pattern).is_ok_and(|pattern| matches!(pattern.schemes(), PatternSchemes::AllUrls))
    });
    for pattern in &patterns {
        let is_host_permission = is_host_permission_by_pattern[pattern];
        if let Some(line) = site_line(pattern, is_host_permission, all_websites, all_urls) {
            sites.add(line);
        }
    }

    let permissions: HashSet<&str> = grants.permissions.iter().map(String::as_str).collect();
    let mut sensitive = Lines::default();
    let mut other = Lines::default();
    for (name, rank, text) in FEATURES {
        if !permissions.contains(name) || (*name == "webRequest" && permissions.contains("webRequestBlocking")) {
            continue;
        }
        let lines = match rank {
            Rank::Sensitive => &mut sensitive,
            Rank::Other => &mut other,
        };
        lines.add((*text).to_owned());
    }
    for (name, rank, noun) in DATA_COLLECTION {
        if grants.data_collection.iter().any(|kind| kind == name) {
            let lines = match rank {
                Rank::Sensitive => &mut sensitive,
                Rank::Other => &mut other,
            };
            lines.add(format!("Share {noun} with the developer"));
        }
    }
    // NB: Each permission that the browser has no words for is shown in full, so that none is hidden.
    let mut unknown = Lines::default();
    for permission in &grants.permissions {
        if !FEATURES.iter().any(|(name, _, _)| name == permission) && !is_silent(permission) {
            unknown.add(escape_ui_text(permission));
        }
    }

    [
        (PermissionGroupKind::Sites, sites),
        (PermissionGroupKind::Sensitive, sensitive),
        (PermissionGroupKind::Other, other),
        (PermissionGroupKind::Unknown, unknown),
    ]
    .into_iter()
    .filter(|(_, lines)| !lines.lines.is_empty())
    .map(|(kind, lines)| PermissionGroup {
        kind,
        lines: lines.lines,
    })
    .collect()
}

// Lines in the order they are added, each once.
#[derive(Default)]
struct Lines {
    lines: Vec<String>,
    seen: HashSet<String>,
}

impl Lines {
    fn add(&mut self, line: String) {
        if self.seen.insert(line.clone()) {
            self.lines.push(line);
        }
    }
}

/// The groups as JSON, each with its heading and its lines, for the browser's UI to lay out as plain text.
pub fn groups_json(groups: &[PermissionGroup]) -> serde_json::Value {
    serde_json::Value::Array(
        groups
            .iter()
            .map(|group| serde_json::json!({ "heading": group.kind.heading(), "lines": group.lines }))
            .collect(),
    )
}

/// Whether the groups give the extension access to all websites.
pub fn has_all_websites(groups: &[PermissionGroup]) -> bool {
    groups.iter().any(|group| {
        group.kind == PermissionGroupKind::Sites && group.lines.iter().any(|line| line == ALL_WEBSITES_LINE)
    })
}

/// Splits the grants of a new version into those that the installed version did not have, and those that it had. A
/// grant is new unless the installed version had it exactly, so that each change of what a version may do is told, even
/// where a broader grant covers it or the words of a line stay the same.
fn split_by_installed(grants: &Grants, installed: &Grants) -> (Grants, Grants) {
    let installed_keys = installed.keys();
    let installed_host_patterns: HashSet<&str> = installed.host_patterns.iter().map(String::as_str).collect();
    // NB: webRequest and webRequestBlocking are new together when what they allow together is.
    let blocking_web_request_is_new =
        grants.has_blocking_web_request() && !installed_keys.contains(&GrantKey::BlockingWebRequest);
    let mut new = Grants::default();
    let mut kept = Grants::default();
    for name in &grants.permissions {
        let is_new = !installed_keys.contains(&GrantKey::Permission(name))
            || (blocking_web_request_is_new && matches!(name.as_str(), "webRequest" | "webRequestBlocking"));
        if is_new { &mut new } else { &mut kept }.permissions.push(name.clone());
    }
    for pattern in &grants.host_patterns {
        let is_new = !installed_keys.contains(&GrantKey::HostPermission(pattern));
        if is_new { &mut new } else { &mut kept }
            .host_patterns
            .push(pattern.clone());
    }
    // NB: A host permission grants every page of the hosts that its pattern matches, in any frame, which includes each
    //     page that a content script with the same patterns runs in. It doesn't grant the documents that origin
    //     fallback reaches through the origin that created them.
    for scope in &grants.content_scripts {
        let is_covered_by_hosts = !scope.match_origin_as_fallback
            && !scope.matches.is_empty()
            && scope
                .matches
                .iter()
                .all(|pattern| installed_host_patterns.contains(pattern.as_str()));
        let is_new = !installed_keys.contains(&GrantKey::ContentScript(scope)) && !is_covered_by_hosts;
        if is_new { &mut new } else { &mut kept }
            .content_scripts
            .push(scope.clone());
    }
    for kind in &grants.data_collection {
        let is_new = !installed_keys.contains(&GrantKey::DataCollection(kind));
        if is_new { &mut new } else { &mut kept }
            .data_collection
            .push(kind.clone());
    }
    (new, kept)
}

/// What a new version may do that the installed version could not, and what it could, each in groups as
/// describe_permissions() tells them. Each side is worded on its own, so that a line of one never hides a grant of the
/// other.
pub fn describe_update(grants: &Grants, installed: &Grants) -> (Vec<PermissionGroup>, Vec<PermissionGroup>) {
    let (new, kept) = split_by_installed(grants, installed);
    (describe_grants(&new), describe_grants(&kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: &str) -> Manifest {
        Manifest::from_json(&super::super::manifest::parse_json(json).unwrap()).unwrap()
    }

    fn lines_of(groups: &[PermissionGroup], kind: PermissionGroupKind) -> Vec<&str> {
        groups
            .iter()
            .filter(|group| group.kind == kind)
            .flat_map(|group| group.lines.iter().map(String::as_str))
            .collect()
    }

    #[test]
    fn every_known_permission_has_words() {
        for (name, _, text) in FEATURES {
            assert!(!text.is_empty(), "{name}");
            let groups = describe_permissions(&manifest(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["{name}"] }}"#
            )));
            assert!(lines_of(&groups, PermissionGroupKind::Unknown).is_empty(), "{name}");
            assert_eq!(groups.iter().map(|group| group.lines.len()).sum::<usize>(), 1, "{name}");
        }
        for name in [
            "webRequest",
            "webRequestBlocking",
            "tabs",
            "cookies",
            "storage",
            "webNavigation",
            "alarms",
            "clipboardRead",
            "clipboardWrite",
            "downloads",
            "history",
            "bookmarks",
            "scripting",
            "activeTab",
            "notifications",
            "unlimitedStorage",
            "contextMenus",
            "menus",
            "privacy",
            "proxy",
            "management",
            "browsingData",
            "identity",
            "idle",
            "topSites",
            "sessions",
            "declarativeNetRequest",
            "declarativeNetRequestWithHostAccess",
            "declarativeNetRequestFeedback",
            "dns",
            "browserSettings",
            "sidePanel",
            "userScripts",
            "webRequestAuthProvider",
            "webRequestFilterResponse",
        ] {
            assert!(FEATURES.iter().any(|(known, _, _)| *known == name), "{name}");
        }
    }

    #[test]
    fn every_permission_that_the_code_checks_is_known() {
        let libraries = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut names = HashSet::new();
        for directory in [
            "LibWebView/Rust/src/web_extensions",
            "LibWebView",
            "LibWeb/WebExtensions",
        ] {
            for entry in std::fs::read_dir(libraries.join(directory)).unwrap() {
                let path = entry.unwrap().path();
                if !path
                    .extension()
                    .is_some_and(|extension| extension == "rs" || extension == "cpp" || extension == "js")
                {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                for check in ["ermissions.has(\"", "has_api_permission(\"", "hasPermission(\""] {
                    for rest in source.split(check).skip(1) {
                        names.insert(rest.split('"').next().unwrap().to_owned());
                    }
                }
            }
        }
        for name in ["cookies", "idle", "tabGroups", "userScripts"] {
            assert!(names.contains(name), "{name}");
        }
        for name in names {
            assert!(
                is_silent(&name) || FEATURES.iter().any(|(known, _, _)| *known == name),
                "{name}"
            );
        }
    }

    #[test]
    fn permissions_are_ranked_and_unknown_ones_are_shown_by_name() {
        let groups = describe_permissions(&manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                "permissions": ["storage", "webRequest", "webRequestBlocking", "fancyNewThing", "fancyNewThing", "menus",
                    "contextMenus"] }"#,
        ));
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Sensitive),
            ["See, block, and change what websites load"]
        );
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Other),
            ["Add menu items", "Save its own data"]
        );
        assert_eq!(lines_of(&groups, PermissionGroupKind::Unknown), ["fancyNewThing"]);
        let kinds: Vec<_> = groups.iter().map(|group| group.kind).collect();
        assert_eq!(
            kinds,
            [
                PermissionGroupKind::Sensitive,
                PermissionGroupKind::Other,
                PermissionGroupKind::Unknown
            ]
        );
    }

    #[test]
    fn all_websites_are_told_in_one_line() {
        for json in [
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["<all_urls>"] }"#,
            r#"{ "manifest_version": 3, "name": "T", "version": "1", "host_permissions": ["*://*/*"] }"#,
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                "content_scripts": [{ "matches": ["https://*/*", "https://example.com/*"], "js": ["a.js"] }] }"#,
        ] {
            let groups = describe_permissions(&manifest(json));
            let sites = lines_of(&groups, PermissionGroupKind::Sites);
            assert_eq!(sites[0], ALL_WEBSITES_LINE, "{json}");
            assert!(has_all_websites(&groups));
            assert!(!sites.iter().any(|line| line.contains("example.com")), "{json}");
        }
        let groups = describe_permissions(&manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["<all_urls>", "file:///*"] }"#,
        ));
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Sites),
            [ALL_WEBSITES_LINE, "Read and change your local files and other pages"]
        );
    }

    #[test]
    fn sites_are_told_in_words_the_broadest_first() {
        let groups = describe_permissions(&manifest(
            r#"{ "manifest_version": 3, "name": "T", "version": "1",
                "host_permissions": ["https://one.example/*", "*://*.example.com/*", "*://two.example:8080/*"],
                "content_scripts": [{ "matches": ["*://three.example/path/*", "*://*.example.com/*"], "js": ["a.js"] }] }"#,
        ));
        assert!(!has_all_websites(&groups));
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Sites),
            [
                "Read and change all example.com sites",
                "Read and change three.example",
                "Read and change parts of two.example",
                "Read and change one.example",
            ]
        );
    }

    #[test]
    fn what_the_manifest_names_is_escaped() {
        let groups = describe_permissions(&manifest(
            "{ \"manifest_version\": 2, \"name\": \"T\", \"version\": \"1\", \"permissions\": [\"a\\u202eb\"] }",
        ));
        assert_eq!(lines_of(&groups, PermissionGroupKind::Unknown), ["a\\u{202e}b"]);
    }

    fn update(old: &str, new: &str) -> (Vec<PermissionGroup>, Vec<PermissionGroup>) {
        describe_update(
            &Grants::of_manifest(&manifest(new)),
            &Grants::of_manifest(&manifest(old)),
        )
    }

    fn with_hosts(hosts: &str) -> String {
        format!(r#"{{ "manifest_version": 3, "name": "T", "version": "1", "host_permissions": [{hosts}] }}"#)
    }

    fn with_content_script(entry: &str) -> String {
        format!(
            r#"{{ "manifest_version": 2, "name": "T", "version": "1",
                "content_scripts": [{{ "js": ["a.js"], {entry} }}] }}"#
        )
    }

    #[test]
    fn a_permission_that_grants_nothing_to_tell_has_no_line() {
        let groups = describe_permissions(&manifest(&with_permissions(
            r#""publicSuffix", "tabGroups", "contextualIdentities", "dns""#,
        )));
        assert_eq!(
            groups,
            [PermissionGroup {
                kind: PermissionGroupKind::Sensitive,
                lines: vec!["Look up the addresses of websites".to_owned()],
            }]
        );
    }

    fn with_permissions(permissions: &str) -> String {
        format!(r#"{{ "manifest_version": 2, "name": "T", "version": "1", "permissions": [{permissions}] }}"#)
    }

    #[test]
    fn an_update_is_split_into_what_is_new_and_what_is_kept() {
        let old = with_permissions(r#""storage", "webRequest", "*://*.example.com/*""#);
        let new = with_permissions(
            r#""storage", "webRequest", "webRequestBlocking", "tabs", "*://*.example.com/*", "https://other.example/*""#,
        );
        let (new_groups, kept_groups) = update(&old, &new);
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sites),
            ["Read and change other.example"]
        );
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sensitive),
            ["See your open tabs", "See, block, and change what websites load"]
        );
        assert!(lines_of(&new_groups, PermissionGroupKind::Other).is_empty());
        assert_eq!(
            lines_of(&kept_groups, PermissionGroupKind::Other),
            ["Save its own data"]
        );
        assert_eq!(
            lines_of(&kept_groups, PermissionGroupKind::Sites),
            ["Read and change all example.com sites"]
        );
        assert!(lines_of(&kept_groups, PermissionGroupKind::Sensitive).is_empty());

        let (nothing_new, kept) = update(&old, &old);
        assert!(nothing_new.is_empty());
        assert_eq!(kept, describe_permissions(&manifest(&old)));
    }

    #[test]
    fn an_update_to_other_pages_of_a_site_is_new_though_worded_the_same() {
        for (old, new) in [
            (r#""*://bank.example/help/*""#, r#""*://bank.example/account/*""#),
            (r#""https://*/docs/*""#, r#""https://*/login/*""#),
            (r#""https://bank.example:8080/*""#, r#""https://bank.example:8443/*""#),
        ] {
            let (new_groups, kept_groups) = update(
                &with_content_script(&format!(r#""matches": [{old}]"#)),
                &with_content_script(&format!(r#""matches": [{new}]"#)),
            );
            assert_eq!(lines_of(&new_groups, PermissionGroupKind::Sites).len(), 1, "{new}");
            assert!(kept_groups.is_empty(), "{new}");
        }

        // A content script that runs on the pages of a host permission of the installed version reaches nothing new.
        let (new_groups, _) = update(
            &with_permissions(r#""*://bank.example/*""#),
            &with_content_script(r#""matches": ["*://bank.example/*"], "all_frames": true"#),
        );
        assert!(new_groups.is_empty());
    }

    #[test]
    fn an_update_from_one_scheme_of_all_hosts_to_all_websites_is_new() {
        let (new_groups, kept_groups) = update(&with_hosts(r#""http://*/*""#), &with_hosts(r#""*://*/*""#));
        assert_eq!(lines_of(&new_groups, PermissionGroupKind::Sites), [ALL_WEBSITES_LINE]);
        assert!(kept_groups.is_empty());
    }

    #[test]
    fn a_site_that_an_update_keeps_is_kept_when_a_broader_grant_goes() {
        let (new_groups, kept_groups) = update(
            &with_hosts(r#""*://*/*", "https://bank.example/*""#),
            &with_hosts(r#""https://bank.example/*""#),
        );
        assert!(new_groups.is_empty());
        assert_eq!(
            lines_of(&kept_groups, PermissionGroupKind::Sites),
            ["Read and change bank.example"]
        );

        // NB: A grant that the line for all websites tells of in the new version is new, and is told on that side.
        let (new_groups, kept_groups) = update(
            &with_hosts(r#""*://*/*""#),
            &with_hosts(r#""*://*/*", "https://bank.example/*""#),
        );
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sites),
            ["Read and change bank.example"]
        );
        assert_eq!(lines_of(&kept_groups, PermissionGroupKind::Sites), [ALL_WEBSITES_LINE]);
    }

    #[test]
    fn an_update_that_lets_a_content_script_run_in_more_pages_is_new() {
        let matches = r#""matches": ["https://bank.example/*"]"#;
        for (old, new) in [
            (
                format!(r#"{matches}, "exclude_matches": ["https://bank.example/account/*"]"#),
                matches.to_owned(),
            ),
            (
                format!(r#"{matches}, "exclude_globs": ["*account*"]"#),
                matches.to_owned(),
            ),
            (format!(r#"{matches}, "include_globs": ["*help*"]"#), matches.to_owned()),
            (matches.to_owned(), format!(r#"{matches}, "all_frames": true"#)),
            (matches.to_owned(), format!(r#"{matches}, "match_about_blank": true"#)),
            (
                matches.to_owned(),
                format!(r#"{matches}, "match_origin_as_fallback": true"#),
            ),
            (
                format!(r#"{matches}, "match_about_blank": true"#),
                format!(r#"{matches}, "match_origin_as_fallback": true"#),
            ),
        ] {
            let (new_groups, kept_groups) = update(&with_content_script(&old), &with_content_script(&new));
            assert_eq!(
                lines_of(&new_groups, PermissionGroupKind::Sites),
                ["Read and change bank.example"],
                "{new}"
            );
            assert!(kept_groups.is_empty(), "{new}");
        }
        let entry = with_content_script(&format!(r#"{matches}, "exclude_globs": ["*account*"]"#));
        let (new_groups, _) = update(&entry, &entry);
        assert!(new_groups.is_empty());
    }

    #[test]
    fn an_update_that_adds_origin_fallback_is_new_even_with_access_to_its_hosts() {
        let script = |entry: &str| {
            format!(
                r#"{{ "manifest_version": 3, "name": "T", "version": "1",
                    "content_scripts": [{{ "js": ["a.js"], "matches": ["https://bank.example/*"]{entry} }}] }}"#
            )
        };
        let fallback = script(r#", "match_origin_as_fallback": true"#);
        let (new_groups, _) = update(&script(""), &fallback);
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sites),
            ["Read and change bank.example"]
        );
        let (new_groups, _) = update(&fallback, &fallback);
        assert!(new_groups.is_empty());
        let (new_groups, _) = update(&script(""), &script(r#", "all_frames": true"#));
        assert!(new_groups.is_empty());
    }

    #[test]
    fn web_request_that_makes_blocking_listeners_work_is_new() {
        for (old, new) in [
            (r#""webRequestBlocking""#, r#""webRequestBlocking", "webRequest""#),
            (r#""webRequest""#, r#""webRequest", "webRequestBlocking""#),
        ] {
            let (new_groups, kept_groups) = update(&with_permissions(old), &with_permissions(new));
            assert_eq!(
                lines_of(&new_groups, PermissionGroupKind::Sensitive),
                ["See, block, and change what websites load"],
                "{new}"
            );
            assert!(kept_groups.is_empty(), "{new}");
        }
        let both = with_permissions(r#""webRequest", "webRequestBlocking""#);
        let (new_groups, _) = update(&both, &both);
        assert!(new_groups.is_empty());
    }

    #[test]
    fn a_grant_of_other_schemes_is_told_by_its_pattern() {
        let groups = describe_permissions(&manifest(&with_hosts(r#""ftp://files.example/*""#)));
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Sites),
            ["Read and change pages matching ftp://files.example/*"]
        );
    }

    #[test]
    fn data_collection_is_told_as_sharing_with_the_developer() {
        let manifest = manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_specific_settings": { "gecko": {
                "data_collection_permissions": { "required": ["websiteContent", "locationInfo"],
                    "optional": ["technicalAndInteraction"] } } } }"#,
        );
        let groups = describe_permissions(&manifest);
        assert_eq!(
            lines_of(&groups, PermissionGroupKind::Sensitive),
            [
                "Share location with the developer",
                "Share website content with the developer"
            ]
        );
        assert!(lines_of(&groups, PermissionGroupKind::Other).is_empty());
        let mut updated = manifest.clone();
        updated.permissions.data_collection.push("searchTerms".to_owned());
        let (new, kept) = describe_update(&Grants::of_manifest(&updated), &Grants::of_manifest(&manifest));
        assert_eq!(
            lines_of(&new, PermissionGroupKind::Sensitive),
            ["Share search terms with the developer"]
        );
        assert_eq!(lines_of(&kept, PermissionGroupKind::Sensitive).len(), 2);
        let optional = Grants::of_permissions(&manifest.optional_permissions);
        assert_eq!(
            lines_of(&describe_grants(&optional), PermissionGroupKind::Other),
            ["Share technical and usage data with the developer"]
        );
    }
}
