/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// https://infra.spec.whatwg.org/#normalize-newlines
pub fn normalize_newlines(input: &[u16]) -> ak::Utf16String {
    const CR: u16 = b'\r' as u16;
    const LF: u16 = b'\n' as u16;
    if !input.contains(&CR) {
        return ak::Utf16String::from_utf16(input);
    }
    // To normalize newlines in a string, replace every U+000D CR U+000A LF code point pair with a single U+000A LF code
    // point, and then replace every remaining U+000D CR code point with a U+000A LF code point.
    let mut output = Vec::with_capacity(input.len());
    let mut units = input.iter().copied().peekable();
    while let Some(unit) = units.next() {
        if unit == CR {
            if units.peek() == Some(&LF) {
                units.next();
            }
            output.push(LF);
        } else {
            output.push(unit);
        }
    }
    ak::Utf16String::from_utf16(&output)
}
