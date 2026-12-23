/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which files of the content scripts of an extension go into a document, which the Hub decides for each document that
//! it creates.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts

use liburl_rust::Url;
use libwebcommon_rust::web_extensions::content_script::{ContentScriptMatcher, ContentScriptMatcherInit, DocumentInfo};

use super::manifest::{ContentScriptEntry, ContentScriptWorld, RunAt};
use super::parse_url;
use super::registry::{ContentScript, ContentScriptFile};

/// When a file of a content script goes into a document.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContentScriptInjection {
    /// A style sheet, which goes in before any DOM is built, whatever run_at says.
    StyleSheet,
    /// A style sheet of the user origin, which goes in as StyleSheet does.
    UserStyleSheet,
    DocumentStart,
    DocumentEnd,
    DocumentIdle,
    /// The API script of the user scripts that go into the document, which runs once before the first of them.
    UserScriptApiScript,
}

/// The matcher of the documents that the entry goes into, or why its match patterns or globs are not valid.
pub fn matcher_of(entry: &ContentScriptEntry) -> Result<ContentScriptMatcher, String> {
    fn strings(list: &[String]) -> Vec<&str> {
        list.iter().map(String::as_str).collect()
    }
    ContentScriptMatcher::new(&ContentScriptMatcherInit {
        matches: strings(&entry.matches),
        exclude_matches: strings(&entry.exclude_matches),
        include_globs: entry.include_globs.as_deref().map(strings),
        exclude_globs: entry.exclude_globs.as_deref().map(strings),
        all_frames: entry.all_frames,
        match_about_blank: entry.match_about_blank || entry.match_origin_as_fallback,
    })
    .map_err(|error| error.to_string())
}

/// The matchers of the entries of content_scripts.
pub struct ContentScripts {
    /// The matchers of each entry, in the order of the manifest. An entry goes into the documents of each of them.
    matchers: Vec<Vec<ContentScriptMatcher>>,
}

impl ContentScripts {
    pub fn new<'a>(entries: impl IntoIterator<Item = &'a ContentScriptEntry>) -> Self {
        // NB: The manifest checked that every match pattern and glob is valid, so each entry has a matcher.
        let matchers = entries
            .into_iter()
            .map(|entry| matcher_of(entry).into_iter().collect())
            .collect();
        Self { matchers }
    }

    /// The matchers of the scripts of Manifest V3's userScripts. Unlike a content script, a user script goes into a
    /// document that either its matches or its include_globs match.
    pub fn of_user_scripts<'a>(entries: impl IntoIterator<Item = &'a ContentScriptEntry>) -> Self {
        let matchers_of = |entry: &ContentScriptEntry| {
            let by_matches = ContentScriptEntry {
                include_globs: None,
                ..entry.clone()
            };
            let by_globs = entry.include_globs.is_some().then(|| ContentScriptEntry {
                matches: vec!["<all_urls>".to_owned()],
                ..entry.clone()
            });
            [Some(by_matches), by_globs]
                .iter()
                .flatten()
                .filter_map(|entry| matcher_of(entry).ok())
                .collect()
        };
        Self {
            matchers: entries.into_iter().map(matchers_of).collect(),
        }
    }

    /// Calls `on_file` for each file of the content scripts that goes into the document with the URL, with the world that
    /// a script runs in, in the order of the manifest. `principal_url` is the URL of the document that an about:blank or about:srcdoc document inherits
    /// its origin from, if that origin is not opaque.
    pub fn for_each_file_of_document<'a>(
        &self,
        content_scripts: &'a [ContentScript],
        url: &str,
        principal_url: Option<&str>,
        fallback_url: Option<&str>,
        is_top_level: bool,
        mut on_file: impl FnMut(ContentScriptInjection, ContentScriptWorld, &'a ContentScriptFile),
    ) {
        let matching = self.matching_entries(url, principal_url, is_top_level);
        let matching_fallback =
            fallback_url.map(|fallback_url| self.matching_entries(fallback_url, None, is_top_level));
        for (index, (script, matches)) in content_scripts.iter().zip(matching).enumerate() {
            let matches_fallback = script.entry.match_origin_as_fallback
                && matching_fallback.as_ref().is_some_and(|matching| matching[index]);
            if !matches && !matches_fallback {
                continue;
            }
            for file in &script.css {
                on_file(ContentScriptInjection::StyleSheet, script.entry.world, file);
            }
            let injection = match script.entry.run_at {
                RunAt::DocumentStart => ContentScriptInjection::DocumentStart,
                RunAt::DocumentEnd => ContentScriptInjection::DocumentEnd,
                RunAt::DocumentIdle => ContentScriptInjection::DocumentIdle,
            };
            for file in &script.js {
                on_file(injection, script.entry.world, file);
            }
        }
    }

    /// Whether any content script goes into the document with the URL, see for_each_file_of_document().
    pub fn run_in_document(&self, url: &str, principal_url: Option<&str>, is_top_level: bool) -> bool {
        self.matching_entries(url, principal_url, is_top_level)
            .iter()
            .any(|matches| *matches)
    }

    /// Whether each entry goes into the document with the URL.
    pub(super) fn matching_entries(&self, url: &str, principal_url: Option<&str>, is_top_level: bool) -> Vec<bool> {
        let Some(url) = parse_url(url) else {
            return vec![false; self.matchers.len()];
        };
        let principal_url = principal_url.and_then(parse_url);
        let document = DocumentInfo {
            url: url.as_url_ref(),
            principal_url: principal_url.as_ref().map(Url::as_url_ref),
            is_top_level,
        };
        self.matchers
            .iter()
            .map(|matchers| matchers.iter().any(|matcher| matcher.matches(&document)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::manifest::ContentScriptEntry;
    use super::*;

    fn file(path: &str) -> ContentScriptFile {
        ContentScriptFile {
            path: path.to_owned(),
            contents: String::new(),
        }
    }

    fn files_of(scripts: &[ContentScript], url: &str, principal_url: Option<&str>, is_top_level: bool) -> Vec<String> {
        let mut files = Vec::new();
        ContentScripts::new(scripts.iter().map(|script| &script.entry)).for_each_file_of_document(
            scripts,
            url,
            principal_url,
            None,
            is_top_level,
            |kind, world, file| match world {
                ContentScriptWorld::Isolated => files.push(format!("{kind:?} {}", file.path)),
                ContentScriptWorld::Main => files.push(format!("{kind:?} {} in the main world", file.path)),
            },
        );
        files
    }

    fn scripts() -> Vec<ContentScript> {
        vec![
            ContentScript {
                entry: ContentScriptEntry {
                    matches: vec!["https://a.example/*".to_owned()],
                    exclude_globs: Some(vec!["*skip*".to_owned()]),
                    run_at: RunAt::DocumentEnd,
                    ..Default::default()
                },
                js: vec![file("a1.js"), file("a2.js")],
                css: vec![file("a.css")],
            },
            ContentScript {
                entry: ContentScriptEntry {
                    matches: vec!["<all_urls>".to_owned()],
                    run_at: RunAt::DocumentStart,
                    world: ContentScriptWorld::Main,
                    all_frames: true,
                    match_about_blank: true,
                    ..Default::default()
                },
                js: vec![file("all.js")],
                css: Vec::new(),
            },
        ]
    }

    #[test]
    fn the_files_of_matching_entries_go_in_in_the_order_of_the_manifest() {
        assert_eq!(
            files_of(&scripts(), "https://a.example/page", None, true),
            [
                "StyleSheet a.css",
                "DocumentEnd a1.js",
                "DocumentEnd a2.js",
                "DocumentStart all.js in the main world"
            ]
        );
        assert_eq!(
            files_of(&scripts(), "https://a.example/skip", None, true),
            ["DocumentStart all.js in the main world"]
        );
    }

    #[test]
    fn only_entries_with_all_frames_go_into_frames() {
        assert_eq!(
            files_of(&scripts(), "https://a.example/page", None, false),
            ["DocumentStart all.js in the main world"]
        );
    }

    #[test]
    fn content_scripts_run_in_the_documents_that_they_go_into() {
        let scripts = &scripts()[..1];
        let content_scripts = ContentScripts::new(scripts.iter().map(|script| &script.entry));
        assert!(content_scripts.run_in_document("https://a.example/page", None, true));
        assert!(!content_scripts.run_in_document("https://a.example/page", None, false));
        assert!(!content_scripts.run_in_document("https://b.example/page", None, true));
    }

    #[test]
    fn no_file_goes_into_a_document_that_no_match_pattern_can_name() {
        for url in [
            "moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html",
            "about:newtab",
            "data:text/html,page",
            "not a URL",
        ] {
            assert!(files_of(&scripts(), url, None, true).is_empty(), "{url}");
        }
    }

    #[test]
    fn an_origin_to_fall_back_on_takes_no_blank_matching_away() {
        let scripts = scripts();
        let files = |principal_url, fallback_url, is_top_level| {
            let mut files = Vec::new();
            ContentScripts::new(scripts.iter().map(|script| &script.entry)).for_each_file_of_document(
                &scripts,
                "about:blank",
                principal_url,
                fallback_url,
                is_top_level,
                |_, _, file| files.push(file.path.as_str()),
            );
            files
        };
        assert_eq!(files(None, None, true), ["all.js"]);
        assert_eq!(files(None, Some("https://b.example/"), true), ["all.js"]);
        assert_eq!(files(Some("https://a.example/page"), None, false), ["all.js"]);
        assert_eq!(
            files(Some("https://a.example/page"), Some("https://a.example/"), false),
            ["all.js"]
        );
    }

    #[test]
    fn about_blank_goes_by_the_document_it_inherits_its_origin_from() {
        assert_eq!(
            files_of(&scripts(), "about:blank", Some("https://a.example/page"), false),
            ["DocumentStart all.js in the main world"]
        );
        assert!(files_of(&scripts(), "about:blank", Some("moz-extension://uuid/page.html"), false).is_empty());
    }
}
