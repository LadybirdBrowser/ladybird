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

use super::manifest::Manifest;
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
    /// What the manifest asks for that each line tells of, as the patterns of sites and the names of permissions, so
    /// that what an update asks for is compared, not how it is worded.
    sources: Vec<Vec<Source>>,
}

/// What the manifest asks for that a line tells of.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Source {
    /// Access to all websites, however the manifest asks for it.
    AllWebsites,
    /// A match pattern of a host permission.
    HostPermission(String),
    /// A match pattern of a content script.
    ContentScript(String),
    /// A permission, by its name.
    Permission(String),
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
        "webRequestBlocking",
        Rank::Sensitive,
        "See, block, and change what websites load",
    ),
    ("webRequest", Rank::Sensitive, "See what websites load"),
    ("declarativeNetRequest", Rank::Sensitive, "Block content on websites"),
    ("cookies", Rank::Sensitive, "Read and change cookies"),
    ("scripting", Rank::Sensitive, "Run scripts on websites"),
    ("tabs", Rank::Sensitive, "See your open tabs"),
    ("webNavigation", Rank::Sensitive, "See the pages you visit"),
    ("history", Rank::Sensitive, "Read and change your history"),
    ("topSites", Rank::Sensitive, "See your most visited sites"),
    ("sessions", Rank::Sensitive, "See and reopen recently closed tabs"),
    ("bookmarks", Rank::Sensitive, "Read and change your bookmarks"),
    ("downloads", Rank::Sensitive, "Download files and manage your downloads"),
    ("clipboardRead", Rank::Sensitive, "Read your clipboard"),
    ("browsingData", Rank::Sensitive, "Clear your browsing data"),
    ("privacy", Rank::Sensitive, "Change your privacy settings"),
    ("proxy", Rank::Sensitive, "Change how Ladybird connects to the internet"),
    ("management", Rank::Sensitive, "Manage your other extensions"),
    (
        "nativeMessaging",
        Rank::Sensitive,
        "Talk to other apps on your computer",
    ),
    (
        "activeTab",
        Rank::Other,
        "Read and change the current page when you use it",
    ),
    ("clipboardWrite", Rank::Other, "Write to your clipboard"),
    ("notifications", Rank::Other, "Show notifications"),
    ("contextMenus", Rank::Other, "Add menu items"),
    ("menus", Rank::Other, "Add menu items"),
    ("alarms", Rank::Other, "Schedule tasks"),
    ("idle", Rank::Other, "Know when you’re away"),
    ("identity", Rank::Other, "Ask you to sign in to accounts"),
    ("storage", Rank::Other, "Save its own data"),
    ("unlimitedStorage", Rank::Other, "Save unlimited data"),
];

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
fn site_line(pattern: &str, is_host_permission: bool, all_websites: bool) -> Option<String> {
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
        PatternSchemes::One("file") => return Some("Read and change your local files".to_owned()),
        PatternSchemes::AllUrls => return Some("Read and change your local files and other pages".to_owned()),
        PatternSchemes::One(scheme) if !is_website_scheme(scheme) => {
            return Some("Read and change your local files and other pages".to_owned());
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
    // NB: A manifest can ask for a great many permissions and patterns, so each is looked up in a set, and each pattern
    //     is parsed once to sort them.
    let mut is_host_permission_by_pattern: HashMap<&str, bool> = HashMap::new();
    let mut patterns: Vec<&str> = Vec::new();
    for pattern in &manifest.permissions.hosts {
        if is_host_permission_by_pattern.insert(pattern, true).is_none() {
            patterns.push(pattern);
        }
    }
    for pattern in manifest.content_scripts.iter().flat_map(|entry| entry.matches.iter()) {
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
        sites.add(ALL_WEBSITES_LINE.to_owned(), Source::AllWebsites);
    }
    for pattern in &patterns {
        let is_host_permission = is_host_permission_by_pattern[pattern];
        if let Some(line) = site_line(pattern, is_host_permission, all_websites) {
            let source = if is_host_permission {
                Source::HostPermission((*pattern).to_owned())
            } else {
                Source::ContentScript((*pattern).to_owned())
            };
            sites.add(line, source);
        }
    }

    let permissions: HashSet<&str> = manifest.permissions.api.iter().map(String::as_str).collect();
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
        lines.add((*text).to_owned(), Source::Permission((*name).to_owned()));
    }
    // NB: Each permission that the browser has no words for is shown in full, so that none is hidden.
    let mut unknown = Lines::default();
    let mut seen_unknown: HashSet<&str> = HashSet::new();
    for permission in &manifest.permissions.api {
        if !FEATURES.iter().any(|(name, _, _)| name == permission) && seen_unknown.insert(permission) {
            unknown.add(escape_ui_text(permission), Source::Permission(permission.clone()));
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
        sources: lines.sources,
    })
    .collect()
}

// Lines in the order they are added, each once, with what each tells of.
#[derive(Default)]
struct Lines {
    lines: Vec<String>,
    sources: Vec<Vec<Source>>,
    index_of_line: HashMap<String, usize>,
}

impl Lines {
    fn add(&mut self, line: String, source: Source) {
        match self.index_of_line.entry(line) {
            Entry::Occupied(entry) => self.sources[*entry.get()].push(source),
            Entry::Vacant(entry) => {
                self.lines.push(entry.key().clone());
                self.sources.push(vec![source]);
                entry.insert(self.lines.len() - 1);
            }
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

/// Splits what a new version may do into what the installed version could not, and what it could. A line is new if it
/// tells of anything that the installed version did not ask for, even if a line of the installed version reads the
/// same, as the words of a line can stand for more than one pattern of sites.
pub fn split_by_installed(
    groups: Vec<PermissionGroup>,
    installed: &[PermissionGroup],
) -> (Vec<PermissionGroup>, Vec<PermissionGroup>) {
    let installed_sources: HashSet<&Source> = installed
        .iter()
        .flat_map(|group| group.sources.iter().flatten())
        .collect();
    // NB: A host permission grants every page of the hosts that its pattern matches, which includes each page that a
    //     content script with the same pattern runs in.
    let was_allowed = |source: &Source| {
        installed_sources.contains(source)
            || matches!(source, Source::ContentScript(pattern)
                if installed_sources.contains(&Source::HostPermission(pattern.clone())))
    };
    let mut new_groups = Vec::new();
    let mut kept_groups = Vec::new();
    for group in groups {
        let mut new = Lines::default();
        let mut kept = Lines::default();
        for (line, sources) in group.lines.into_iter().zip(group.sources) {
            let lines = if sources.iter().all(&was_allowed) {
                &mut kept
            } else {
                &mut new
            };
            lines.lines.push(line);
            lines.sources.push(sources);
        }
        for (lines, groups) in [(new, &mut new_groups), (kept, &mut kept_groups)] {
            if !lines.lines.is_empty() {
                groups.push(PermissionGroup {
                    kind: group.kind,
                    lines: lines.lines,
                    sources: lines.sources,
                });
            }
        }
    }
    (new_groups, kept_groups)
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
            "nativeMessaging",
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
        ] {
            assert!(FEATURES.iter().any(|(known, _, _)| *known == name), "{name}");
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
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["<all_urls>"] }"#,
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
                "Read and change parts of three.example",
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

    #[test]
    fn an_update_is_split_into_what_is_new_and_what_is_kept() {
        let old = describe_permissions(&manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "1",
                "permissions": ["storage", "webRequest", "*://*.example.com/*"] }"#,
        ));
        let new = describe_permissions(&manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "2",
                "permissions": ["storage", "webRequest", "webRequestBlocking", "tabs", "*://*.example.com/*",
                    "https://other.example/*"] }"#,
        ));
        let (new_groups, kept_groups) = split_by_installed(new, &old);
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sites),
            ["Read and change other.example"]
        );
        assert_eq!(
            lines_of(&new_groups, PermissionGroupKind::Sensitive),
            ["See, block, and change what websites load", "See your open tabs"]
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

        let (nothing_new, kept) = split_by_installed(old.clone(), &old);
        assert!(nothing_new.is_empty());
        assert_eq!(kept, old);
    }

    #[test]
    fn an_update_to_other_pages_of_a_site_is_new_though_worded_the_same() {
        let with_matches = |matches: &str| {
            describe_permissions(&manifest(&format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1",
                    "content_scripts": [{{ "matches": [{matches}], "js": ["a.js"] }}] }}"#
            )))
        };
        for (old, new) in [
            (r#""*://bank.example/help/*""#, r#""*://bank.example/account/*""#),
            (r#""https://*/docs/*""#, r#""https://*/login/*""#),
            (r#""https://bank.example:8080/*""#, r#""https://bank.example:8443/*""#),
        ] {
            let (new_groups, kept_groups) = split_by_installed(with_matches(new), &with_matches(old));
            assert_eq!(lines_of(&new_groups, PermissionGroupKind::Sites).len(), 1, "{new}");
            assert!(kept_groups.is_empty(), "{new}");
        }

        // A content script that runs on the pages of a host permission of the installed version reaches nothing new.
        let installed = describe_permissions(&manifest(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "permissions": ["*://bank.example/*"] }"#,
        ));
        let (new_groups, _) = split_by_installed(with_matches(r#""*://bank.example/*""#), &installed);
        assert!(new_groups.is_empty());
    }
}
