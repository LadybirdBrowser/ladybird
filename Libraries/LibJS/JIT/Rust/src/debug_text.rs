/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text of a debug dump or of an error that a verifier found, with its bytes in a zone.

use core::fmt;
use core::ops::Deref;

use ak::Zone;
use ak::ZoneVec;

/// Text for a person to read: a debug dump, or what a verifier found. It grows in a zone (see `ak::Zone`), so it makes
/// no block of the heap.
///
/// NB: This is not a string of the engine, and no string of a script is kept in one. It is UTF-8 because its text
///     comes from the formatting of Rust (`write!`, `Display`, `Debug`), which gives UTF-8, and goes to the terminal.
///
/// `write!` and `writeln!` add formatted text to it and give no result to check, because adding to it cannot fail:
///
/// ```ignore
/// let mut text = DebugText::new_in(&zone);
/// write!(text, "v{} = {}", 1, "Add");
/// ```
pub struct DebugText<'zone> {
    // NB: The bytes are UTF-8 at all times: text goes in as whole `str`s and `char`s.
    bytes: ZoneVec<'zone, u8>,
}

impl<'zone> DebugText<'zone> {
    /// A text with no characters, which takes no memory of the zone before it gets one.
    pub fn new_in(zone: &'zone Zone) -> Self {
        Self {
            bytes: ZoneVec::new_in(zone),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: The bytes are UTF-8 (see the field).
        unsafe { core::str::from_utf8_unchecked(&self.bytes) }
    }

    pub fn push(&mut self, character: char) {
        self.push_str(character.encode_utf8(&mut [0; 4]));
    }

    pub fn push_str(&mut self, text: &str) {
        self.bytes.extend_from_slice(text.as_bytes());
    }

    /// Adds formatted text. This is what `write!` and `writeln!` call.
    pub fn write_fmt(&mut self, arguments: fmt::Arguments<'_>) {
        // NB: `write_str()` does not fail, so this fails only if a `Display` or `Debug` implementation reports an
        //     error of its own, which is a bug of that implementation, as it is for `format!`.
        fmt::Write::write_fmt(self, arguments).expect("a formatting trait implementation returned an error");
    }
}

impl fmt::Write for DebugText<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push_str(text);
        Ok(())
    }

    fn write_char(&mut self, character: char) -> fmt::Result {
        self.push(character);
        Ok(())
    }
}

impl Deref for DebugText<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DebugText<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), formatter)
    }
}

impl fmt::Debug for DebugText<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_grows_by_characters_strings_and_formatted_values() {
        let zone = Zone::new(1 << 20, c"test");
        let mut text = DebugText::new_in(&zone);
        assert!(text.is_empty());
        assert_eq!(zone.used(), 0);
        text.push('v');
        text.push_str("1 = ");
        let name = "Add";
        write!(text, "{name} ({:>4}, {:#x})", 7, 255);
        writeln!(text);
        assert_eq!(text.as_str(), "v1 = Add (   7, 0xff)\n");
        assert_eq!(text.len(), 22);
        assert_eq!(text.lines().next(), Some("v1 = Add (   7, 0xff)"));
        assert_eq!(
            format!("{text}{text:?}"),
            "v1 = Add (   7, 0xff)\n\"v1 = Add (   7, 0xff)\\n\""
        );
    }

    #[test]
    fn text_keeps_its_bytes_when_it_moves_in_the_zone() {
        let zone = Zone::new(1 << 20, c"test");
        let mut text = DebugText::new_in(&zone);
        text.push_str("abcd");
        // NB: Something else is now the last thing that the zone gave out, so the text must move to grow.
        let other = zone.alloc(7u64);
        for index in 0..100 {
            write!(text, "{index},");
        }
        assert_eq!(*other, 7);
        assert!(text.starts_with("abcd0,1,2,"));
        assert!(text.ends_with(",98,99,"));
        assert_eq!(text.len(), 4 + 2 * 10 + 3 * 90);
    }
}
