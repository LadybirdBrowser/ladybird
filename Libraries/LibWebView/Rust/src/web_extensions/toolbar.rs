/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the toolbar button of an extension shows: its title and its icon.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/action

use super::manifest::{BrowserAction, Icon, Manifest};
use super::ui_text;

/// The size in pixels of the icon that the toolbar shows, at twice the size of a toolbar icon, for screens with two
/// device pixels to a CSS pixel.
pub const TOOLBAR_ICON_SIZE: u32 = 32;

/// The title of the toolbar button, which the button shows as its tooltip: the action's default_title, or else the
/// name of the extension.
pub fn action_title(action: &BrowserAction, display_name: &str) -> String {
    let title = action
        .default_title
        .as_deref()
        .map(|title| ui_text::sanitize_ui_text(title, ui_text::MAX_TITLE_LENGTH))
        .unwrap_or_default();
    if title.is_empty() {
        display_name.to_owned()
    } else {
        title
    }
}

// The icon of the sizes that is the smallest one at least as large as the size, or else the largest one.
fn icon_of_sizes(sizes: &[(u32, String)], size: u32) -> Option<&str> {
    sizes
        .iter()
        .filter(|(icon_size, _)| *icon_size >= size)
        .min_by_key(|(icon_size, _)| *icon_size)
        .or_else(|| sizes.iter().max_by_key(|(icon_size, _)| *icon_size))
        .map(|(_, path)| path.as_str())
}

/// The path in the extension, as the manifest has it, of the icon that the toolbar button shows at the size: one of the
/// action's theme_icons or its default_icon, or else the icon of the extension.
pub fn action_icon_path(manifest: &Manifest, size: u32, dark_theme: bool) -> Option<&str> {
    let action = manifest.browser_action.as_ref();
    let default_icon = action.and_then(|action| action.default_icon.as_ref());
    let Some(action) = action.filter(|action| !action.theme_icons.is_empty()) else {
        return icon_path(manifest, default_icon, size);
    };

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/action#theme_icons
    // "light" and "dark" are the colors of the toolbar text.
    let themed = action.theme_icons.iter().rev().map(|icon| {
        let path = if dark_theme { &icon.light } else { &icon.dark };
        (icon.size, path.as_str())
    });
    let sizes = match default_icon {
        Some(Icon::Sizes(sizes)) => sizes.as_slice(),
        Some(Icon::Any(_)) => &[],
        None => manifest.icons.as_slice(),
    };
    // A single path competes with the sized icons as a 19px icon.
    let single = match default_icon {
        Some(Icon::Any(path)) => Some((19, path.as_str())),
        _ => None,
    };
    themed
        .chain(single)
        .chain(sizes.iter().map(|(size, path)| (*size, path.as_str())))
        .filter(|(_, path)| !path.is_empty())
        .min_by_key(|&(candidate, _)| {
            if candidate == size {
                (0, 0)
            } else if Some(candidate) == size.checked_mul(2) {
                (1, 0)
            } else if candidate > size {
                (2, candidate)
            } else {
                (3, size - candidate)
            }
        })
        .map(|(_, path)| path)
        .or_else(|| icon_path(manifest, default_icon, size))
}

pub fn page_action_icon_path(manifest: &Manifest, size: u32) -> Option<&str> {
    let action = manifest.page_action.as_ref()?;
    icon_path(manifest, action.default_icon.as_ref(), size)
}

pub fn sidebar_icon_path(manifest: &Manifest, size: u32) -> Option<&str> {
    let icon = manifest
        .sidebar_action
        .as_ref()
        .and_then(|sidebar| sidebar.default_icon.as_ref());
    icon_path(manifest, icon, size)
}

fn icon_path<'a>(manifest: &'a Manifest, icon: Option<&'a Icon>, size: u32) -> Option<&'a str> {
    let path = match icon {
        Some(Icon::Any(path)) => Some(path.as_str()),
        Some(Icon::Sizes(sizes)) => icon_of_sizes(sizes, size),
        None => None,
    };
    path.filter(|path| !path.is_empty())
        .or_else(|| icon_of_sizes(&manifest.icons, size))
        .filter(|path| !path.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn manifest(value: Value) -> Manifest {
        let Value::Object(mut object) = value else {
            panic!("Expected an object");
        };
        object.insert("manifest_version".to_owned(), json!(2));
        object.insert("name".to_owned(), json!("Toolbar"));
        object.insert("version".to_owned(), json!("1.0"));
        Manifest::from_json(&object).unwrap()
    }

    #[test]
    fn title_is_the_default_title_or_the_name() {
        let with_title = manifest(json!({ "browser_action": { "default_title": "  Block\nads  " } }));
        assert_eq!(
            action_title(with_title.browser_action.as_ref().unwrap(), "Name"),
            "Block ads"
        );
        let without_title = manifest(json!({ "browser_action": {} }));
        assert_eq!(
            action_title(without_title.browser_action.as_ref().unwrap(), "Name"),
            "Name"
        );
        let blank_title = manifest(json!({ "browser_action": { "default_title": "\u{200B} " } }));
        assert_eq!(
            action_title(blank_title.browser_action.as_ref().unwrap(), "Name"),
            "Name"
        );
        let long_title = manifest(json!({ "browser_action": { "default_title": "a".repeat(1000) } }));
        assert_eq!(
            action_title(long_title.browser_action.as_ref().unwrap(), "Name")
                .chars()
                .count(),
            ui_text::MAX_TITLE_LENGTH
        );
    }

    #[test]
    fn side_panel_uses_the_extension_icon_unless_the_sidebar_has_its_own() {
        let panel = manifest(json!({
            "side_panel": { "default_path": "panel.html" },
            "icons": { "48": "extension.png" }
        }));
        assert_eq!(sidebar_icon_path(&panel, 32), Some("extension.png"));
        let both = manifest(json!({
            "side_panel": { "default_path": "panel.html" },
            "sidebar_action": { "default_panel": "panel.html", "default_icon": "sidebar.png" },
            "icons": { "48": "extension.png" }
        }));
        assert_eq!(sidebar_icon_path(&both, 32), Some("sidebar.png"));
    }

    #[test]
    fn icon_is_the_smallest_that_is_large_enough() {
        let sizes = manifest(json!({
            "browser_action": { "default_icon": { "16": "16.png", "38": "38.png", "64": "64.png" } }
        }));
        assert_eq!(action_icon_path(&sizes, 32, false), Some("38.png"));
        assert_eq!(action_icon_path(&sizes, 16, false), Some("16.png"));
        assert_eq!(action_icon_path(&sizes, 128, false), Some("64.png"));
        let any = manifest(json!({ "browser_action": { "default_icon": "icon.svg" } }));
        assert_eq!(action_icon_path(&any, 32, false), Some("icon.svg"));
    }

    #[test]
    fn theme_icons_replace_only_the_matching_sizes() {
        let action = manifest(json!({
            "browser_action": {
                "default_icon": {"16": "small.png", "32": "large.png"},
                "theme_icons": [{"size": 16, "light": "sun.svg", "dark": "moon.svg"}]
            }
        }));
        assert_eq!(action_icon_path(&action, 16, false), Some("moon.svg"));
        assert_eq!(action_icon_path(&action, 16, true), Some("sun.svg"));
        assert_eq!(action_icon_path(&action, 32, true), Some("large.png"));
        assert_eq!(action_icon_path(&action, 32, false), Some("large.png"));
        let only = manifest(json!({
            "browser_action": {"theme_icons": [{"size": 48, "light": "bright.svg", "dark": "dim.svg"}]}
        }));
        assert_eq!(action_icon_path(&only, 32, false), Some("dim.svg"));
    }

    #[test]
    fn icon_falls_back_to_the_icon_of_the_extension() {
        let fallback = manifest(json!({
            "browser_action": {},
            "icons": { "48": "48.png", "96": "96.png" }
        }));
        assert_eq!(action_icon_path(&fallback, 32, false), Some("48.png"));
        let none = manifest(json!({ "browser_action": {} }));
        assert_eq!(action_icon_path(&none, 32, false), None);
        let empty = manifest(json!({ "browser_action": { "default_icon": "" } }));
        assert_eq!(action_icon_path(&empty, 32, false), None);
        let empty_with_icons = manifest(json!({
            "browser_action": { "default_icon": "" },
            "icons": { "48": "48.png" }
        }));
        assert_eq!(action_icon_path(&empty_with_icons, 32, false), Some("48.png"));
        let empty_theme_icon = manifest(json!({
            "browser_action": { "default_icon": "", "theme_icons": [{"size": 16, "light": "sun.svg", "dark": ""}] },
            "icons": { "48": "48.png" }
        }));
        assert_eq!(action_icon_path(&empty_theme_icon, 32, false), Some("48.png"));
        assert_eq!(action_icon_path(&empty_theme_icon, 32, true), Some("sun.svg"));
    }
}
