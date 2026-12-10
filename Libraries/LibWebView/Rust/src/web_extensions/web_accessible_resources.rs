/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The files of an extension that any page may load, which web_accessible_resources names with paths relative to the
//! extension's directory, in which "*" stands for any run of characters, "/" included.
//!
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/web_accessible_resources

#[derive(Debug, Default)]
pub struct WebAccessibleResources {
    patterns: Vec<String>,
}

impl WebAccessibleResources {
    pub fn new(entries: &[String]) -> Self {
        let patterns = entries
            .iter()
            .map(|entry| entry.trim_start_matches('/').to_owned())
            .filter(|pattern| !pattern.is_empty())
            .collect();
        Self { patterns }
    }

    /// Whether the file with the path, relative to the extension's directory and with "/" between its segments, is
    /// web-accessible. Case matters.
    pub fn contains(&self, relative_path: &str) -> bool {
        self.patterns
            .iter()
            .any(|pattern| wildcard_matches(pattern.as_bytes(), relative_path.as_bytes()))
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

    fn resources(entries: &[&str]) -> WebAccessibleResources {
        WebAccessibleResources::new(&entries.iter().map(|entry| (*entry).to_owned()).collect::<Vec<_>>())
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
