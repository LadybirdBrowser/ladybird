/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Text of an extension that the browser shows in its own UI, such as names, titles, menu items and notifications.
//!
//! An extension chooses this text, so it must not be able to make it look like the browser's: it is shown on one
//! line, without characters that change the direction of the text around it, and no longer than its place allows.

/// The most characters of an extension's name that the browser shows.
pub const MAX_NAME_LENGTH: usize = 75;
/// The most characters of a title, such as that of a browser action or a menu item, or of a notification.
pub const MAX_TITLE_LENGTH: usize = 255;
/// The most characters of a badge.
pub const MAX_BADGE_LENGTH: usize = 8;
/// The most characters of a longer text, such as a description or the message of a notification.
pub const MAX_TEXT_LENGTH: usize = 1024;

/// Whether the character is a default-ignorable format character, which shows nothing. Those that change the direction
/// of the text around it would let an extension's text rearrange the browser's text next to it, and the others would
/// let it hide in a name that looks empty or like another. The zero width joiner and non-joiner stay, as scripts such
/// as Persian and emoji sequences need them.
fn is_invisible_format_character(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// The text as the browser shows it: control and invisible format characters are dropped, each run of
/// whitespace, line breaks included, becomes a single space, and text of more than `max_length` characters is cut
/// short to that many with an ellipsis.
pub fn sanitize_ui_text(text: &str, max_length: usize) -> String {
    let mut result = String::with_capacity(text.len().min(max_length * 4));
    let mut length = 0;
    let mut pending_space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            pending_space = length > 0;
            continue;
        }
        if character.is_control() || is_invisible_format_character(character) {
            continue;
        }
        let needed = usize::from(pending_space) + 1;
        if length + needed > max_length {
            // NB: The ellipsis takes the place of the last character that fits.
            let mut kept: String = result.chars().take(max_length.saturating_sub(1)).collect();
            kept.truncate(kept.trim_end().len());
            kept.push('…');
            return kept;
        }
        if pending_space {
            result.push(' ');
            pending_space = false;
        }
        result.push(character);
        length += needed;
    }
    result
}

/// Whether the character is default-ignorable, as Unicode's Default_Ignorable_Code_Point property has it, which shows
/// nothing, or nothing of its own. This is every invisible format character, the joiners, variation selectors and
/// Hangul fillers included.
fn is_default_ignorable(character: char) -> bool {
    is_invisible_format_character(character)
        || matches!(
            character,
            '\u{034F}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFF8}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// The text as the browser shows it in full, as for what an extension asks for: control, default-ignorable and
/// whitespace characters other than the space show as escapes, as "\u{200b}", and so does the backslash, as "\\", so
/// that two texts that differ never look the same.
pub fn escape_ui_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for character in text.chars() {
        if character == '\\' {
            result.push_str("\\\\");
        } else if character == ' '
            || !(character.is_whitespace() || character.is_control() || is_default_ignorable(character))
        {
            result.push(character);
        } else {
            result.push_str(&format!("\\u{{{:x}}}", u32::from(character)));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_shown_on_one_line() {
        assert_eq!(
            sanitize_ui_text("  Name\n\twith \r\n breaks  ", 100),
            "Name with breaks"
        );
        assert_eq!(
            sanitize_ui_text("bell\u{7}and\u{9F}next\u{85}line", 100),
            "bellandnext line"
        );
        assert_eq!(sanitize_ui_text("", 100), "");
        assert_eq!(sanitize_ui_text(" \n ", 100), "");
    }

    #[test]
    fn bidirectional_formatting_is_dropped() {
        assert_eq!(sanitize_ui_text("abc\u{202E}fdp.exe", 100), "abcfdp.exe");
        assert_eq!(sanitize_ui_text("\u{2067}x\u{2069}\u{200F}\u{061C}", 100), "x");
        assert_eq!(sanitize_ui_text("a\u{200B}b\u{FEFF}c\u{00AD}d\u{2060}", 100), "abcd");
        assert_eq!(
            sanitize_ui_text("\u{1F469}\u{200D}\u{1F4BB}", 100),
            "\u{1F469}\u{200D}\u{1F4BB}"
        );
        // Right-to-left text itself stays.
        assert_eq!(sanitize_ui_text("שלום", 100), "שלום");
    }

    #[test]
    fn long_text_is_cut_short() {
        assert_eq!(sanitize_ui_text("abcdef", 6), "abcdef");
        assert_eq!(sanitize_ui_text("abcdefg", 6), "abcde…");
        assert_eq!(sanitize_ui_text("ab cd", 4), "ab…");
        assert_eq!(sanitize_ui_text(&"é".repeat(10), 4), "ééé…");
    }

    #[test]
    fn escaped_text_shows_what_is_not_visible() {
        assert_eq!(escape_ui_text("https://a b/*"), "https://a b/*");
        assert_eq!(escape_ui_text("a\u{200B}b\tc\u{1}"), "a\\u{200b}b\\u{9}c\\u{1}");
        // The joiners, bidirectional controls and other default-ignorable characters show too.
        assert_eq!(
            escape_ui_text("exa\u{200C}m\u{200D}p\u{202E}l\u{2066}e\u{FE0F}.\u{3164}c\u{E0100}om"),
            "exa\\u{200c}m\\u{200d}p\\u{202e}l\\u{2066}e\\u{fe0f}.\\u{3164}c\\u{e0100}om"
        );
        // A backslash shows as an escape too, so that text that looks like an escape is told apart from one.
        assert_eq!(escape_ui_text("\\u{200b}"), "\\\\u{200b}");
        assert_ne!(escape_ui_text("\\u{200b}"), escape_ui_text("\u{200B}"));
    }
}
