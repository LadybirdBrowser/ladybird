/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The files of an extension that pages other than its own may load, which web_accessible_resources names with paths
//! relative to the extension's directory, in which "*" stands for any run of characters, "/" included. In Manifest V2,
//! any page may load them. In Manifest V3, each entry names the pages that may load its files: those whose origins its
//! match patterns match, and those of the extensions it names.
//!
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/web_accessible_resources

use std::sync::LazyLock;

use liburl_rust::Url;
use libwebcommon_rust::web_extensions::match_pattern::{MatchPattern, MatchPatternSet};

use super::manifest::WebAccessibleResourcesEntry;

/// Who asks for a file of an extension that is not its own, as the browser knows them: by the origin of the document
/// or worker that asks, which a page cannot change, not by its URL.
#[derive(Debug, Default)]
pub enum Requester {
    /// No document or worker that the browser knows.
    #[default]
    Unknown,
    /// A document or worker of an opaque origin, as a sandboxed document is. It is of no site and no extension.
    OpaqueOrigin,
    /// A document or worker of a tuple origin, with the URL of that origin, as "https://example.com/", and the ID of the
    /// extension whose origin it is, if it is one's.
    Origin { url: Url, extension_id: Option<String> },
}

#[derive(Debug)]
struct Entry {
    patterns: Vec<String>,
    // Who may load the files: none for anyone.
    allowed: Option<Allowed>,
}

#[derive(Debug)]
struct Allowed {
    matches: MatchPatternSet,
    extension_ids: Vec<String>,
}

// The pattern that matches every URL that a match pattern can match.
static ALL_URLS: LazyLock<Option<MatchPattern>> = LazyLock::new(|| MatchPattern::parse("<all_urls>").ok());

impl Allowed {
    // NB: An entry matches the URL of the requester's origin, so a page cannot leave or enter what a pattern matches by
    //     changing its own URL, and a document that has the origin of another, such as an about:blank or srcdoc
    //     document, is that other document's requester. Only the origins of pages are web pages: a pattern's path other
    //     than "/*" matches none of them.
    // INTEROP: A requester of an opaque origin, or of an origin whose scheme no pattern can name, such as an extension
    //          page, matches only an entry whose patterns match every web page.
    fn allows(&self, requester: &Requester) -> bool {
        match requester {
            Requester::Unknown => false,
            Requester::OpaqueOrigin => self.matches.matches_all_web_urls(),
            Requester::Origin { url, extension_id } => {
                if let Some(id) = extension_id
                    && self.extension_ids.iter().any(|allowed| allowed == "*" || allowed == id)
                {
                    return true;
                }
                if self.matches.matches(url) {
                    return true;
                }
                let scheme_has_patterns = ALL_URLS.as_ref().is_some_and(|all_urls| all_urls.matches(url));
                !scheme_has_patterns && self.matches.matches_all_web_urls()
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct WebAccessibleResources {
    entries: Vec<Entry>,
}

impl WebAccessibleResources {
    /// The entries of the manifest, whose match patterns the manifest has checked. A pattern that does not parse
    /// matches nothing.
    pub fn new(entries: &[WebAccessibleResourcesEntry]) -> Self {
        let entries = entries
            .iter()
            .map(|entry| Entry {
                patterns: entry
                    .resources
                    .iter()
                    .map(|resource| resource.trim_start_matches('/').to_owned())
                    .filter(|pattern| !pattern.is_empty())
                    .collect(),
                allowed: entry.allowed.as_ref().map(|allowed| Allowed {
                    matches: MatchPatternSet::parse(allowed.matches.iter().map(String::as_str)).unwrap_or_default(),
                    extension_ids: allowed.extension_ids.clone(),
                }),
            })
            .collect();
        Self { entries }
    }

    /// Whether the requester may load the file with the path, relative to the extension's directory and with "/"
    /// between its segments. Case matters.
    pub fn allows(&self, relative_path: &str, requester: &Requester) -> bool {
        self.entries.iter().any(|entry| {
            entry
                .patterns
                .iter()
                .any(|pattern| wildcard_matches(pattern.as_bytes(), relative_path.as_bytes()))
                && entry.allowed.as_ref().is_none_or(|allowed| allowed.allows(requester))
        })
    }
}

// Whether the text matches the pattern, in which "*" matches any run of bytes.
fn wildcard_matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut pattern_index, mut text_index) = (0, 0);
    // Where the last "*" was, and where in the text it started to match.
    let mut backtrack: Option<(usize, usize)> = None;
    while text_index < text.len() {
        if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            backtrack = Some((pattern_index, text_index));
            pattern_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == text[text_index] {
            pattern_index += 1;
            text_index += 1;
        } else if let Some((star_index, star_text_index)) = backtrack {
            pattern_index = star_index + 1;
            text_index = star_text_index + 1;
            backtrack = Some((star_index, star_text_index + 1));
        } else {
            return false;
        }
    }
    pattern[pattern_index..].iter().all(|byte| *byte == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    use liburl_rust::{BasicParseOptions, basic_parse};

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_owned()).collect()
    }

    // The resources of a Manifest V2 extension.
    fn resources(entries: &[&str]) -> WebAccessibleResources {
        WebAccessibleResources::new(&[WebAccessibleResourcesEntry {
            resources: strings(entries),
            allowed: None,
        }])
    }

    impl WebAccessibleResources {
        fn contains(&self, relative_path: &str) -> bool {
            self.allows(relative_path, &Requester::default())
        }
    }

    fn page(origin: &str) -> Requester {
        Requester::Origin {
            url: basic_parse(origin, BasicParseOptions::new()).unwrap(),
            extension_id: None,
        }
    }

    // The resources of a Manifest V3 extension, with one entry.
    fn entry(resources: &[&str], matches: &[&str], extension_ids: &[&str]) -> WebAccessibleResources {
        WebAccessibleResources::new(&[WebAccessibleResourcesEntry {
            resources: strings(resources),
            allowed: Some(super::super::manifest::WebAccessibleResourcesRequesters {
                matches: strings(matches),
                extension_ids: strings(extension_ids),
            }),
        }])
    }

    #[test]
    fn manifest_v3_resources_are_only_for_the_origins_that_match() {
        let resources = entry(&["public/*"], &["https://example.com/*"], &[]);
        assert!(resources.allows("public/a.png", &page("https://example.com/")));
        assert!(!resources.allows("public/a.png", &page("https://example.org/")));
        assert!(!resources.allows("public/a.png", &page("http://example.com/")));
        assert!(!resources.allows("private/a.png", &page("https://example.com/")));
        // A requester that the browser does not know is no one that matches.
        assert!(!resources.allows("public/a.png", &Requester::Unknown));
        // Nor is a document of an opaque origin, unless every web page may load the files.
        assert!(!resources.allows("public/a.png", &Requester::OpaqueOrigin));
        assert!(entry(&["public/*"], &["<all_urls>"], &[]).allows("public/a.png", &Requester::OpaqueOrigin));
        assert!(entry(&["public/*"], &["*://*/*"], &[]).allows("public/a.png", &Requester::OpaqueOrigin));
        // An origin has no path but "/".
        let resources = entry(&["public/*"], &["https://example.com/allowed/*"], &[]);
        assert!(!resources.allows("public/a.png", &page("https://example.com/")));
    }

    #[test]
    fn manifest_v3_resources_are_for_the_extensions_they_name() {
        let extension = |id: &str| Requester::Origin {
            url: basic_parse(
                "moz-extension://00000000-0000-4000-8000-000000000001/",
                BasicParseOptions::new(),
            )
            .unwrap(),
            extension_id: Some(id.to_owned()),
        };
        let resources = entry(&["public/*"], &[], &["friend@example.com"]);
        assert!(resources.allows("public/a.png", &extension("friend@example.com")));
        assert!(!resources.allows("public/a.png", &extension("stranger@example.com")));
        assert!(!resources.allows("public/a.png", &page("https://example.com/")));
        // A document of an opaque origin is of no extension.
        assert!(!resources.allows("public/a.png", &Requester::OpaqueOrigin));
        let resources = entry(&["public/*"], &[], &["*"]);
        assert!(resources.allows("public/a.png", &extension("stranger@example.com")));
        assert!(!resources.allows("public/a.png", &page("https://example.com/")));
        assert!(!resources.allows("public/a.png", &Requester::OpaqueOrigin));
        // An extension page is no web page, but an entry for every web page is for it too.
        assert!(!entry(&["public/*"], &["https://example.com/*"], &[]).allows("public/a.png", &extension("a@b")));
        assert!(entry(&["public/*"], &["<all_urls>"], &[]).allows("public/a.png", &extension("a@b")));
    }

    #[test]
    fn manifest_v2_resources_are_for_anyone() {
        let resources = resources(&["public/*"]);
        assert!(resources.allows("public/a.png", &page("https://example.org/")));
        assert!(resources.allows("public/a.png", &Requester::Unknown));
        assert!(resources.allows("public/a.png", &Requester::OpaqueOrigin));
    }

    #[test]
    fn paths_match_with_or_without_a_leading_slash() {
        let resources = resources(&["/web_accessible_resources/*", "images/logo.png"]);
        assert!(resources.contains("web_accessible_resources/noop.js"));
        assert!(resources.contains("web_accessible_resources/sub/dir/file.txt"));
        assert!(resources.contains("images/logo.png"));
        assert!(!resources.contains("images/logo.png.map"));
        assert!(!resources.contains("background.html"));
        assert!(!resources.contains("web_accessible_resources"));
        assert!(!resources.contains("Images/logo.png"));
    }

    #[test]
    fn wildcards_match_any_run_of_characters() {
        let resources = resources(&["*.png", "fonts/*/*.woff2", "a*b*c"]);
        assert!(resources.contains("logo.png"));
        assert!(resources.contains("deep/dir/logo.png"));
        assert!(!resources.contains("logo.png.js"));
        assert!(resources.contains("fonts/x/y.woff2"));
        assert!(resources.contains("fonts/x/z/y.woff2"));
        assert!(!resources.contains("fonts/y.woff2"));
        assert!(resources.contains("abc"));
        assert!(resources.contains("aXbYbZc"));
        assert!(!resources.contains("aXbYcZ"));
    }

    #[test]
    fn nothing_is_web_accessible_by_default() {
        let resources = resources(&[]);
        assert!(!resources.contains("manifest.json"));
        let resources = resources_with_empty_entries();
        assert!(!resources.contains("manifest.json"));
    }

    fn resources_with_empty_entries() -> WebAccessibleResources {
        resources(&["", "/"])
    }

    #[test]
    fn a_lone_wildcard_matches_every_file() {
        let resources = resources(&["*"]);
        assert!(resources.contains("manifest.json"));
        assert!(resources.contains("a/b/c.js"));
    }
}
