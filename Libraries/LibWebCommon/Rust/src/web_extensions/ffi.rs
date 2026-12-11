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
    /// The patterns, or nothing if one was not valid, in which case the set matches every URL.
    patterns: Option<MatchPatternSet>,
}

/// Makes a set of the patterns, which matches every URL if one of them is not a valid match pattern. The caller frees it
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
        Box::into_raw(Box::new(FfiMatchPatternSet { patterns }))
    })
}

/// Whether the set matches the URL, which is the serialization of a URL.
///
/// # Safety
/// `set` must be live, and `url` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_match_pattern_set_matches(set: &FfiMatchPatternSet, url: Span<'_, u8>) -> bool {
    abort_on_panic(|| {
        let Some(patterns) = &set.patterns else {
            return true;
        };
        let Ok(url) = core::str::from_utf8(url.as_slice()) else {
            return true;
        };
        match basic_parse(url, BasicParseOptions::new()) {
            Some(url) => patterns.matches(&url),
            None => true,
        }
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

    fn matches(patterns: &[&str], url: &str) -> bool {
        let spans: Vec<Span<'_, u8>> = patterns.iter().map(|pattern| Span::new(pattern.as_bytes())).collect();
        // SAFETY: The spans and their bytes outlive the calls, and the set is freed once.
        unsafe {
            let set = web_extensions_create_match_pattern_set(Span::new(&spans));
            let result = web_extensions_match_pattern_set_matches(&*set, Span::new(url.as_bytes()));
            web_extensions_free_match_pattern_set(set);
            result
        }
    }

    #[test]
    fn sets_that_c_plus_plus_makes() {
        assert!(matches(&["*://*.example.com/*"], "https://a.example.com/x"));
        assert!(!matches(&["*://*.example.com/*"], "https://example.org/x"));
        assert!(!matches(&[], "https://example.org/x"));
        // A set with a pattern that is not valid, and a URL that does not parse, match, so that no URL is left out.
        assert!(matches(
            &["*://*.example.com/*", "not a pattern"],
            "https://example.org/x"
        ));
        assert!(matches(&["*://*.example.com/*"], "not a URL"));
    }
}
