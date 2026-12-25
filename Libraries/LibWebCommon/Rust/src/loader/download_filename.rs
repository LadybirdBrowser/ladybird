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
    let dotted_extension = if dotted_extension == b"." {
        b""
    } else {
        dotted_extension
    };
    let number = format!(" ({index})");

    // NB: The number always fits. The extension is shortened if the number leaves too little room for it, and the title
    //     takes what remains.
    let room = MAXIMUM_FILENAME_LENGTH - number.len();
    let dotted_extension = truncate_filename(dotted_extension, room);
    let title = truncate_filename(title, room - dotted_extension.len());
    [title, number.as_bytes(), dotted_extension].concat()
}

/// The last part of the path, after "." and ".." are resolved. That is "/" for the root, and "." or ".." for a path that
/// ends outside of what it names.
fn basename(path: &[u8]) -> &[u8] {
    let is_separator = |byte: &u8| *byte == b'/' || (cfg!(windows) && *byte == b'\\');
    let is_absolute = !cfg!(windows) && path.starts_with(b"/");
    let is_drive = |parts: &[&[u8]]| cfg!(windows) && matches!(parts, [[_, b':', ..]]);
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

/// A name for a file right in a directory, whatever the server or the page wants it to be.
fn sanitize_download_filename(filename: &[u8]) -> Vec<u8> {
    let is_unsafe = |byte| matches!(byte, b'\0' | b'/' | b'\\');
    let bytes = basename(filename).iter();
    let mut filename: Vec<u8> = bytes.map(|&byte| if is_unsafe(byte) { b'_' } else { byte }).collect();
    if matches!(filename[..], [] | [b'.'] | [b'.', b'.']) {
        return b"download".to_vec();
    }
    if filename.len() > MAXIMUM_FILENAME_LENGTH {
        // Preserve the extension when truncating, so the file type is not lost.
        let (title, dotted_extension) = split_extension(&filename);
        filename = if (2..MAXIMUM_FILENAME_LENGTH).contains(&dotted_extension.len()) {
            let title = truncate_filename(title, MAXIMUM_FILENAME_LENGTH - dotted_extension.len());
            [title, dotted_extension].concat()
        } else {
            truncate_filename(&filename, MAXIMUM_FILENAME_LENGTH).to_vec()
        };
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
        let filename = sanitize_download_filename(filename.as_slice());
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_filename(ctx, Span::new(&filename)) };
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
        assert!(name.starts_with(b" (12).xxx"));
    }

    #[test]
    fn sanitized_names_are_right_in_a_directory() {
        for (filename, expected) in [
            ("a.txt", "a.txt"),
            ("/etc/passwd", "passwd"),
            ("../../a.txt", "a.txt"),
            ("a/b/", "b"),
            ("a//b", "b"),
            ("a/b/..", "a"),
            ("a/b/.", "b"),
            ("a/./../b.", "b."),
            ("", "download"),
            (".", "download"),
            ("..", "download"),
            ("a/..", "download"),
            ("../..", "download"),
            ("a/../..", "download"),
            ("...", "..."),
            (".bashrc", ".bashrc"),
            ("nul\0byte", "nul_byte"),
            #[cfg(not(windows))]
            ("/", "_"),
            #[cfg(not(windows))]
            ("//..", "_"),
            #[cfg(not(windows))]
            ("..\\..\\a", ".._.._a"),
            #[cfg(windows)]
            ("..\\..\\a", "a"),
        ] {
            let sanitized = sanitize_download_filename(filename.as_bytes());
            assert_eq!(sanitized, expected.as_bytes(), "{filename:?}");
        }
    }

    #[test]
    fn sanitized_names_fit_and_keep_their_extension() {
        let long = "x".repeat(300);
        let sanitized = |filename: String| String::from_utf8(sanitize_download_filename(filename.as_bytes())).unwrap();
        assert_eq!(sanitized(long.clone()), "x".repeat(255));
        assert_eq!(sanitized(format!("{long}.txt")), format!("{}.txt", "x".repeat(251)));
        assert_eq!(sanitized(format!("{long}.")), "x".repeat(255));
        assert_eq!(sanitized(format!("a.{long}")), format!("a.{}", "x".repeat(253)));
        assert_eq!(
            sanitized(format!("bb.{}", "x".repeat(253))),
            format!("b.{}", "x".repeat(253))
        );
        assert_eq!(sanitized(format!("{}é", "x".repeat(254))), "x".repeat(254));
    }
}
