/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The popup of an extension's toolbar button: the page that default_popup of browser_action names.
//!
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/browser_action
//!
//! The popup is browser UI that shows a page of the extension, so its path must name a file of the extension. A path
//! with a scheme or a host, with a backslash, or with a ".." segment is refused, even one that would stay inside the
//! extension, so that no reading of the path can leave it.

use std::fmt;

use liburl_rust::url::{is_double_dot_path_segment, is_single_dot_path_segment, is_url_scheme_string};

use super::registry::{Extension, ResourceAccess, ResourceSource};
use super::resource_path::split_page_path;

/// Why an extension has no popup that the browser opens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PopupError {
    /// The manifest names no popup.
    NoPopup,
    /// The manifest's path of the popup is not a path inside the extension.
    InvalidPath(&'static str),
    /// The popup's path names no file of the extension.
    MissingFile,
}

impl fmt::Display for PopupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPopup => formatter.write_str("The extension has no popup"),
            Self::InvalidPath(reason) => write!(formatter, "The path of the extension's popup {reason}"),
            Self::MissingFile => formatter.write_str("The extension has no file at the path of its popup"),
        }
    }
}

/// The path of the extension URL of the popup that the manifest path names, with its query and fragment, as
/// "/popup/index.html?view=popup".
pub fn popup_url_path_of(manifest_path: &str) -> Result<String, PopupError> {
    let (path, suffix) = split_page_path(manifest_path);
    if path.is_empty() {
        return Err(PopupError::InvalidPath("is empty"));
    }
    if manifest_path.contains('\\') {
        return Err(PopupError::InvalidPath("has a backslash"));
    }
    // NB: The URL parser drops tabs and newlines anywhere, and C0 controls and spaces at either end, so the path that
    //     was checked and the URL could name different files.
    if manifest_path.contains(|character: char| character.is_ascii_control()) {
        return Err(PopupError::InvalidPath("has a control character"));
    }
    if manifest_path.starts_with(' ') || manifest_path.ends_with(' ') {
        return Err(PopupError::InvalidPath("starts or ends with a space"));
    }
    if path.starts_with("//") {
        return Err(PopupError::InvalidPath("has a host"));
    }
    if path
        .split_once(':')
        .is_some_and(|(scheme, _)| is_url_scheme_string(scheme))
    {
        return Err(PopupError::InvalidPath("has a scheme"));
    }
    if path
        .split('/')
        .any(|segment| is_double_dot_path_segment(segment.as_bytes()))
    {
        return Err(PopupError::InvalidPath("has a \"..\" segment"));
    }
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty() && !is_single_dot_path_segment(segment.as_bytes()))
        .collect();
    if segments.is_empty() {
        return Err(PopupError::InvalidPath("names no file"));
    }
    let url_path = format!("/{}{suffix}", segments.join("/"));
    // NB: Without its dot segments, a path such as "popup.html /." ends with a space that the URL parser drops.
    if url_path.ends_with(' ') {
        return Err(PopupError::InvalidPath("ends with a space"));
    }
    Ok(url_path)
}

/// The path of the extension URL of the extension's popup, if it has one that names a file of the extension.
pub fn popup_url_path(extension: &Extension, page_action: bool) -> Result<String, PopupError> {
    let action = if page_action {
        &extension.manifest.page_action
    } else {
        &extension.manifest.browser_action
    };
    let Some(manifest_path) = action.as_ref().and_then(|action| action.default_popup.as_deref()) else {
        return Err(PopupError::NoPopup);
    };
    popup_file_url_path(extension, manifest_path)
}

/// The path of the extension URL of the popup that the path names, as the manifest or the action API gives it, if it
/// names a file of the extension.
pub fn popup_file_url_path(extension: &Extension, manifest_path: &str) -> Result<String, PopupError> {
    let url_path = popup_url_path_of(manifest_path)?;
    let (file_path, _) = split_page_path(&url_path);
    // NB: Only a file of the extension is a popup: not a directory, and not the page that the browser makes for the
    //     background scripts.
    let located = extension
        .locate_resource(file_path, ResourceAccess::All)
        .map_err(|_| PopupError::MissingFile)?;
    match located.source {
        ResourceSource::File(reader) if reader.is_file() => Ok(url_path),
        _ => Err(PopupError::MissingFile),
    }
}

#[cfg(test)]
mod tests {
    use super::super::registry::ExtensionRegistry;
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    // The extension, with the directory that it is loaded from, which goes away with it.
    fn load(manifest: &str, files: &[&str]) -> (Extension, TemporaryDirectory) {
        let directory = TemporaryDirectory::new("extension-popup");
        directory.write("manifest.json", manifest);
        for file in files {
            directory.write(file, "file");
        }
        let extension = ExtensionRegistry::new(None, "en-US").load(&directory.path).unwrap();
        (extension, directory)
    }

    #[test]
    fn the_popup_must_be_a_file_of_the_extension() {
        let manifest = |popup: &str| {
            format!(
                r#"{{ "manifest_version": 2, "name": "T", "version": "1", "browser_action": {{ "default_popup": "{popup}" }} }}"#
            )
        };
        let (extension, _directory) = load(&manifest("popup/index.html?view=popup"), &["popup/index.html"]);
        assert_eq!(
            popup_url_path(&extension, false).unwrap(),
            "/popup/index.html?view=popup"
        );
        let (extension, _directory) = load(&manifest("popup.css"), &["popup.css"]);
        assert_eq!(popup_url_path(&extension, false).unwrap(), "/popup.css");
        let (extension, _directory) = load(&manifest("missing.html"), &["popup.html"]);
        assert_eq!(popup_url_path(&extension, false).unwrap_err(), PopupError::MissingFile);
        let (extension, _directory) = load(&manifest("popup"), &["popup/index.html"]);
        assert_eq!(popup_url_path(&extension, false).unwrap_err(), PopupError::MissingFile);
        let (extension, _directory) = load(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "background": { "scripts": ["background.js"] },
                 "browser_action": { "default_popup": "_generated_background_page.html" } }"#,
            &["background.js"],
        );
        assert_eq!(popup_url_path(&extension, false).unwrap_err(), PopupError::MissingFile);
        let (extension, _directory) = load(&manifest("../popup.html"), &["popup.html"]);
        assert!(matches!(
            popup_url_path(&extension, false).unwrap_err(),
            PopupError::InvalidPath(_)
        ));
        let (extension, _directory) = load(
            r#"{ "manifest_version": 2, "name": "T", "version": "1", "browser_action": {} }"#,
            &[],
        );
        assert_eq!(popup_url_path(&extension, false).unwrap_err(), PopupError::NoPopup);
        let (extension, _directory) = load(r#"{ "manifest_version": 2, "name": "T", "version": "1" }"#, &[]);
        assert_eq!(popup_url_path(&extension, false).unwrap_err(), PopupError::NoPopup);
    }

    #[test]
    fn popup_paths_inside_the_extension_are_url_paths() {
        assert_eq!(popup_url_path_of("popup.html").unwrap(), "/popup.html");
        assert_eq!(popup_url_path_of("/popup/index.html").unwrap(), "/popup/index.html");
        assert_eq!(popup_url_path_of("./popup//index.html").unwrap(), "/popup/index.html");
        assert_eq!(
            popup_url_path_of("popup/index.html?uilocation=popup#top").unwrap(),
            "/popup/index.html?uilocation=popup#top"
        );
        assert_eq!(popup_url_path_of("popup.html%20/.").unwrap(), "/popup.html%20");
        // NB: A query or a fragment may have what a path may not.
        assert_eq!(
            popup_url_path_of("popup.html?next=../a").unwrap(),
            "/popup.html?next=../a"
        );
    }

    #[test]
    fn popup_paths_that_could_leave_the_extension_are_refused() {
        for path in [
            "",
            "?query",
            "https://example.com/popup.html",
            "javascript:alert(1)",
            "moz-extension://00000000-0000-4000-8000-000000000000/popup.html",
            "//example.com/popup.html",
            "../popup.html",
            "popup/../../popup.html",
            "popup/%2e%2e/popup.html",
            "popup/.%2E/popup.html",
            "popup\\index.html",
            "popup.html?a\\b",
            "popup\0.html",
            ".\t./popup.html",
            "popup/.\n./../popup.html",
            "popup.html\r",
            "popup\u{7f}.html",
            " popup.html",
            "popup.html ",
            "popup.html /.",
            "/",
            "./",
        ] {
            assert!(
                matches!(popup_url_path_of(path), Err(PopupError::InvalidPath(_))),
                "{path:?}"
            );
        }
    }
}
