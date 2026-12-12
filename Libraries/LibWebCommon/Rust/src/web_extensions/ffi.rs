/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The match patterns of extensions, for C++.

use ak::Span;
use liburl_rust::{BasicParseOptions, basic_parse};

use super::match_pattern::MatchPatternSet;
use crate::rust_panic::abort_on_panic;

/// A set of match patterns that C++ owns.
pub struct FfiMatchPatternSet {
    patterns: MatchPatternSet,
}

/// Makes a set of the patterns, or returns null if one of them is not a valid match pattern. The caller frees the set
/// with web_extensions_free_match_pattern_set().
///
/// # Safety
/// `patterns` must lend its spans, and each span its bytes, for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_create_match_pattern_set(
    patterns: Span<'_, Span<'_, u8>>,
) -> *mut FfiMatchPatternSet {
    abort_on_panic(|| {
        let patterns = patterns
            .as_slice()
            .iter()
            .map(|pattern| core::str::from_utf8(pattern.as_slice()).ok())
            .collect::<Option<Vec<_>>>()
            .and_then(|patterns| MatchPatternSet::parse(patterns).ok());
        match patterns {
            Some(patterns) => Box::into_raw(Box::new(FfiMatchPatternSet { patterns })),
            None => core::ptr::null_mut(),
        }
    })
}

/// Whether the set matches the URL, which is the serialization of a URL.
///
/// # Safety
/// `set` must be live, and `url` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_match_pattern_set_matches(set: &FfiMatchPatternSet, url: Span<'_, u8>) -> bool {
    abort_on_panic(|| {
        let Ok(url) = core::str::from_utf8(url.as_slice()) else {
            return false;
        };
        basic_parse(url, BasicParseOptions::new()).is_some_and(|url| set.patterns.matches(&url))
    })
}

/// Whether any pattern of the set, as a host permission, grants the URL, which is the serialization of a URL: whether
/// it matches its scheme, host and port, whatever its path.
///
/// # Safety
/// `set` must be live, and `url` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_match_pattern_set_grants_host_of(
    set: &FfiMatchPatternSet,
    url: Span<'_, u8>,
) -> bool {
    abort_on_panic(|| {
        let Ok(url) = core::str::from_utf8(url.as_slice()) else {
            return false;
        };
        basic_parse(url, BasicParseOptions::new()).is_some_and(|url| set.patterns.grants_host_of(&url))
    })
}

/// Frees a set that web_extensions_create_match_pattern_set() made.
///
/// # Safety
/// `set` must be one that web_extensions_create_match_pattern_set() made, and that is not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_free_match_pattern_set(set: *mut FfiMatchPatternSet) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a set that web_extensions_create_match_pattern_set() made, once.
        drop(unsafe { Box::from_raw(set) });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the set of the patterns matches the URL, or nothing if one of the patterns is not valid.
    fn matches(patterns: &[&str], url: &str) -> Option<bool> {
        let spans: Vec<Span<'_, u8>> = patterns.iter().map(|pattern| Span::new(pattern.as_bytes())).collect();
        // SAFETY: The spans and their bytes outlive the calls, and the set is freed once.
        unsafe {
            let set = web_extensions_create_match_pattern_set(Span::new(&spans));
            if set.is_null() {
                return None;
            }
            let result = web_extensions_match_pattern_set_matches(&*set, Span::new(url.as_bytes()));
            web_extensions_free_match_pattern_set(set);
            Some(result)
        }
    }

    #[test]
    fn sets_that_c_plus_plus_makes() {
        assert_eq!(matches(&["*://*.example.com/*"], "https://a.example.com/x"), Some(true));
        assert_eq!(matches(&["*://*.example.com/*"], "https://example.org/x"), Some(false));
        assert_eq!(matches(&[], "https://example.org/x"), Some(false));
        // NB: Each caller decides what a set that it could not make means, so that none matches every URL by mistake.
        assert_eq!(
            matches(&["*://*.example.com/*", "not a pattern"], "https://example.org/x"),
            None
        );
        assert_eq!(matches(&["<all_urls>"], "not a URL"), Some(false));
    }

    #[test]
    fn host_permissions_that_c_plus_plus_checks() {
        let grants = |pattern: &str, url: &str| {
            let spans = [Span::new(pattern.as_bytes())];
            // SAFETY: The spans and their bytes outlive the calls, and the set is freed once.
            unsafe {
                let set = web_extensions_create_match_pattern_set(Span::new(&spans));
                let result = web_extensions_match_pattern_set_grants_host_of(&*set, Span::new(url.as_bytes()));
                web_extensions_free_match_pattern_set(set);
                result
            }
        };
        // NB: A host permission grants its host whatever the path, but not another scheme, host or port.
        assert!(grants("https://example.com/foo/*", "https://example.com/bar"));
        assert!(!grants("https://example.com/foo/*", "http://example.com/foo/"));
        assert!(!grants("https://example.com/foo/*", "https://example.org/foo/"));
        assert!(!grants("https://example.com:8443/*", "https://example.com/"));
        assert!(grants("*://*.example.com/x", "http://a.example.com:80/y"));
    }
}
