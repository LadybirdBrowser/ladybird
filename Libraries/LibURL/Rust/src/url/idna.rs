/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! URL domain-to-ASCII processing. Normalize and encode labels directly
//! into the URL, using bounded stack buffers for short domains.

use super::parser::report_validation_error;
use super::{State, UrlInput};

mod normalize;
mod punycode;
mod status;

use normalize::{Mark, append_mapping, append_mark, compose_second, order_marks, process_mark};
use punycode::{decode_label, encode_label};

pub(super) enum MappingError {
    Invalid,
    Fallback,
}

impl From<std::fmt::Error> for MappingError {
    fn from(_: std::fmt::Error) -> Self {
        Self::Fallback
    }
}

#[cfg(feature = "debug-validation-errors")]
pub(super) fn validate_ascii_domain(domain: &str) {
    if !domain.is_empty() && map_long_domain(domain, &mut String::new()).is_err() {
        report_validation_error(State::Host, 0, None, "domain-to-ASCII");
    }
}

#[inline(always)]
fn mapping(c: char) -> u8 {
    let keys = include_bytes!(concat!(env!("OUT_DIR"), "/idna-index.bin"));
    let values = include_bytes!(concat!(env!("OUT_DIR"), "/idna-values.bin"));
    let code = c as usize;
    let page = keys[code >> 8] as usize;
    values[page * 256 + (code & 255)]
}

mod expansions {
    include!(concat!(env!("OUT_DIR"), "/idna-expansions.rs"));

    #[inline]
    pub(super) fn get(c: char) -> (&'static [char], bool) {
        let code = c as usize;
        let block = usize::from(PAGES[code >> 8]) * 4 + (code >> 6 & 3);
        let before = (1u64 << (code & 63)) - 1;
        let rank = usize::from(RANKS[block]) + (MASKS[block] & before).count_ones() as usize;
        let start = OFFSETS[rank];
        let end = OFFSETS[rank + 1];
        (
            &VALUES[usize::from(start & 0x7fff)..usize::from(end & 0x7fff)],
            start & 0x8000 != 0,
        )
    }
}

#[inline]
fn properties(c: char) -> u16 {
    const VALUES: &[u16] = include!(concat!(env!("OUT_DIR"), "/idna-properties.rs"));
    let keys = include_bytes!(concat!(env!("OUT_DIR"), "/idna-property-index.bin"));
    let values = include_bytes!(concat!(env!("OUT_DIR"), "/idna-property-values.bin"));
    let code = c as usize;
    let page = usize::from(keys[code >> 8]);
    VALUES[usize::from(values[page * 256 + (code & 255)])]
}

// https://www.rfc-editor.org/rfc/rfc5892#appendix-A.1
// https://www.rfc-editor.org/rfc/rfc5892#appendix-A.2
fn valid_joiners(text: &[char]) -> bool {
    for (i, &c) in text.iter().enumerate() {
        if c != '\u{200c}' {
            continue;
        }
        let (before, after) = text.split_at(i);
        if before
            .last()
            .is_some_and(|&prev| properties(prev) & status::VIRAMA != 0)
        {
            continue;
        }
        let before = before
            .iter()
            .rev()
            .copied()
            .map(properties)
            .find(|jt| jt & status::TRANSPARENT == 0);
        let after = after[1..]
            .iter()
            .copied()
            .map(properties)
            .find(|jt| jt & status::TRANSPARENT == 0);
        if !before.is_some_and(|jt| jt & status::LEFT != 0) || !after.is_some_and(|jt| jt & status::RIGHT != 0) {
            return false;
        }
    }
    true
}

// https://www.rfc-editor.org/rfc/rfc5893#section-2
fn valid_bidi_label(label: &[char]) -> bool {
    let Some((&first, rest)) = label.split_first() else {
        return true;
    };
    if rest.len() >= 16 && first.is_ascii_alphabetic() && rest.iter().fold(0u32, |mask, &c| mask | u32::from(c)) < 128 {
        // Forbidden domain characters have a separate check. All other
        // ASCII characters may occur inside a left-to-right label.
        return rest.last().unwrap().is_ascii_alphanumeric();
    }
    let first = properties(first);
    if first & status::FIRST == 0 {
        return false;
    }
    let (middle, end) = if first & status::LTR != 0 {
        (status::MIDDLE_LTR, status::LAST_LTR)
    } else {
        (status::MIDDLE_RTL, status::LAST_RTL)
    };
    let mut check_end = true;
    let mut seen = 0;
    for &c in rest.iter().rev() {
        let flags = properties(c);
        if flags & middle == 0 {
            return false;
        }
        seen |= flags;
        if check_end && flags & status::NONSPACING == 0 {
            if flags & end == 0 {
                return false;
            }
            check_end = false;
        }
    }
    const DIGITS: u16 = status::ARABIC | status::EUROPEAN;
    (!check_end || first & end != 0) && seen & DIGITS != DIGITS
}

fn check_bidi(mapped: &[char]) -> Result<(), MappingError> {
    if !mapped
        .split(|&c| c == '.')
        .all(|label| label.starts_with(&['x', 'n', '-', '-']) || valid_bidi_label(label))
    {
        return Err(MappingError::Invalid);
    }
    Ok(())
}

pub(super) type AsciiDomain = arrayvec::ArrayString<512>;

#[inline(never)]
pub(super) fn mapped_ascii(domain: &str, output: &mut AsciiDomain) -> Result<(), MappingError> {
    if domain.len() > 128 {
        return Err(MappingError::Fallback);
    }
    map_domain::<false>(domain, &mut ['\0'; 128], output)
}

// A very long label can exceed the encoder's limit before we need
// any scratch storage. Count only scalars which are their own UTS #46
// mappings and start at normalization boundaries. Stop at the first
// character that requires full processing.
fn overlong_label(domain: &str) -> bool {
    let mut units = 0usize;
    let mut non_ascii = false;
    for c in domain.chars() {
        if !c.is_ascii()
            && !matches!(
                mapping(c),
                status::VALID | status::RTL | status::RTL_COMPOSED | status::STARTER..status::TRAILING_MARK
            )
        {
            return false;
        }
        if units > 1000 && non_ascii {
            return true;
        }
        if c == '.' {
            units = 0;
            non_ascii = false;
        } else {
            non_ascii |= !c.is_ascii();
            units += c.len_utf16();
        }
    }
    units > 1000 && non_ascii
}

// Keep the larger scratch space off the common path. Only Punycode
// labels have a length limit, so a long domain with many labels can
// use the caller's String for output.
#[inline(never)]
fn map_long_domain(domain: &str, output: &mut String) -> Result<(), MappingError> {
    if domain.chars().rev().take(2).any(|c| mapping(c) == status::DISALLOWED) {
        return Err(MappingError::Invalid);
    }
    let count = if domain.len() > 1024 {
        domain.chars().count()
    } else {
        domain.len()
    };
    if count > 1000 && overlong_label(domain) {
        return Err(MappingError::Invalid);
    }
    let mut capacity = (count + 6).max(1024);
    let start = output.len();
    loop {
        let result = if capacity == 1024 {
            map_domain::<true>(domain, &mut ['\0'; 1024], output)
        } else {
            map_domain::<true>(domain, &mut vec!['\0'; capacity], output)
        };
        if result.is_err() {
            output.truncate(start);
        }
        // A complete string and a growable output can only run out of
        // space in the mapping buffer, e.g. when one scalar expands to
        // several. Grow geometrically for these rare domains.
        if !matches!(result, Err(MappingError::Fallback)) {
            return result;
        }
        capacity = capacity.checked_mul(2).ok_or(MappingError::Invalid)?.max(domain.len());
    }
}

#[inline]
fn map_domain<const LONG: bool>(
    domain: &str,
    mapped: &mut [char],
    output: &mut (impl std::fmt::Write + AsRef<str>),
) -> Result<(), MappingError> {
    // ASCII maps one-to-one. Widen long ASCII prefixes in bulk, keeping
    // the final byte available for composition with a following mark.
    let prefix = if mapped.len() > 128 || domain.len() >= 32 {
        let n = encoding_rs::Encoding::ascii_valid_up_to(domain.as_bytes());
        if n > mapped.len() {
            return Err(MappingError::Fallback);
        }
        for (c, &byte) in mapped[..n].iter_mut().zip(domain.as_bytes()) {
            *c = char::from(byte.to_ascii_lowercase());
        }
        n
    } else {
        0
    };
    map_chars::<LONG>(domain[prefix..].chars(), prefix, mapped, output)
}

#[inline(never)]
pub(super) fn mapped_native(ascii: &[u8], domain: UrlInput<'_>, output: &mut AsciiDomain) -> Result<(), MappingError> {
    let mut mapped = ['\0'; 128];
    for (c, &byte) in mapped.iter_mut().zip(ascii) {
        *c = char::from(byte.to_ascii_lowercase());
    }
    map_chars::<false>(domain.chars(), ascii.len(), &mut mapped, output)
}

#[inline(never)]
fn grow_mapping(mapped: &[char], n: usize) -> Vec<char> {
    let new_size = (mapped.len() * 2).max(n);
    let mut storage = Vec::with_capacity(new_size);
    storage.extend_from_slice(mapped);
    storage.resize(new_size, '\0');
    storage
}

#[inline]
fn map_chars<const LONG: bool>(
    chars: impl Iterator<Item = char>,
    prefix: usize,
    mapped: &mut [char],
    output: &mut (impl std::fmt::Write + AsRef<str>),
) -> Result<(), MappingError> {
    let start = output.as_ref().len();
    let mut mapped = &mut *mapped;
    let mut spill;
    let mut length = prefix;
    let mut pending = false;
    let mut bidi = false;
    let mut joiners = false;
    for c in chars {
        if LONG && length + 6 > mapped.len() {
            spill = grow_mapping(mapped, length + 6);
            mapped = &mut spill;
        }
        let operation = if c.is_ascii() { 0 } else { mapping(c) };
        if pending && operation < status::COMBINING && operation != status::IGNORE && operation != status::MAP {
            length = order_marks(mapped, length)?;
            pending = false;
        }
        if c.is_ascii() {
            if LONG && c.is_ascii_control() {
                return Err(MappingError::Invalid);
            }
            if length == mapped.len() {
                return Err(MappingError::Fallback);
            }

            mapped[length] = c.to_ascii_lowercase();
            length += 1;
            continue;
        }
        if operation >= status::TRAILING_MARK {
            // Non-composing marks can follow an undecomposed starter and
            // each other when their combining classes are nondecreasing.
            if length == 0 || mapped[length - 1] == '.' {
                return Err(MappingError::Invalid);
            }
            if let Some(end) = append_mark(mapped, length, c, operation, &mut pending) {
                length = end;
                continue;
            }
            return Err(MappingError::Fallback);
        } else if matches!(operation, status::MAP | status::NORMALIZE) {
            if let Some(end) = append_mapping(mapped, length, c, &mut bidi, &mut pending)? {
                length = end;
                continue;
            }
            return Err(MappingError::Fallback);
        }
        let c = match operation {
            status::SECOND => {
                if length > 0
                    && let Some(combined) = compose_second(mapped[length - 1], c)
                {
                    mapped[length - 1] = combined;
                    continue;
                }
                c
            }
            status::IGNORE => continue,
            status::EXPAND => {
                let (replacement, rtl) = expansions::get(c);
                bidi |= rtl;
                let end = length + replacement.len();
                if end > mapped.len() {
                    if !LONG {
                        return Err(MappingError::Fallback);
                    }
                    spill = grow_mapping(mapped, end);
                    mapped = &mut spill;
                }
                mapped[length..end].copy_from_slice(replacement);
                length = end;
                continue;
            }
            status::DISALLOWED => return Err(MappingError::Invalid),
            status::JOINER => {
                if length == 0 || u32::from(mapped[length - 1]) <= 255 {
                    return Err(MappingError::Invalid);
                }
                if c == '\u{200c}' {
                    joiners = true;
                } else if properties(mapped[length - 1]) & status::VIRAMA == 0 {
                    return Err(MappingError::Invalid);
                }
                c
            }
            status::RTL | status::RTL_COMPOSED => {
                bidi = true;
                c
            }
            status::SPACING_MARK => {
                if length == 0 || mapped[length - 1] == '.' {
                    return Err(MappingError::Invalid);
                }
                c
            }
            status::VALID | status::STARTER..status::TRAILING_MARK => c,
            status::ADD_1 => char::from_u32(u32::from(c) + 1).unwrap(),
            status::ADD_32 => char::from_u32(u32::from(c) + 32).unwrap(),
            ascii => char::from(ascii),
        };
        if length == mapped.len() {
            return Err(MappingError::Fallback);
        }
        mapped[length] = c;
        length += 1;
    }
    if pending {
        length = order_marks(mapped, length)?;
    }
    if length == 0 {
        return Err(MappingError::Invalid);
    }
    if joiners && !valid_joiners(&mapped[..length]) {
        return Err(MappingError::Invalid);
    }
    if bidi {
        check_bidi(&mapped[..length])?;
    }
    let mut alabels = BidiLabels {
        required: bidi,
        valid: true,
    };
    let mut labels = mapped[..length].split(|&c| c == '.').enumerate();
    while let Some((index, label)) = labels.next() {
        if index != 0 {
            output.write_char('.')?;
        }
        if label.starts_with(&['x', 'n', '-', '-']) {
            let more = !alabels.required && labels.clone().any(|(_, l)| l.starts_with(&['x', 'n', '-', '-']));
            validate_alabel(label, &mut alabels, more, output)?;
            if alabels.required && !bidi {
                check_bidi(&mapped[..length])?;
                bidi = true;
            }
        } else {
            encode_label::<LONG>(label, output)?;
        }
    }
    let ascii = &output.as_ref().as_bytes()[start..];
    if super::scan::HOST.find_short(ascii) != ascii.len() {
        return Err(MappingError::Invalid);
    }
    Ok(())
}

struct BidiLabels {
    required: bool,
    valid: bool,
}

// A mapped A-label must be ASCII and contain a payload. Bidi checks apply
// to the decoded labels and are conditional on the entire domain.
fn validate_alabel(
    label: &[char],
    bidi: &mut BidiLabels,
    more: bool,
    output: &mut (impl std::fmt::Write + AsRef<str>),
) -> Result<(), MappingError> {
    if label.last() == Some(&'-') || !label.iter().all(char::is_ascii) {
        return Err(MappingError::Invalid);
    }
    // Bound the ASCII payload before allocating output. ToASCII checks
    // the encoded length when decoding an existing Punycode label.
    let payload = &label[4..];
    if payload.len() > 2000 {
        return Err(MappingError::Invalid);
    }
    let mut stack;
    let mut heap;
    let buffer: &mut [char] = if payload.len() <= 128 {
        stack = ['\0'; 128];
        &mut stack
    } else {
        heap = vec!['\0'; payload.len()];
        &mut heap
    };
    let decoded = decode_label(payload, buffer).ok_or(MappingError::Invalid)?;
    // https://www.unicode.org/reports/tr46/#Validity_Criteria
    if decoded.starts_with(&['x', 'n', '-', '-']) {
        return Err(MappingError::Invalid);
    }

    if decoded.first().is_none_or(|&c| properties(c) & status::IS_MARK != 0) {
        return Err(MappingError::Invalid);
    }

    let mut joiners = false;
    for (index, &c) in decoded.iter().enumerate() {
        if c.is_ascii() {
            continue;
        }
        match mapping(c) {
            status::RTL | status::RTL_COMPOSED => bidi.required = true,
            status::VALID | status::SPACING_MARK | status::STARTER..status::TRAILING_MARK => (),
            op @ status::TRAILING_MARK.. if matches!(process_mark(&decoded[..index], c, op), Mark::Append) => (),
            status::NORMALIZE | status::SECOND => {
                // The prefix is already NFC. The decomposition starts
                // with a starter and must not compose with this prefix.
                let first = if mapping(c) == status::NORMALIZE {
                    expansions::get(c).0[0]
                } else {
                    c
                };
                if index != 0 && compose_second(decoded[index - 1], first).is_some() {
                    return Err(MappingError::Invalid);
                }
            }
            status::JOINER => {
                if c == '\u{200d}' && (index == 0 || properties(decoded[index - 1]) & status::VIRAMA == 0) {
                    return Err(MappingError::Invalid);
                }
                joiners |= c == '\u{200c}';
            }
            _ => return Err(MappingError::Invalid),
        }
    }
    if joiners && !valid_joiners(decoded) {
        return Err(MappingError::Invalid);
    }
    if more || bidi.required {
        bidi.valid &= valid_bidi_label(decoded);
    }
    if bidi.required && !bidi.valid {
        return Err(MappingError::Invalid);
    }
    for &c in label {
        output.write_char(c)?;
    }
    Ok(())
}

// https://url.spec.whatwg.org/#concept-domain-to-ascii
// NB: The result is appended to output. Nothing is appended on failure.
pub(super) fn domain_to_ascii_into(domain: UrlInput<'_>, output: &mut String) -> bool {
    // The host parser always uses beStrict = false.
    let result_start = output.len();

    // 3. ASCII domains are lowercased even if ToASCII would reject a Punycode label.
    if domain.is_ascii() {
        domain.append_ascii_lowercase_to(output);
        #[cfg(feature = "debug-validation-errors")]
        validate_ascii_domain(&output[result_start..]);
    } else {
        // 4. Run non-transitional ToASCII, with bidi and joiner checks but without
        //    hyphen or DNS length checks. Write the ASCII result directly into output.
        let utf8;
        let domain = match domain {
            UrlInput::Utf8(input) => input,
            UrlInput::Latin1(input) => {
                utf8 = encoding_rs::mem::decode_latin1(input).into_owned();
                &utf8
            }
            UrlInput::Utf16(input) => {
                utf8 = String::from_utf16_lossy(input);
                &utf8
            }
        };
        let result = map_long_domain(domain, output);
        if result.is_err() {
            report_validation_error(State::Host, 0, None, "domain-to-ASCII");
            return false;
        }
        return true;
    }
    let result = &output[result_start..];

    // 5. If result is the empty string, domain-to-ASCII validation error, return failure.
    if result.is_empty() {
        report_validation_error(State::Host, 0, None, "domain-to-ASCII");
        return false;
    }

    // 6. If result contains a forbidden domain code point, domain-invalid-code-point validation error, return failure.
    // NOTE: Due to web compatibility and compatibility with non-DNS-based systems the forbidden domain code points
    //       are a subset of those disallowed when UseSTD3ASCIIRules is true. See also issue #397.
    if super::scan::HOST.find_short(result.as_bytes()) != result.len() {
        report_validation_error(State::Host, 0, None, "domain-invalid-code-point");
        output.truncate(result_start);
        return false;
    }

    // 7. Return result.
    // NOTE: This document and the web platform at large use Unicode IDNA Compatibility Processing and not IDNA2008. For
    //       instance, ☕.example becomes xn--53h.example and not failure. [UTS46] [RFC5890]
    true
}
