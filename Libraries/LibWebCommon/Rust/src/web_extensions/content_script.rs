/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which documents a content script runs in.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts

use std::fmt;

use liburl_rust::url::UrlRef;

use super::glob::{Glob, GlobError, MAX_GLOB_LENGTH, QuestionMark};
use super::match_pattern::{MatchPatternError, MatchPatternSet, percent_encode_path};
use super::matching_url::{MatchingUrl, normalize_percent_encoding};

/// Why the properties of a content script do not describe the documents it runs in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContentScriptMatcherError {
    MatchPattern(MatchPatternError),
    Glob(GlobError),
}

impl fmt::Display for ContentScriptMatcherError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MatchPattern(error) => error.fmt(formatter),
            Self::Glob(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for ContentScriptMatcherError {}

impl From<MatchPatternError> for ContentScriptMatcherError {
    fn from(error: MatchPatternError) -> Self {
        Self::MatchPattern(error)
    }
}

impl From<GlobError> for ContentScriptMatcherError {
    fn from(error: GlobError) -> Self {
        Self::Glob(error)
    }
}

/// The properties of a content script that select the documents it runs in.
#[derive(Clone, Debug, Default)]
pub struct ContentScriptMatcherInit<'a> {
    pub matches: Vec<&'a str>,
    pub exclude_matches: Vec<&'a str>,
    /// None if the content script has no include_globs, which is not the same as an empty list: that matches nothing.
    pub include_globs: Option<Vec<&'a str>>,
    pub exclude_globs: Option<Vec<&'a str>>,
    pub all_frames: bool,
    pub match_about_blank: bool,
}

/// What a content script needs to know about a document to decide whether it runs in it.
#[derive(Clone, Copy, Debug)]
pub struct DocumentInfo<'a> {
    /// The URL of the document.
    pub url: UrlRef<'a>,
    /// For an about:blank or about:srcdoc document, the URL of the document it inherits its origin from, if that origin
    /// is not opaque. The caller passes the URL of the document's principal, the origin it inherited, never an about:
    /// URL, also for a frame nested in another about:blank frame.
    pub principal_url: Option<UrlRef<'a>>,
    /// Whether the document is in a top-level traversable.
    pub is_top_level: bool,
}

/// Decides which documents a content script runs in.
#[derive(Clone, Debug)]
pub struct ContentScriptMatcher {
    matches: MatchPatternSet,
    exclude_matches: MatchPatternSet,
    include_globs: Option<Vec<Glob>>,
    exclude_globs: Option<Vec<Glob>>,
    all_frames: bool,
    match_about_blank: bool,
}

fn parse_globs(globs: Option<&Vec<&str>>) -> Result<Option<Vec<Glob>>, GlobError> {
    globs
        .map(|globs| {
            globs
                .iter()
                .map(|glob| {
                    if glob.len() > MAX_GLOB_LENGTH {
                        return Err(GlobError::TooLong);
                    }
                    // NB: Non-ASCII characters and escapes in a glob are encoded as matching sees them in URLs.
                    let glob = normalize_percent_encoding(&percent_encode_path(glob)).into_owned();
                    Glob::new(&glob, QuestionMark::Wildcard)
                })
                .collect()
        })
        .transpose()
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
// A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and
// password are the empty string, and its host is null.
// NOTE: Such a URL's query and fragment can be non-null. For example, the URL record created by parsing
//       "about:blank?foo#bar" matches about:blank.
fn matches_about_blank(url: &UrlRef<'_>) -> bool {
    url.scheme() == "about" && url.serialized_host().is_none() && url.serialize_path() == "blank"
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:srcdoc
// A URL matches about:srcdoc if its scheme is "about", its path contains a single string "srcdoc", its query is null,
// its username and password are the empty string, and its host is null.
fn matches_about_srcdoc(url: &UrlRef<'_>) -> bool {
    url.scheme() == "about"
        && url.serialized_host().is_none()
        && url.serialize_path() == "srcdoc"
        && url.query().is_none()
}

// Whether the document has a URL that makes it inherit the origin of the document that created it, for the purpose of
// match_about_blank.
// NB: A query does not change this, so that a page cannot keep content scripts out of a frame with "about:blank?x".
fn inherits_origin(url: &UrlRef<'_>) -> bool {
    matches_about_blank(url) || matches_about_srcdoc(url)
}

impl ContentScriptMatcher {
    /// Parses the match patterns and globs of a content script. Any that is not valid gives an error.
    pub fn new(init: &ContentScriptMatcherInit<'_>) -> Result<Self, ContentScriptMatcherError> {
        Ok(Self {
            matches: MatchPatternSet::parse(init.matches.iter().copied())?,
            exclude_matches: MatchPatternSet::parse(init.exclude_matches.iter().copied())?,
            include_globs: parse_globs(init.include_globs.as_ref())?,
            exclude_globs: parse_globs(init.exclude_globs.as_ref())?,
            all_frames: init.all_frames,
            match_about_blank: init.match_about_blank,
        })
    }

    /// Whether the content script runs in the document.
    pub fn matches(&self, document: &DocumentInfo<'_>) -> bool {
        if !self.all_frames && !document.is_top_level {
            return false;
        }

        // An about:blank or about:srcdoc document is matched by the URL of the document it inherits its origin from,
        // and only if the content script asks for that.
        let url = document.url;
        if inherits_origin(&url) {
            if !self.match_about_blank {
                return false;
            }
            return match document.principal_url {
                Some(principal_url) => self.matches_url(principal_url),
                // A top-level about:blank document with an opaque origin has no URL to match. A content script that
                // asks to run everywhere runs in it anyway.
                // NB: Nothing is known about where such a document comes from, so a content script that leaves out
                //     anything, with exclude_matches or exclude_globs, does not run in it.
                None => {
                    document.is_top_level
                        && matches_about_blank(&url)
                        && self.matches.matches_all_web_urls()
                        && self.include_globs.is_none()
                        && self.exclude_matches.is_empty()
                        && self.exclude_globs.as_ref().is_none_or(Vec::is_empty)
                }
            };
        }

        // NB: The URL of a blob: document says nothing about where its content comes from, and data: documents have
        //     an opaque origin. No match pattern names their schemes, so content scripts never run in them.
        self.matches_url(url)
    }

    // NB: Match patterns and globs see the URL the same way, as the documentation of the `matching_url` module
    //     describes, so that no URL that a match pattern matches can slip past an exclude glob.
    fn matches_url(&self, url: UrlRef<'_>) -> bool {
        let url = MatchingUrl::new(&url);
        if !self.matches.matches_url(&url) {
            return false;
        }
        let glob_inputs: Vec<String> = url.glob_inputs().collect();
        let any_glob_matches = |globs: &[Glob]| {
            globs
                .iter()
                .any(|glob| glob_inputs.iter().any(|input| glob.matches(input)))
        };
        if let Some(include_globs) = &self.include_globs
            && !any_glob_matches(include_globs)
        {
            return false;
        }
        if self.exclude_matches.matches_url(&url) {
            return false;
        }
        if let Some(exclude_globs) = &self.exclude_globs
            && any_glob_matches(exclude_globs)
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use liburl_rust::{BasicParseOptions, Url, basic_parse};

    fn url(spec: &str) -> Url {
        basic_parse(spec, BasicParseOptions::new()).unwrap_or_else(|| panic!("{spec} is a valid URL"))
    }

    fn top_level(script: &ContentScriptMatcher, spec: &str) -> bool {
        let url = url(spec);
        script.matches(&DocumentInfo {
            url: url.as_url_ref(),
            principal_url: None,
            is_top_level: true,
        })
    }

    fn frame(script: &ContentScriptMatcher, spec: &str, principal: Option<&str>) -> bool {
        let url = url(spec);
        let principal_url = principal.map(self::url);
        script.matches(&DocumentInfo {
            url: url.as_url_ref(),
            principal_url: principal_url.as_ref().map(Url::as_url_ref),
            is_top_level: false,
        })
    }

    fn matcher(init: ContentScriptMatcherInit<'_>) -> ContentScriptMatcher {
        ContentScriptMatcher::new(&init).unwrap()
    }

    #[test]
    fn matches_and_exclude_matches() {
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["https://*.example.com/*"],
            exclude_matches: vec!["https://private.example.com/*"],
            ..Default::default()
        });
        assert!(top_level(&script, "https://www.example.com/page"));
        assert!(top_level(&script, "https://example.com/"));
        assert!(!top_level(&script, "https://private.example.com/page"));
        assert!(!top_level(&script, "https://PRIVATE.example.com./page"));
        assert!(!top_level(&script, "https://example.org/"));
        assert!(!top_level(&script, "http://www.example.com/"));
        assert!(!top_level(&script, "https://badexample.com/"));
    }

    #[test]
    fn no_matches_matches_nothing() {
        let script = matcher(ContentScriptMatcherInit::default());
        assert!(!top_level(&script, "https://example.com/"));
    }

    #[test]
    fn globs() {
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec!["*/news/*", "*?show=?"]),
            exclude_globs: Some(vec!["*draft*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "https://example.com/news/today"));
        assert!(top_level(&script, "https://example.com/list?show=1"));
        assert!(top_level(&script, "https://example.com/list?show=1#draft"));
        assert!(!top_level(&script, "https://example.com/list?show=12"));
        assert!(!top_level(&script, "https://example.com/sports/today"));
        assert!(!top_level(&script, "https://example.com/news/draft-1"));

        // Globs see the URL as the URL parser serializes it. A glob that names no port matches each port, as a match
        // pattern does.
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec!["https://example.com/*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "HTTPS://EXAMPLE.COM"));
        assert!(top_level(&script, "https://example.com:8080/"));
        assert!(!top_level(&script, "https://example.org/"));

        // A "%" that starts no escape never forms one with the escape after it, and a domain that looks like an IPv4
        // address without its trailing dots is not that address.
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec!["*/%2F*", "http://192.168.1.1/*"]),
            ..Default::default()
        });
        assert!(!top_level(&script, "https://example.com/%2F"));
        assert!(top_level(&script, "https://example.com/%2%46"));
        assert!(!top_level(&script, "http://192.168.1.1/"));
        assert!(top_level(&script, "http://192.168.1.1../"));

        // Escapes in globs are compared as in URLs.
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec!["https://bank.example/%6cogin*", "*caf%c3%a9*"]),
            ..Default::default()
        });
        assert!(!top_level(&script, "https://bank.example/login"));
        assert!(!top_level(&script, "https://bank.example/%6Cogin"));
        assert!(!top_level(&script, "https://example.com/café"));
        assert!(top_level(&script, "https://example.com/cafe"));

        // Globs see the URL without its username and password, which cannot keep an exclude glob from matching.
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec!["https://*.example/*"]),
            exclude_globs: Some(vec!["https://bank.example/*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "https://shop.example/"));
        assert!(top_level(&script, "https://user:password@shop.example/"));
        assert!(!top_level(&script, "https://bank.example/login"));
        assert!(!top_level(&script, "https://x@bank.example/login"));
        assert!(!top_level(&script, "https://x:y@bank.example/login"));
        assert!(!top_level(&script, "https://:y@bank.example/login"));
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec!["*@*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "https://x@bank.example/login"));
        assert!(!top_level(&script, "https://bank.example/@"));

        // Every glob of the include_globs must fail for a URL to be left out, but an empty list leaves out every URL.
        let empty_include_globs = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec![]),
            ..Default::default()
        });
        assert!(!top_level(&empty_include_globs, "https://example.com/"));
    }

    #[test]
    fn invalid_patterns_and_globs_are_errors() {
        let init = ContentScriptMatcherInit {
            matches: vec!["https://example.com/*", "https://*foo.com/*"],
            ..Default::default()
        };
        assert_eq!(
            ContentScriptMatcher::new(&init).err(),
            Some(ContentScriptMatcherError::MatchPattern(
                MatchPatternError::InvalidHostWildcard
            ))
        );
        let init = ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_matches: vec!["nope"],
            ..Default::default()
        };
        assert_eq!(
            ContentScriptMatcher::new(&init).err(),
            Some(ContentScriptMatcherError::MatchPattern(
                MatchPatternError::MissingScheme
            ))
        );
        let long_glob = "*".repeat(MAX_GLOB_LENGTH + 1);
        let init = ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec![&long_glob]),
            ..Default::default()
        };
        assert_eq!(
            ContentScriptMatcher::new(&init).err(),
            Some(ContentScriptMatcherError::Glob(GlobError::TooLong))
        );
    }

    #[test]
    fn all_frames() {
        let init = ContentScriptMatcherInit {
            matches: vec!["https://example.com/*"],
            ..Default::default()
        };
        let top_only = matcher(init.clone());
        assert!(top_level(&top_only, "https://example.com/"));
        assert!(!frame(&top_only, "https://example.com/", None));

        let every_frame = matcher(ContentScriptMatcherInit {
            all_frames: true,
            ..init
        });
        assert!(frame(&every_frame, "https://example.com/", None));
        assert!(!frame(&every_frame, "https://example.org/", None));
    }

    #[test]
    fn about_blank_and_srcdoc() {
        let init = ContentScriptMatcherInit {
            matches: vec!["https://example.com/*"],
            all_frames: true,
            ..Default::default()
        };
        let without = matcher(init.clone());
        assert!(!frame(&without, "about:blank", Some("https://example.com/")));
        assert!(!frame(&without, "about:srcdoc", Some("https://example.com/")));

        let with = matcher(ContentScriptMatcherInit {
            match_about_blank: true,
            ..init
        });
        assert!(frame(&with, "about:blank", Some("https://example.com/page")));
        assert!(frame(&with, "about:srcdoc", Some("https://example.com/page")));
        assert!(frame(&with, "about:blank#x", Some("https://example.com/")));
        assert!(!frame(&with, "about:blank", Some("https://example.org/")));
        assert!(!frame(&with, "about:blank", None));

        // A query or fragment does not keep a frame that inherits its origin out of the content script.
        assert!(frame(&with, "about:blank?x", Some("https://example.com/")));
        assert!(frame(&with, "about:blank?x#y", Some("https://example.com/")));
        assert!(frame(&with, "about:srcdoc#x", Some("https://example.com/")));
        assert!(!frame(&without, "about:blank?x", Some("https://example.com/")));

        // Only a URL that inherits its origin is matched by the URL of its creator.
        assert!(!frame(&with, "about:srcdoc?x", Some("https://example.com/")));
        assert!(!frame(&with, "about:blank/x", Some("https://example.com/")));
        assert!(!frame(&with, "about:other", Some("https://example.com/")));
    }

    #[test]
    fn top_level_opaque_about_blank() {
        let everywhere = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            match_about_blank: true,
            ..Default::default()
        });
        assert!(top_level(&everywhere, "about:blank"));
        assert!(!top_level(&everywhere, "about:srcdoc"));
        assert!(top_level(&everywhere, "about:blank?x#y"));

        let one_site = matcher(ContentScriptMatcherInit {
            matches: vec!["https://example.com/*"],
            match_about_blank: true,
            ..Default::default()
        });
        assert!(!top_level(&one_site, "about:blank"));

        let with_globs = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec!["*"]),
            match_about_blank: true,
            ..Default::default()
        });
        assert!(!top_level(&with_globs, "about:blank"));

        // A content script that leaves anything out does not run where nothing is known about the document's creator.
        let with_exclude_matches = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_matches: vec!["https://bank.example/*"],
            match_about_blank: true,
            ..Default::default()
        });
        assert!(!top_level(&with_exclude_matches, "about:blank"));
        let with_exclude_globs = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec!["https://bank.example/*"]),
            match_about_blank: true,
            ..Default::default()
        });
        assert!(!top_level(&with_exclude_globs, "about:blank"));
        let with_no_exclude_globs = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec![]),
            match_about_blank: true,
            ..Default::default()
        });
        assert!(top_level(&with_no_exclude_globs, "about:blank"));

        // A frame whose creator is about:blank too is matched by that URL, which no pattern matches.
        let every_frame = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            all_frames: true,
            match_about_blank: true,
            ..Default::default()
        });
        assert!(!frame(&every_frame, "about:blank", Some("about:blank")));
        assert!(!frame(&every_frame, "about:blank", None));
    }

    #[test]
    fn host_of_only_dots_is_not_the_empty_host() {
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["file:///*"],
            include_globs: Some(vec!["file:///*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "file:///share/page.html"));
        assert!(!top_level(&script, "file://./share/page.html"));

        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec!["file:///*"]),
            ..Default::default()
        });
        assert!(!top_level(&script, "file:///share/page.html"));
        // NB: Not excluded, but no "file:///*" pattern matches it either.
        assert!(top_level(&script, "file://./share/page.html"));
    }

    // Globs are matched as strings against the URL as matching sees it, as the documentation of the `matching_url`
    // module describes.
    #[test]
    fn what_a_glob_must_look_like() {
        let globs_match = |glob: &str, spec: &str| {
            let script = matcher(ContentScriptMatcherInit {
                matches: vec!["<all_urls>"],
                include_globs: Some(vec![glob]),
                ..Default::default()
            });
            top_level(&script, spec)
        };

        // Non-ASCII characters are percent-encoded as in a path.
        assert!(globs_match("*café*", "https://example.com/caf%C3%A9"));
        assert!(globs_match("*café*", "https://example.com/café"));
        assert!(globs_match("*/caf%c3%a9", "https://example.com/café"));

        // A glob may name the default port of the scheme, and a glob without a port matches every port.
        assert!(globs_match("https://bank.example:443/*", "https://bank.example/"));
        assert!(globs_match("https://bank.example:443/*", "https://bank.example:443/"));
        assert!(!globs_match("https://bank.example:443/*", "https://bank.example:8443/"));
        assert!(globs_match("https://bank.example/*", "https://bank.example:8443/"));
        assert!(globs_match("http://bank.example:80/*", "http://bank.example/"));

        // The host must be written in lowercase, without a trailing dot, and in punycode.
        assert!(!globs_match("https://Bank.Example/*", "https://bank.example/"));
        assert!(!globs_match("https://bank.example./*", "https://bank.example./"));
        assert!(globs_match("https://bank.example/*", "https://bank.example./"));
        assert!(!globs_match("https://bücher.de/*", "https://xn--bcher-kva.de/"));
        assert!(globs_match("https://xn--bcher-kva.de/*", "https://xn--bcher-kva.de/"));
    }

    // Each way to write a URL of an excluded site must be excluded by both exclude_matches and exclude_globs, and
    // must still be matched by matches and include_globs.
    #[test]
    fn exclusions_cannot_be_dodged() {
        let by_matches = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_matches: vec!["https://bank.example/*", "http://[::1]/*"],
            ..Default::default()
        });
        let by_globs = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            exclude_globs: Some(vec![
                "https://bank.example/*",
                "http://[::1]/*",
                "https://bank.example/login*",
            ]),
            ..Default::default()
        });
        let included = matcher(ContentScriptMatcherInit {
            matches: vec!["https://bank.example/*", "http://[::1]/*"],
            include_globs: Some(vec!["https://bank.example/*", "http://[::1]/*"]),
            ..Default::default()
        });
        for spec in [
            "https://bank.example/login",
            "https://bank.example./login",
            "https://bank.example../login",
            "https://BANK.Example/login",
            "https://b%61nk.example/login",
            "https://x@bank.example/login",
            "https://x:y@bank.example./login",
            "https://bank.example:443/login",
            "https://bank.example:8443/login",
            "https://bank.example",
            "https://bank.example/login#fragment",
            "https://bank.example/%6Cogin",
            "https://bank.example\\login",
            "https://bank.example/a/../login",
            "http://[0:0::1]/",
            "http://[::1]:8080/",
        ] {
            assert!(!top_level(&by_matches, spec), "exclude_matches: {spec}");
            assert!(!top_level(&by_globs, spec), "exclude_globs: {spec}");
            assert!(top_level(&included, spec), "matches and include_globs: {spec}");
        }
        for spec in [
            "https://bank.example.evil/",
            "https://evil.example/https://bank.example/",
            "https://bank.examplex/",
        ] {
            assert!(top_level(&by_matches, spec), "exclude_matches: {spec}");
            assert!(top_level(&by_globs, spec), "exclude_globs: {spec}");
            assert!(!top_level(&included, spec), "matches and include_globs: {spec}");
        }
    }

    #[test]
    fn globs_see_ports() {
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            include_globs: Some(vec!["*://*:8080/*"]),
            ..Default::default()
        });
        assert!(top_level(&script, "https://example.com:8080/"));
        assert!(!top_level(&script, "https://example.com/"));
    }

    #[test]
    fn opaque_url_schemes() {
        let script = matcher(ContentScriptMatcherInit {
            matches: vec!["<all_urls>"],
            ..Default::default()
        });
        assert!(!top_level(&script, "data:text/html,hello"));
        assert!(!top_level(&script, "blob:https://example.com/1234"));
        assert!(!top_level(&script, "javascript:alert(1)"));
        assert!(top_level(&script, "file:///tmp/page.html"));
    }
}
