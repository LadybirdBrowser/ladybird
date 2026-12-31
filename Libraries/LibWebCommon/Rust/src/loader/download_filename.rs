/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The names that downloaded files get. They are bytes, as the user can pick a name that is not UTF-8.

use std::ffi::c_void;

use ak::Span;

use crate::rust_panic::abort_on_panic;

pub const MAXIMUM_FILENAME_LENGTH: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum System {
    Unix,
    Windows,
}

/// Whether a filename that a page, a server, or an extension gives can't have this character.
pub fn is_illegal_character(character: char) -> bool {
    // NB: Format characters, such as those that change the direction of text, can hide the real extension of a name.
    matches!(character, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        || character.is_control()
        || matches!(
            character,
            '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{FEFF}' | '\u{2028}' | '\u{2029}'
        )
        || ('\u{200B}'..='\u{200F}').contains(&character)
        || ('\u{202A}'..='\u{202E}').contains(&character)
        || ('\u{2060}'..='\u{206F}').contains(&character)
        || ('\u{FFF9}'..='\u{FFFB}').contains(&character)
}

/// Whether the name is one that Windows takes as a device, with any extension.
pub fn is_reserved_device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            // NB: Windows takes the superscript digits as devices too.
            let Some(number) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else {
                return false;
            };
            let mut characters = number.chars();
            matches!(
                (characters.next(), characters.next()),
                (Some('1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
            )
        }
    }
}

fn is_dot_or_space(character: char) -> bool {
    character == '.' || character.is_whitespace()
}

/// The start of the filename, up to the length in bytes. It never ends in the middle of a character.
pub fn truncate_filename(filename: &[u8], maximum_length: usize) -> &[u8] {
    if filename.len() <= maximum_length {
        return filename;
    }
    let is_continuation = |length: usize| filename[length] & 0b1100_0000 == 0b1000_0000;
    let mut length = maximum_length;
    for _ in 0..3 {
        if length == 0 || !is_continuation(length) {
            break;
        }
        length -= 1;
    }
    &filename[..length]
}

/// The filename in two, before its last dot. A dot at the start begins no extension.
fn split_extension(filename: &[u8]) -> (&[u8], &[u8]) {
    match filename.iter().rposition(|&byte| byte == b'.') {
        Some(dot) if dot != 0 => filename.split_at(dot),
        _ => (filename, b""),
    }
}

/// The filename with " (index)" before its extension, shortened to fit the maximum filename length.
pub fn numbered_download_filename(filename: &[u8], index: u64) -> Vec<u8> {
    let (title, dotted_extension) = split_extension(filename);
    let number = format!(" ({index})");

    // NB: The number always fits. The extension is shortened if it leaves no room for the title's first character: The
    //     name would start with a space without one.
    let room = MAXIMUM_FILENAME_LENGTH - number.len();
    let minimum_title = std::str::from_utf8(title).map_or(1, |text| text.ceil_char_boundary(1));
    let dotted_extension = truncate_filename(dotted_extension, room - minimum_title);
    let dotted_extension = match std::str::from_utf8(dotted_extension) {
        Ok(text) => text.trim_end_matches(is_dot_or_space).as_bytes(),
        Err(_) => dotted_extension,
    };
    let title = truncate_filename(title, room - dotted_extension.len());
    [title, number.as_bytes(), dotted_extension].concat()
}

/// The last part of the path, after "." and ".." are resolved. That is "/" for the root, and "." or ".." for a path that
/// ends outside of what it names.
fn basename(path: &[u8], system: System) -> &[u8] {
    let is_separator = |byte: &u8| *byte == b'/' || (system == System::Windows && *byte == b'\\');
    let is_absolute = system == System::Unix && path.starts_with(b"/");
    let is_drive = |parts: &[&[u8]]| system == System::Windows && matches!(parts, [[_, b':', ..]]);
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(is_separator) {
        match (part, parts.last()) {
            (b"" | b".", _) => {}
            (b"..", None) if is_absolute => {}
            (b"..", Some(_)) if is_drive(&parts) => {}
            (b"..", Some(&last)) if last != b".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.pop().unwrap_or(if is_absolute { b"/" } else { b"." })
}

/// Cuts the end of the title, so that the file keeps its type, or the end of the name if its extension is too long.
fn shorten_filename(filename: &mut String) {
    if filename.len() <= MAXIMUM_FILENAME_LENGTH {
        return;
    }
    let (title, extension) = split_extension(filename.as_bytes());
    let room = MAXIMUM_FILENAME_LENGTH.saturating_sub(extension.len());
    let cut = filename.floor_char_boundary(room);
    if cut > 0 {
        filename.replace_range(cut..title.len(), "");
    } else {
        filename.truncate(filename.floor_char_boundary(MAXIMUM_FILENAME_LENGTH));
    }
    filename.truncate(filename.trim_end_matches(is_dot_or_space).len());
}

/// A name for a file right in a directory, whatever the server or the page wants it to be.
fn sanitize_download_filename(filename: &[u8], system: System) -> String {
    let name = String::from_utf8_lossy(basename(filename, system)).replace(is_illegal_character, "_");
    let name = name.trim_matches(is_dot_or_space);
    if name.is_empty() {
        return "download".to_owned();
    }

    let mut filename = name.to_owned();
    shorten_filename(&mut filename);
    if system == System::Windows && is_reserved_device_name(&filename) {
        filename.insert(0, '_');
        shorten_filename(&mut filename);
    }
    filename
}

/// Hands `on_filename` a name for a file right in a directory, which is made of the UTF-8 filename and is UTF-8 too.
///
/// # Safety
///
/// `on_filename` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn loader_sanitize_download_filename(
    filename: Span<'_, u8>,
    ctx: *mut c_void,
    on_filename: unsafe extern "C" fn(ctx: *mut c_void, filename: Span<'_, u8>),
) {
    abort_on_panic(|| {
        let system = if cfg!(windows) { System::Windows } else { System::Unix };
        let filename = sanitize_download_filename(filename.as_slice(), system);
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_filename(ctx, Span::new(filename.as_bytes())) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cut_between_characters() {
        assert_eq!(truncate_filename(b"abc", 3), b"abc");
        assert_eq!(truncate_filename(b"abc", 2), b"ab");
        assert_eq!(truncate_filename("aé".as_bytes(), 2), b"a");
        assert_eq!(truncate_filename("a😀".as_bytes(), 4), b"a");
        assert_eq!(truncate_filename("é".as_bytes(), 0), b"");
        // NB: Bytes that are no text are cut anywhere rather than all dropped.
        assert_eq!(truncate_filename(&[0x80; 8], 6), [0x80; 3]);
    }

    #[test]
    fn a_number_goes_before_the_extension() {
        for (filename, expected) in [
            ("a.txt", "a (1).txt"),
            ("a.tar.gz", "a.tar (1).gz"),
            ("a", "a (1)"),
            (".profile", ".profile (1)"),
            ("a.", "a (1)"),
        ] {
            assert_eq!(numbered_download_filename(filename.as_bytes(), 1), expected.as_bytes());
        }
        assert_eq!(
            numbered_download_filename(b"a.txt", u64::MAX),
            b"a (18446744073709551615).txt"
        );
    }

    #[test]
    fn a_numbered_name_fits() {
        let long = "x".repeat(300);
        let name = numbered_download_filename(format!("{long}.txt").as_bytes(), 12);
        assert_eq!(name.len(), MAXIMUM_FILENAME_LENGTH);
        assert!(name.ends_with(b"x (12).txt"));

        let name = numbered_download_filename(format!("a.{long}").as_bytes(), 12);
        assert_eq!(name.len(), MAXIMUM_FILENAME_LENGTH);
        assert!(name.starts_with(b"a (12).xxx"));
    }

    const SYSTEMS: [System; 2] = [System::Unix, System::Windows];

    fn check(system: System, suggestion: &str, expected: &str) {
        let name = sanitize_download_filename(suggestion.as_bytes(), system);
        assert_eq!(name, expected, "{system:?}: {suggestion:?}");
        assert_eq!(sanitize_download_filename(name.as_bytes(), system), name);
        assert!(name.len() <= MAXIMUM_FILENAME_LENGTH);
    }

    #[test]
    fn sanitized_names_are_right_in_a_directory() {
        for system in SYSTEMS {
            for (filename, expected) in [
                ("a.txt", "a.txt"),
                ("/etc/passwd", "passwd"),
                ("../../a.txt", "a.txt"),
                ("a/b.txt", "b.txt"),
                ("a/b/", "b"),
                ("a//b", "b"),
                ("a/b/..", "a"),
                ("a/b/.", "b"),
                ("a/./../b.", "b"),
                ("a/..", "download"),
                ("../..", "download"),
                ("a/../..", "download"),
            ] {
                check(system, filename, expected);
            }
        }
        for path in ["/", "//.."] {
            check(System::Unix, path, "_");
            check(System::Windows, path, "download");
        }
        check(System::Unix, r"..\..\a", "_.._a");
        check(System::Windows, r"..\..\a", "a");
        check(System::Windows, r"C:\..\a:b.txt", "a_b.txt");
    }

    #[test]
    fn illegal_characters_are_replaced_in_suggested_names() {
        for system in SYSTEMS {
            for character in ":*?\"<>|"
                .chars()
                .chain('\0'..='\x1f')
                .chain('\x7f'..='\u{9f}')
                .chain("\u{ad}\u{61c}\u{180e}\u{feff}\u{2028}\u{2029}".chars())
                .chain('\u{200b}'..='\u{200f}')
                .chain('\u{202a}'..='\u{202e}')
                .chain('\u{2060}'..='\u{206f}')
                .chain('\u{fff9}'..='\u{fffb}')
            {
                check(system, &format!("a{character}b.txt"), "a_b.txt");
            }
            check(system, "\u{200b}\u{202e}", "__");
            check(system, "\tfile\n", "_file_");
            for name in ["a%3Ab.txt", "a~b.txt", "100%.txt"] {
                check(system, name, name);
            }
        }
    }

    #[test]
    fn dots_and_spaces_are_trimmed_at_both_ends() {
        for system in SYSTEMS {
            for name in ["x.", "x ", "x.. ", " .x. .", "\u{a0}x\u{3000}"] {
                check(system, name, "x");
            }
            for name in [".x.txt", " x.txt"] {
                check(system, name, "x.txt");
            }
            check(system, ".bashrc", "bashrc");
            for name in ["", ".", "..", "...", " ", " . . "] {
                check(system, name, "download");
            }
        }
    }

    #[test]
    fn only_windows_device_names_get_a_prefix() {
        for name in [
            "CON",
            "nul.txt",
            "COM1.tar.gz",
            "con .txt",
            "pRn",
            "Aux",
            "CONIN$",
            "conout$",
            "LpT9",
            "cOm\u{b9}",
            "COM\u{b2}.txt",
            "lpt\u{b3}.tar.gz",
        ] {
            check(System::Unix, name, name);
            check(System::Windows, name, &format!("_{name}"));
        }
        check(System::Windows, ".con. ", "_con");
        for system in SYSTEMS {
            for name in ["COM0", "COM10", "LPT", "CONtext", "a.nul"] {
                check(system, name, name);
            }
        }
    }

    #[test]
    fn sanitized_names_fit_and_keep_their_extension() {
        let long = "x".repeat(300);
        for system in SYSTEMS {
            check(system, &long, &"x".repeat(255));
            check(system, &format!("{long}.txt"), &format!("{}.txt", "x".repeat(251)));
            check(system, &format!("{long}."), &"x".repeat(255));
            check(system, &format!("a.{long}"), &format!("a.{}", "x".repeat(253)));
            check(
                system,
                &format!("bb.{}", "x".repeat(253)),
                &format!("b.{}", "x".repeat(253)),
            );
            check(system, &format!("{}\u{e9}", "x".repeat(254)), &"x".repeat(254));
            check(
                system,
                &format!("\u{1f600}.{long}"),
                &format!("\u{1f600}.{}", "x".repeat(250)),
            );
        }
    }

    #[test]
    fn shortening_does_not_expose_bad_endings_or_devices() {
        for system in SYSTEMS {
            let title = "x".repeat(254);
            check(system, &format!("{title} end"), &title);
            check(system, &format!("{title}.{}", "x".repeat(300)), &title);
        }
        let extension = "x".repeat(251);
        check(
            System::Unix,
            &format!("CONtents.{extension}"),
            &format!("CON.{extension}"),
        );
        check(
            System::Windows,
            &format!("CONtents.{extension}"),
            &format!("_CO.{extension}"),
        );
        let middle = "x".repeat(247);
        check(
            System::Windows,
            &format!("nul.{middle}.txt"),
            &format!("_nul.{}.txt", "x".repeat(246)),
        );
    }

    #[test]
    fn numbering_keeps_a_clean_name() {
        for system in SYSTEMS {
            for (suggestion, expected) in [
                (" .a:b.txt.. ", "a_b (1).txt"),
                ("...", "download (1)"),
                ("x.. ", "x (1)"),
            ] {
                let name = sanitize_download_filename(suggestion.as_bytes(), system);
                assert_eq!(numbered_download_filename(name.as_bytes(), 1), expected.as_bytes());
            }
            let extension = "x".repeat(245);
            let name = sanitize_download_filename(format!("\u{1f600}.{extension} more").as_bytes(), system);
            let numbered = numbered_download_filename(name.as_bytes(), 1);
            assert_eq!(numbered, format!("\u{1f600} (1).{extension}").as_bytes());
        }
    }
}
