/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::{Utf16String, Utf16StringUnits};
use chardetng::EncodingDetector;
use chardetng::Iso2022JpDetection;
use chardetng::Utf8Detection;
use encoding_rs::Encoding;
use libweb_html_tokenizer::meta_charset_scanner::UNCONDITIONAL_SCAN_LENGTH;

use crate::encoding_declaration_prescan::{EncodingDeclarationPrescan, EncodingDeclarationScanResult};

/// Attempts to detect the character encoding of a byte stream using frequency analysis, and gives the name of the
/// encoding it detects (e.g. `"windows-1252"`, `"Shift_JIS"`).
///
/// This implements step 8 of the WHATWG encoding sniffing algorithm:
/// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
///
/// `tld` is None, or the rightmost DNS label of the resource's host, with no dots, no uppercase, and only ASCII
/// characters, as chardetng requires and the caller must check.
pub fn detect_encoding(input: &[u8], tld: Option<&[u8]>, allow_utf8: bool) -> &'static str {
    // Web browsers must use `Iso2022JpDetection::Deny` and `Utf8Detection::Deny` to
    // prevent charset confusion attacks. See the chardetng documentation for details.
    // Japanese pages using ISO-2022-JP will have declared it in a <meta> tag, which
    // is detected in step 5 (prescan) before this step is reached.
    // We always call `guess()` even for pure-ASCII input because chardetng still
    // tracks ESC sequences (ISO-2022-JP uses 7-bit escapes) and returns the
    // correct locale-based fallback (windows-1252 for generic TLD) with
    // `Utf8Detection::Deny` when no distinctive non-ASCII encoding evidence is found.
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    // Pass last=false because the caller may only be providing a sniff-bytes prefix
    // of a longer stream. chardetng docs: "If you want to perform detection on just
    // the prefix of a longer stream, do not pass last=true."
    detector.feed(input, false);

    let utf8_detection = if allow_utf8 {
        Utf8Detection::Allow
    } else {
        Utf8Detection::Deny
    };
    detector.guess(tld, utf8_detection).name()
}

pub fn standardized_encoding(label: &[u8]) -> Option<&'static str> {
    Encoding::for_label(label).map(Encoding::name)
}

/// https://encoding.spec.whatwg.org/#concept-encoding-get
pub(crate) fn get_an_encoding(label: Utf16StringUnits<'_>) -> Option<&'static str> {
    match label {
        Utf16StringUnits::Ascii(bytes) => standardized_encoding(bytes),
        Utf16StringUnits::Latin1(bytes) if bytes.is_ascii() => standardized_encoding(bytes),
        Utf16StringUnits::Latin1(_) => None,
        Utf16StringUnits::Utf16(units) => {
            let bytes: Option<Vec<u8>> = units
                .iter()
                .map(|&unit| u8::try_from(unit).ok().filter(u8::is_ascii))
                .collect();
            standardized_encoding(&bytes?)
        }
    }
}

fn is_ascii_whitespace(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().position(|&byte| byte == needle)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// https://drafts.csswg.org/css-syntax/#css-decode-bytes
///
/// `environment_encoding` is the name of an encoding, and `mime_type_charset` a label.
pub(crate) fn css_decode_bytes(
    environment_encoding: Option<&'static str>,
    mime_type_charset: Option<&[u8]>,
    stylesheet: &[u8],
) -> Utf16String {
    // 1. Determine the fallback encoding of stylesheet, and let fallback be the result.
    let fallback = determine_the_fallback_encoding(environment_encoding, mime_type_charset, stylesheet);

    // 2. Decode stylesheet’s stream of bytes with fallback encoding fallback, and return the result.
    let fallback = Encoding::for_label(fallback.as_bytes()).expect("the name of an encoding is a label of it");
    let (decoded, _, _) = fallback.decode(stylesheet);
    Utf16String::from_utf8(&decoded)
}

/// https://drafts.csswg.org/css-syntax/#determine-the-fallback-encoding
fn determine_the_fallback_encoding(
    environment_encoding: Option<&'static str>,
    mime_type_charset: Option<&[u8]>,
    stylesheet: &[u8],
) -> &'static str {
    // 1. If HTTP or equivalent protocol provides an encoding label (e.g. via the charset parameter of the Content-Type
    //    header) for the stylesheet, get an encoding from encoding label. If that does not return failure, return it.
    if let Some(encoding) = mime_type_charset.and_then(standardized_encoding) {
        return encoding;
    }

    // 2. Otherwise, check stylesheet’s byte stream. If the first 1024 bytes of the stream begin with the hex sequence
    // 40 63 68 61 72 73 65 74 20 22 XX* 22 3B
    // where each XX byte is a value between 0x16 and 0x21 inclusive or a value between 0x23 and 0x7F inclusive,
    // then get an encoding from a string formed out of the sequence of XX bytes, interpreted as ASCII.
    let byte_stream_encoding = stylesheet[..stylesheet.len().min(1024)]
        .strip_prefix(b"@charset \"")
        .and_then(|rest| Some(&rest[..find_bytes(rest, b"\";")?]))
        .filter(|label| label.iter().all(|byte| matches!(byte, 0x01..=0x21 | 0x23..=0x7F)))
        .and_then(standardized_encoding);
    // If the return value was utf-16be or utf-16le, return utf-8; if it was anything else except failure, return it.
    match byte_stream_encoding {
        Some("UTF-16BE" | "UTF-16LE") => "UTF-8",
        Some(encoding) => encoding,
        // 3. Otherwise, if an environment encoding is provided by the referring document, return it.
        // 4. Otherwise, return utf-8.
        None => environment_encoding.unwrap_or("UTF-8"),
    }
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#algorithm-for-extracting-a-character-encoding-from-a-meta-element
pub fn extract_character_encoding_from_meta_element(string: &[u8]) -> Option<&'static str> {
    // Checking for "charset" is case insensitive, as is getting an encoding.
    // NB: So the search for "charset" ignores ASCII case, and the label is passed on as it is.
    let mut position = 0;
    loop {
        let charset_index = string[position..]
            .windows(7)
            .position(|window| window.eq_ignore_ascii_case(b"charset"))?;

        // 7 is the length of "charset".
        position += charset_index + 7;

        while position < string.len() && is_ascii_whitespace(string[position]) {
            position += 1;
        }

        if string.get(position) != Some(&b'=') {
            continue;
        }

        break;
    }

    // Ignore the '='.
    position += 1;

    while position < string.len() && is_ascii_whitespace(string[position]) {
        position += 1;
    }

    let remaining = &string[position..];
    let &first = remaining.first()?;

    if first == b'"' || first == b'\'' {
        let remaining = &remaining[1..];
        let matching_quote = find_byte(remaining, first)?;
        return standardized_encoding(&remaining[..matching_quote]);
    }

    let end = remaining
        .iter()
        .position(|&byte| is_ascii_whitespace(byte) || byte == b';')
        .unwrap_or(remaining.len());
    standardized_encoding(&remaining[..end])
}

// https://html.spec.whatwg.org/multipage/parsing.html#concept-get-xml-encoding-when-sniffing
pub fn get_an_xml_encoding(input: &[u8]) -> Option<&'static str> {
    // 1. Let encodingPosition be a pointer to the start of the stream.
    let mut encoding_position = 0;

    // 2. If encodingPosition does not point to the start of a byte sequence 0x3C, 0x3F, 0x78, 0x6D, 0x6C (`<?xml`),
    //    then return failure.
    if !input.starts_with(b"<?xml") {
        return None;
    }

    // 3. Let xmlDeclarationEnd be a pointer to the next byte in the input byte stream which is 0x3E (>). If there is no
    //    such byte, then return failure.
    let xml_declaration_end = find_byte(input, b'>')?;

    // 4. Set encodingPosition to the position of the first occurrence of the subsequence of bytes 0x65, 0x6E, 0x63,
    //    0x6F, 0x64, 0x69, 0x6E, 0x67 (`encoding`) at or after the current encodingPosition and before
    //    xmlDeclarationEnd. If there is no such sequence, then return failure.
    encoding_position += find_bytes(&input[encoding_position..xml_declaration_end], b"encoding")?;

    // 5. Advance encodingPosition past the 0x67 (g) byte.
    encoding_position += b"encoding".len();

    // NB: The remaining steps read the byte at encodingPosition. Running out of bytes means the declaration is
    //     incomplete, so there is no encoding to be found.
    let skip_control_characters_and_spaces = |encoding_position: &mut usize| {
        while *encoding_position < input.len() && input[*encoding_position] <= 0x20 {
            *encoding_position += 1;
        }
        *encoding_position < input.len()
    };

    // 6. While the byte at encodingPosition is less than or equal to 0x20 (i.e., it is either an ASCII space or control
    //    character), advance encodingPosition to the next byte.
    if !skip_control_characters_and_spaces(&mut encoding_position) {
        return None;
    }

    // 7. If the byte at encodingPosition is not 0x3D (=), then return failure.
    if input[encoding_position] != b'=' {
        return None;
    }

    // 8. Advance encodingPosition to the next byte.
    encoding_position += 1;

    // 9. While the byte at encodingPosition is less than or equal to 0x20 (i.e., it is either an ASCII space or control
    //    character), advance encodingPosition to the next byte.
    if !skip_control_characters_and_spaces(&mut encoding_position) {
        return None;
    }

    // 10. Let quoteMark be the byte at encodingPosition.
    let quote_mark = input[encoding_position];

    // 11. If quoteMark is not either 0x22 (") or 0x27 ('), then return failure.
    if quote_mark != b'"' && quote_mark != b'\'' {
        return None;
    }

    // 12. Advance encodingPosition to the next byte.
    encoding_position += 1;

    // 13. Let encodingEndPosition be the position of the next occurrence of quoteMark at or after encodingPosition. If
    //     quoteMark does not occur again, then return failure.
    let remainder = &input[encoding_position..];
    let encoding_end_index = find_byte(remainder, quote_mark)?;

    // 14. Let potentialEncoding be the sequence of the bytes between encodingPosition (inclusive) and
    //     encodingEndPosition (exclusive).
    let potential_encoding = &remainder[..encoding_end_index];

    // 15. If potentialEncoding contains one or more bytes whose byte value is 0x20 or below, then return failure.
    if potential_encoding.iter().any(|&byte| byte <= 0x20) {
        return None;
    }

    // 16. Let encoding be the result of getting an encoding given potentialEncoding isomorphic decoded.
    let encoding = standardized_encoding(potential_encoding)?;

    // 17. If the encoding is UTF-16BE/LE, then change it to UTF-8.
    if encoding == "UTF-16BE" || encoding == "UTF-16LE" {
        return Some("UTF-8");
    }

    // 18. Return encoding.
    Some(encoding)
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
// Step 2 of the prescan algorithm.
pub fn prescan_for_utf16_xml_declaration(input: &[u8]) -> Option<&'static str> {
    // 2. Prescan for UTF-16 XML declarations: If position points to:

    // * A sequence of bytes starting with: 0x3C, 0x0, 0x3F, 0x0, 0x78, 0x0 (case-sensitive UTF-16 little-endian '<?x')
    //       Return UTF-16LE.
    if input.starts_with(&[0x3C, 0x0, 0x3F, 0x0, 0x78, 0x0]) {
        return Some("UTF-16LE");
    }

    // * A sequence of bytes starting with: 0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78 (case-sensitive UTF-16 big-endian '<?x')
    //       Return UTF-16BE.
    if input.starts_with(&[0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78]) {
        return Some("UTF-16BE");
    }

    // NOTE: For historical reasons, the prefix is two bytes longer than in Appendix F of XML and the encoding name is
    //       not checked.
    None
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
pub fn run_prescan_byte_stream_algorithm(input: &[u8]) -> Option<&'static str> {
    if let Some(encoding) = prescan_for_utf16_xml_declaration(input) {
        return Some(encoding);
    }
    let mut prescan = EncodingDeclarationPrescan::for_xml_http_request();
    // INTEROP: Like Firefox, stop at the first kilobyte when the body has started, even if
    //          the tokenizer discarded an empty end tag just before the boundary. All three
    //          engines finish the next token if the boundary falls inside that markup.
    let mut chunks = input.chunks(UNCONDITIONAL_SCAN_LENGTH).peekable();
    while let Some(chunk) = chunks.next() {
        match prescan.scan(chunk, chunks.peek().is_none()) {
            EncodingDeclarationScanResult::Found(encoding) => return Some(encoding),
            EncodingDeclarationScanResult::NotFound => break,
            EncodingDeclarationScanResult::NeedMoreInput => {}
        }
    }
    get_an_xml_encoding(input)
}

// https://encoding.spec.whatwg.org/#bom-sniff
pub fn run_bom_sniff(input: &[u8]) -> Option<&'static str> {
    // 1. Let BOM be the result of peeking 3 bytes from ioQueue, converted to a byte sequence.
    // 2. For each of the rows in the table below, starting with the first one and going down, if BOM starts with the bytes given in the first column, then return the encoding given in the cell in the second column of that row. Otherwise, return null.
    // Byte order mark  Encoding
    // 0xEF 0xBB 0xBF   UTF-8
    // 0xFE 0xFF        UTF-16BE
    // 0xFF 0xFE        UTF-16LE
    if input.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some("UTF-8");
    }
    if input.starts_with(&[0xFE, 0xFF]) {
        return Some("UTF-16BE");
    }
    if input.starts_with(&[0xFF, 0xFE]) {
        return Some("UTF-16LE");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::css_decode_bytes;
    use ak::Utf16String;

    #[test]
    fn decodes_the_bytes_of_a_style_sheet() {
        for (charset, stylesheet, expected) in [
            (Some("windows-1252"), b"\xC3\xA9 {}".as_slice(), "Ã© {}"),
            (Some("windows-1252"), b"\xED\xA0\x80body {}", "í\u{A0}€body {}"),
            (Some("utf-16le"), b"a\0 \0{\0}\0", "a {}"),
            (None, b"\xC3\xA9 {}", "é {}"),
            (Some("nonsense"), b"\xC3\xA9 {}", "é {}"),
            // A byte order mark goes, and takes precedence.
            (Some("utf8"), b"\xEF\xBB\xBFbody {}", "body {}"),
            (Some("windows-1252"), b"\xEF\xBB\xBFbody {}", "body {}"),
            (
                None,
                b"@charset \"windows-1252\";\xC3\xA9 {}",
                "@charset \"windows-1252\";Ã© {}",
            ),
            (None, b"@charset \"utf-16le\";a {}", "@charset \"utf-16le\";a {}"),
            // Bytes that are not UTF-8 become replacement characters.
            (None, b"\xED\xA0\x80body {}", "\u{FFFD}\u{FFFD}\u{FFFD}body {}"),
            (None, b"\xE0\x80body {}", "\u{FFFD}\u{FFFD}body {}"),
            (None, b"\xF0\x9F\x98", "\u{FFFD}"),
        ] {
            let decoded = css_decode_bytes(None, charset.map(str::as_bytes), stylesheet);
            assert_eq!(decoded, Utf16String::from_utf8(expected));
        }
    }
}
