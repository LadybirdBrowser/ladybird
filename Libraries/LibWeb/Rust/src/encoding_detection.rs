/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use chardetng::EncodingDetector;
use chardetng::Iso2022JpDetection;
use chardetng::Utf8Detection;
use encoding_rs::Encoding;

/// Attempts to detect the character encoding of a byte stream using frequency analysis.
///
/// This implements step 8 of the WHATWG encoding sniffing algorithm:
/// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
///
/// `tld` is empty, or the rightmost DNS label of the resource's host, with no dots, no uppercase, and only ASCII
/// characters, as chardetng requires and the caller must check.
///
/// Sets `*out_encoding_name` to a pointer into a static ASCII string naming the detected encoding (e.g.
/// `"windows-1252"`, `"Shift_JIS"`), valid for the lifetime of the process, and `*out_encoding_name_len` to its byte
/// length.
#[unsafe(no_mangle)]
pub extern "C" fn rust_detect_encoding(
    input: ak::Span<'_, u8>,
    tld: ak::Span<'_, u8>,
    allow_utf8: bool,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) {
    let input_slice = input.as_slice();
    let tld_slice = Some(tld.as_slice()).filter(|tld| !tld.is_empty());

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
    detector.feed(input_slice, false);

    let utf8_detection = if allow_utf8 {
        Utf8Detection::Allow
    } else {
        Utf8Detection::Deny
    };
    let encoding = detector.guess(tld_slice, utf8_detection);
    let name = encoding.name().as_bytes();
    *out_encoding_name = name.as_ptr();
    *out_encoding_name_len = name.len();
}

pub(crate) fn standardized_encoding(label: &[u8]) -> Option<&'static str> {
    Encoding::for_label(label).map(Encoding::name)
}

pub(crate) fn write_encoding_name(
    name: Option<&'static str>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    let Some(name) = name else {
        return false;
    };
    *out_encoding_name = name.as_ptr();
    *out_encoding_name_len = name.len();
    true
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
        return Some("utf-16le");
    }

    // * A sequence of bytes starting with: 0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78 (case-sensitive UTF-16 big-endian '<?x')
    //       Return UTF-16BE.
    if input.starts_with(&[0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78]) {
        return Some("utf-16be");
    }

    // NOTE: For historical reasons, the prefix is two bytes longer than in Appendix F of XML and the encoding name is
    //       not checked.
    None
}

fn prescan_should_abort(input: &[u8], position: usize) -> bool {
    position >= input.len() || position >= 1024
}

fn is_whitespace_or_slash(byte: u8) -> bool {
    is_ascii_whitespace(byte) || byte == b'/'
}

fn is_whitespace_or_end_chevron(byte: u8) -> bool {
    is_ascii_whitespace(byte) || byte == b'>'
}

fn prescan_skip_whitespace_and_slashes(input: &[u8], position: &mut usize) -> bool {
    while !prescan_should_abort(input, *position) && is_whitespace_or_slash(input[*position]) {
        *position += 1;
    }
    !prescan_should_abort(input, *position)
}

// NB: Every byte becomes the code point with its value, so the attribute's name and value are kept as bytes.
struct SniffedAttribute {
    name: Vec<u8>,
    value: Vec<u8>,
}

// https://html.spec.whatwg.org/multipage/parsing.html#concept-get-attributes-when-sniffing
fn prescan_get_attribute(input: &[u8], position: &mut usize) -> Option<SniffedAttribute> {
    // 1. If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), 0x20 (SP), or 0x2F (/),
    //    then advance position to the next byte and redo this step.
    if !prescan_skip_whitespace_and_slashes(input, position) {
        return None;
    }

    // 2. If the byte at position is 0x3E (>), then abort the get an attribute algorithm. There isn't one.
    if input[*position] == b'>' {
        return None;
    }

    // 3. Otherwise, the byte at position is the start of the attribute name. Let attribute name and attribute value be the empty string.
    // 4. Process the byte at position as follows:
    let mut attribute_name = Vec::new();
    let jump_to_value = loop {
        let byte = input[*position];
        // -> If it is 0x3D (=), and the attribute name is longer than the empty string
        if byte == b'=' && !attribute_name.is_empty() {
            // Advance position to the next byte and jump to the step below labeled value.
            *position += 1;
            break true;
        }
        // -> If it is 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP)
        if is_ascii_whitespace(byte) {
            // Jump to the step below labeled spaces.
            break false;
        }
        // -> If it is 0x2F (/) or 0x3E (>)
        if byte == b'/' || byte == b'>' {
            // Abort the get an attribute algorithm. The attribute's name is the value of attribute name, its value is the empty string.
            return Some(SniffedAttribute {
                name: attribute_name,
                value: Vec::new(),
            });
        }
        // -> If it is in the range 0x41 (A) to 0x5A (Z)
        //    Append the code point b+0x20 to attribute name (where b is the value of the byte at position). (This converts the input to lowercase.)
        // -> Anything else
        //    Append the code point with the same value as the byte at position to attribute name.
        //    (It doesn't actually matter how bytes outside the ASCII range are handled here,
        //    since only ASCII bytes can contribute to the detection of a character encoding.)
        attribute_name.push(byte.to_ascii_lowercase());

        // 5. Advance position to the next byte and return to the previous step.
        *position += 1;
        if prescan_should_abort(input, *position) {
            return None;
        }
    };

    if !jump_to_value {
        // 6. Spaces: If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP),
        //    then advance position to the next byte, then, repeat this step.
        if !prescan_skip_whitespace_and_slashes(input, position) {
            return None;
        }

        // 7. If the byte at position is not 0x3D (=), abort the get an attribute algorithm.
        //    The attribute's name is the value of attribute name, its value is the empty string.
        if input[*position] != b'=' {
            return Some(SniffedAttribute {
                name: attribute_name,
                value: Vec::new(),
            });
        }

        // 8. Advance position past the 0x3D (=) byte.
        *position += 1;
    }

    // 9. Value: If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP),
    //    then advance position to the next byte, then, repeat this step.
    if !prescan_skip_whitespace_and_slashes(input, position) {
        return None;
    }

    let mut attribute_value = Vec::new();
    // 10. Process the byte at position as follows:

    // -> If it is 0x22 (") or 0x27 (')
    if input[*position] == b'"' || input[*position] == b'\'' {
        // 1. Let b be the value of the byte at position.
        let quote_character = input[*position];

        // 2. Quote loop: Advance position to the next byte.
        *position += 1;

        while !prescan_should_abort(input, *position) {
            // 3. If the value of the byte at position is the value of b, then advance position to the next byte
            //    and abort the "get an attribute" algorithm.
            //    The attribute's name is the value of attribute name, and its value is the value of attribute value.
            if input[*position] == quote_character {
                *position += 1;
                return Some(SniffedAttribute {
                    name: attribute_name,
                    value: attribute_value,
                });
            }

            // 4. Otherwise, if the value of the byte at position is in the range 0x41 (A) to 0x5A (Z),
            //    then append a code point to attribute value whose value is 0x20 more than the value of the byte at position.
            // 5. Otherwise, append a code point to attribute value whose value is the same as the value of the byte at position.
            attribute_value.push(input[*position].to_ascii_lowercase());

            // 6. Return to the step above labeled quote loop.
            *position += 1;
        }
        return None;
    }

    // -> If it is 0x3E (>)
    if input[*position] == b'>' {
        // Abort the get an attribute algorithm. The attribute's name is the value of attribute name, its value is the empty string.
        return Some(SniffedAttribute {
            name: attribute_name,
            value: Vec::new(),
        });
    }

    // -> If it is in the range 0x41 (A) to 0x5A (Z)
    //    Append a code point b+0x20 to attribute value (where b is the value of the byte at position).
    //    Advance position to the next byte.
    // -> Anything else
    //    Append a code point with the same value as the byte at position to attribute value.
    //    Advance position to the next byte.
    attribute_value.push(input[*position].to_ascii_lowercase());
    *position += 1;

    if prescan_should_abort(input, *position) {
        return None;
    }

    // 11. Process the byte at position as follows:
    while !prescan_should_abort(input, *position) {
        // -> If it is 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), 0x20 (SP), or 0x3E (>)
        if is_whitespace_or_end_chevron(input[*position]) {
            // Abort the get an attribute algorithm. The attribute's name is the value of attribute name and its value is the value of attribute value.
            return Some(SniffedAttribute {
                name: attribute_name,
                value: attribute_value,
            });
        }

        // -> If it is in the range 0x41 (A) to 0x5A (Z)
        //    Append a code point b+0x20 to attribute value (where b is the value of the byte at position).
        // -> Anything else
        //    Append a code point with the same value as the byte at position to attribute value.
        attribute_value.push(input[*position].to_ascii_lowercase());

        // 12. Advance position to the next byte and return to the previous step.
        *position += 1;
    }
    None
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
fn run_prescan_byte_stream_algorithm_steps(input: &[u8]) -> Option<&'static str> {
    // 1. Let position be a pointer to a byte in the input byte stream, initially pointing at the first byte.
    let mut position = 0;

    // 2. Prescan for UTF-16 XML declarations: If position points to:
    if let Some(encoding) = prescan_for_utf16_xml_declaration(input) {
        return Some(encoding);
    }

    // 3. Loop: If position points to:
    while !prescan_should_abort(input, position) {
        // * A sequence of bytes starting with: 0x3C 0x21 0x2D 0x2D (`<!--`)
        if !prescan_should_abort(input, position + 5) && input[position..].starts_with(b"<!--") {
            // Advance the position pointer so that it points at the first 0x3E byte which is preceded by two 0x2D bytes
            // (i.e. at the end of an ASCII '-->' sequence) and comes after the 0x3C byte that was found. (The two 0x2D
            // bytes can be the same as those in the '<!--' sequence.)
            position += 2;
            while !prescan_should_abort(input, position + 3) {
                if input[position..].starts_with(b"-->") {
                    position += 2;
                    break;
                }
                position += 1;
            }
        }
        // * A sequence of bytes starting with: 0x3C, 0x4D or 0x6D, 0x45 or 0x65, 0x54 or 0x74, 0x41 or 0x61, and one of
        //   0x09, 0x0A, 0x0C, 0x0D, 0x20, 0x2F (case-insensitive ASCII '<meta' followed by a space or slash)
        else if !prescan_should_abort(input, position + 6)
            && input[position..position + 5].eq_ignore_ascii_case(b"<meta")
            && is_whitespace_or_slash(input[position + 5])
        {
            // 1. Advance the position pointer so that it points at the next 0x09, 0x0A, 0x0C, 0x0D, 0x20, or 0x2F byte
            //    (the one in sequence of characters matched above).
            position += 6;

            // 2. Let attribute list be an empty list of strings.
            let mut attribute_list: Vec<Vec<u8>> = Vec::new();

            // 3. Let got pragma be false.
            let mut got_pragma = false;

            // 4. Let need pragma be null.
            let mut need_pragma: Option<bool> = None;

            // 5. Let charset be the null value (which, for the purposes of this algorithm, is distinct from an
            //    unrecognized encoding or the empty string).
            let mut charset: Option<&'static str> = None;

            // 6. Attributes: Get an attribute and its value. If no attribute was sniffed, then jump to the
            //    processing step below.
            while let Some(attribute) = prescan_get_attribute(input, &mut position) {
                // 7. If the attribute's name is already in attribute list, then return to the step labeled attributes.
                if attribute_list.contains(&attribute.name) {
                    continue;
                }

                // 8. Add the attribute's name to attribute list.
                attribute_list.push(attribute.name);
                let attribute_name = attribute_list.last().expect("the name was just added");

                // 9. Run the appropriate step from the following list, if one applies:
                //    * If the attribute's name is "http-equiv"
                if attribute_name == b"http-equiv" {
                    // If the attribute's value is "content-type", then set got pragma to true.
                    got_pragma = attribute.value == b"content-type";
                }
                //    * If the attribute's name is "content"
                else if attribute_name == b"content" {
                    // Apply the algorithm for extracting a character encoding from a meta element, giving the
                    // attribute's value as the string to parse. If a character encoding is returned, and if charset is
                    // still set to null, let charset be the encoding returned, and set need pragma to true.
                    let encoding = extract_character_encoding_from_meta_element(&attribute.value);
                    if encoding.is_some() && charset.is_none() {
                        charset = encoding;
                        need_pragma = Some(true);
                    }
                }
                //    * If the attribute's name is "charset"
                else if attribute_name == b"charset" {
                    // Let charset be the result of getting an encoding from the attribute's value, and set need pragma
                    // to false.
                    if let Some(maybe_charset) = standardized_encoding(&attribute.value) {
                        charset = Some(maybe_charset);
                        need_pragma = Some(false);
                    }
                }

                // 10. Return to the step labeled attributes.
            }

            // 11. Processing: If need pragma is null, then jump to the step below labeled next byte.
            let Some(need_pragma) = need_pragma else {
                continue;
            };

            // 12. If need pragma is true but got pragma is false, then jump to the step below labeled next byte.
            if need_pragma && !got_pragma {
                continue;
            }

            // 13. If charset is failure, then jump to the step below labeled next byte.
            let Some(charset) = charset else {
                continue;
            };

            // 14. If charset is UTF-16BE/LE, then set charset to UTF-8.
            // NB: https://encoding.spec.whatwg.org/#common-infrastructure-for-utf-16be-and-utf-16le
            if charset == "UTF-16BE" || charset == "UTF-16LE" {
                return Some("UTF-8");
            }

            // 15. If charset is x-user-defined, then set charset to windows-1252.
            if charset == "x-user-defined" {
                return Some("windows-1252");
            }

            // 16. Return charset.
            return Some(charset);
        }
        // * A sequence of bytes starting with a 0x3C byte (<), optionally a 0x2F byte (/), and finally a byte in the
        //   range 0x41-0x5A or 0x61-0x7A (A-Z or a-z)
        else if !prescan_should_abort(input, position + 3)
            && input[position] == b'<'
            && ((input[position + 1] == b'/' && input[position + 2].is_ascii_alphabetic())
                || input[position + 1].is_ascii_alphabetic())
        {
            // 1. Advance the position pointer so that it points at the next 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR),
            //    0x20 (SP), or 0x3E (>) byte.
            while !prescan_should_abort(input, position) && !is_whitespace_or_end_chevron(input[position]) {
                position += 1;
            }

            // 2. Repeatedly get an attribute until no further attributes can be found, then jump to the step below
            //    labeled next byte.
            while prescan_get_attribute(input, &mut position).is_some() {}
            continue;
        }
        // * A sequence of bytes starting with: 0x3C 0x21 (`<!`)
        // * A sequence of bytes starting with: 0x3C 0x2F (`</`)
        // * A sequence of bytes starting with: 0x3C 0x3F (`<?`)
        else if !prescan_should_abort(input, position + 1)
            && input[position] == b'<'
            && matches!(input[position + 1], b'!' | b'/' | b'?')
        {
            // Advance the position pointer so that it points at the first 0x3E byte (>) that comes after the 0x3C byte
            // that was found.
            position += 2;
            while !prescan_should_abort(input, position) && input[position] != b'>' {
                position += 1;
            }
        }
        // * Any other byte
        else {
            // Do nothing with that byte.
        }

        // 4. Next byte: Move position so it points at the next byte in the input byte stream, and return to the step
        //    above labeled loop.
        position += 1;
    }
    None
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
pub fn run_prescan_byte_stream_algorithm(input: &[u8]) -> Option<&'static str> {
    // If at any point during these steps the user agent either runs out of bytes or reaches its end condition, then
    // abort the prescan a byte stream to determine its encoding algorithm and return the result get an XML encoding
    // applied to the same bytes that the prescan a byte stream to determine its encoding algorithm was applied to.
    // Otherwise, these steps will return a character encoding.
    run_prescan_byte_stream_algorithm_steps(input).or_else(|| get_an_xml_encoding(input))
}

// https://encoding.spec.whatwg.org/#bom-sniff
pub fn run_bom_sniff(input: &[u8]) -> Option<&'static str> {
    if input.len() < 3 {
        return None;
    }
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

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_extract_character_encoding_from_meta_element(
    input: ak::Span<'_, u8>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    write_encoding_name(
        extract_character_encoding_from_meta_element(input.as_slice()),
        out_encoding_name,
        out_encoding_name_len,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_get_an_xml_encoding(
    input: ak::Span<'_, u8>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    write_encoding_name(
        get_an_xml_encoding(input.as_slice()),
        out_encoding_name,
        out_encoding_name_len,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_prescan_for_utf16_xml_declaration(
    input: ak::Span<'_, u8>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    write_encoding_name(
        prescan_for_utf16_xml_declaration(input.as_slice()),
        out_encoding_name,
        out_encoding_name_len,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_run_prescan_byte_stream_algorithm(
    input: ak::Span<'_, u8>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    write_encoding_name(
        run_prescan_byte_stream_algorithm(input.as_slice()),
        out_encoding_name,
        out_encoding_name_len,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_run_bom_sniff(
    input: ak::Span<'_, u8>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    write_encoding_name(
        run_bom_sniff(input.as_slice()),
        out_encoding_name,
        out_encoding_name_len,
    )
}
