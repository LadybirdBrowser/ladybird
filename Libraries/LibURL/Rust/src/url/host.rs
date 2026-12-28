/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::net::Ipv4Addr;

use super::UrlInput;

use libunicode_rust::idna::ToAsciiOptions;

fn idna_to_ascii(domain: UrlInput<'_>, options: ToAsciiOptions) -> Option<String> {
    libunicode_rust::idna::idna_to_ascii_utf16(&domain.to_utf16(), options)
}

use super::HostKind;
use super::State;
use super::parser::report_validation_error;
use super::percent_encoding::{
    HEX_VALUE, PercentEncodeSet, percent_decode_input, percent_decode_into, percent_encode_input_into,
};
use super::serialize::serialize_ipv4_address;

mod ipv6;
pub(super) use ipv6::{Ipv6Host, parse_ipv6_address};

// https://url.spec.whatwg.org/#forbidden-host-code-point
pub(super) const fn is_forbidden_host_code_point(code_point: char) -> bool {
    // A forbidden host code point is U+0000 NULL, U+0009 TAB, U+000A LF, U+000D CR, U+0020 SPACE, U+0023 (#), U+002F (/),
    // U+003A (:), U+003C (<), U+003E (>), U+003F (?), U+0040 (@), U+005B ([), U+005C (\), U+005D (]), U+005E (^), or U+007C (|).
    matches!(
        code_point,
        '\0' | '\t' | '\n' | '\r' | ' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|'
    )
}

// https://url.spec.whatwg.org/#forbidden-domain-code-point
pub(super) const fn is_forbidden_domain_code_point(code_point: char) -> bool {
    // A forbidden domain code point is a forbidden host code point, a C0 control, U+0025 (%), or U+007F DELETE.
    is_forbidden_host_code_point(code_point)
        || code_point.is_ascii_control()
        || code_point == '%'
        || code_point == '\u{007F}'
}

// https://url.spec.whatwg.org/#concept-opaque-host-parser
pub(super) fn parse_opaque_host(input: UrlInput<'_>, output: &mut String) -> Option<HostKind> {
    // 1. If input contains a forbidden host code point, host-invalid-code-point validation error, return failure.
    if input
        .find_ascii(|byte| is_forbidden_host_code_point(char::from(byte)))
        .is_some()
    {
        report_validation_error(State::Host, 0, None, "host-invalid-code-point");
        return None;
    }

    // 2. If input contains a code point that is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
    // 3. If input contains a U+0025 (%) and the two code points following it are not ASCII hex digits, invalid-URL-unit validation error.
    // NOTE: These steps are not implemented because they are not cheap checks and exist just to report validation errors. With how we
    //       currently report validation errors, they are only useful for debugging efforts in the URL parsing code.

    // 4. Return the result of running UTF-8 percent-encode on input using the C0 control percent-encode set.
    percent_encode_input_into(input, PercentEncodeSet::C0Control, false, output);
    Some(HostKind::Opaque)
}

// https://url.spec.whatwg.org/#concept-domain-to-ascii
// NB: The result is appended to output. Nothing is appended on failure.
fn domain_to_ascii_into(domain: UrlInput<'_>, be_strict: bool, output: &mut String) -> bool {
    let result_start = output.len();

    // 1. If beStrict is true:
    if be_strict {
        // 1. Let result be the result of running Unicode ToASCII with
        //     domain_name set to domain,
        //     CheckHyphens set to beStrict,
        //     CheckBidi set to true,
        //     CheckJoiners set to true,
        //     UseSTD3ASCIIRules set to beStrict,
        //     Transitional_Processing set to false,
        //     VerifyDnsLength set to beStrict,
        //     and IgnoreInvalidPunycode set to false. [UTS46]
        let result = idna_to_ascii(
            domain,
            ToAsciiOptions {
                check_hyphens: be_strict,
                check_bidi: true,
                check_joiners: true,
                use_std3_ascii_rules: be_strict,
                transitional_processing: false,
                verify_dns_length: be_strict,
                ignore_invalid_punycode: false,
            },
        );

        // 2. If result is a failure value, domain-to-ASCII validation error, return failure.
        let Some(result) = result else {
            report_validation_error(State::Host, 0, None, "domain-to-ASCII");
            return false;
        };

        // 3. Return result.
        output.push_str(&result);
        return true;
    }

    // 2. Let result be null.
    // NB: result is the part of output that follows result_start.

    // 3. If domain is an ASCII string:
    if domain.is_ascii() {
        // 1. If running Unicode ToASCII with
        //     domain_name set to domain,
        //     CheckHyphens set to false,
        //     CheckBidi set to true,
        //     CheckJoiners set to true,
        //     UseSTD3ASCIIRules set to false,
        //     Transitional_Processing set to false,
        //     VerifyDnsLength set to false,
        //     and IgnoreInvalidPunycode set to false
        //  is a failure value, domain-to-ASCII validation error. [UTS46]
        #[cfg(feature = "debug-validation-errors")]
        if idna_to_ascii(
            domain,
            ToAsciiOptions {
                check_hyphens: false,
                check_bidi: true,
                check_joiners: true,
                use_std3_ascii_rules: false,
                transitional_processing: false,
                verify_dns_length: false,
                ignore_invalid_punycode: false,
            },
        )
        .is_none()
        {
            report_validation_error(State::Host, 0, None, "domain-to-ASCII");
        }

        // 2. Set result to domain, lowercased.
        domain.append_ascii_lowercase_to(output);

        // NOTE: When beStrict is false and domain is an ASCII string, Unicode ToASCII failures only
        //       result in validation errors (instead of failing the whole algorithm) due to web
        //       compatibility. IgnoreInvalidPunycode is not sufficient on its own, as Punycode can
        //       decode successfully yet still fail validity criteria. E.g., xn--8i7caa decodes to
        //       ｗｗｗ, whose code points have status "mapped". [UTS46]
    }
    // 4. Otherwise:
    else {
        // 1. Set result to the result of running Unicode ToASCII with
        //     domain_name set to domain,
        //     CheckHyphens set to beStrict,
        //     CheckBidi set to true,
        //     CheckJoiners set to true,
        //     UseSTD3ASCIIRules set to beStrict,
        //     Transitional_Processing set to false,
        //     VerifyDnsLength set to beStrict,
        //     and IgnoreInvalidPunycode set to false. [UTS46]
        let ascii_domain = idna_to_ascii(
            domain,
            ToAsciiOptions {
                check_hyphens: be_strict,
                check_bidi: true,
                check_joiners: true,
                use_std3_ascii_rules: be_strict,
                transitional_processing: false,
                verify_dns_length: be_strict,
                ignore_invalid_punycode: false,
            },
        );

        // 2. If result is a failure value, domain-to-ASCII validation error, return failure.
        let Some(ascii_domain) = ascii_domain else {
            report_validation_error(State::Host, 0, None, "domain-to-ASCII");
            return false;
        };

        output.push_str(&ascii_domain);
    };
    let result = &output[result_start..];

    // 5. If result is the empty string, domain-to-ASCII validation error, return failure.
    if result.is_empty() {
        report_validation_error(State::Host, 0, None, "domain-to-ASCII");
        return false;
    }

    // 6. If result contains a forbidden domain code point, domain-invalid-code-point validation error, return failure.
    // NOTE: Due to web compatibility and compatibility with non-DNS-based systems the forbidden domain code points
    //       are a subset of those disallowed when UseSTD3ASCIIRules is true. See also issue #397.
    if result.chars().any(is_forbidden_domain_code_point) {
        report_validation_error(State::Host, 0, None, "domain-invalid-code-point");
        output.truncate(result_start);
        return false;
    }

    // 7. Return result.
    // NOTE: This document and the web platform at large use Unicode IDNA Compatibility Processing and not IDNA2008. For
    //       instance, ☕.example becomes xn--53h.example and not failure. [UTS46] [RFC5890]
    true
}

struct ParsedIpv4Number {
    number: u32,
    validation_error: bool,
}

// https://url.spec.whatwg.org/#ipv4-number-parser
#[inline]
fn parse_ipv4_number(mut input: &[u8]) -> Option<ParsedIpv4Number> {
    // 1. If input is the empty string, then return failure.
    if input.is_empty() {
        return None;
    }

    // 2. Let validationError be false.
    let mut validation_error = false;

    // 3. Let R be 10.
    let mut radix = 10;

    // 4. If input contains at least two code points and the first two code points are either "0X" or "0x", then:
    if input.len() >= 2 && (input.starts_with(b"0X") || input.starts_with(b"0x")) {
        // 1. Set validationError to true.
        validation_error = true;

        // 2. Remove the first two code points from input.
        input = &input[2..];

        // 3. Set R to 16.
        radix = 16;
    }
    // 5. Otherwise, if input contains at least two code points and the first code point is U+0030 (0), then:
    else if input.len() >= 2 && input.starts_with(b"0") {
        // 1. Set validationError to true.
        validation_error = true;

        // 2. Remove the first code point from input.
        input = &input[1..];

        // 3. Set R to 8.
        radix = 8;
    }

    // 6. If input is the empty string, then return (0, true).
    if input.is_empty() {
        return Some(ParsedIpv4Number {
            number: 0,
            validation_error: true,
        });
    }

    // 7. If input contains a code point that is not a radix-R digit, then return failure.
    // 8. Let output be the mathematical integer value that is represented by input in radix-R notation, using ASCII hex
    //    digits for digits with values 0 through 15.
    let mut number = 0u32;
    for &byte in input {
        let digit = u32::from(HEX_VALUE[byte as usize]);
        if digit >= radix {
            return None;
        }
        number = number.checked_mul(radix)?.checked_add(digit)?;
    }

    // 9. Return (output, validationError).
    Some(ParsedIpv4Number {
        number,
        validation_error,
    })
}

// A dotted decimal address is already serialized, possibly with
// a trailing dot to omit. Only non-decimal and abbreviated forms
// need the full address to be formatted.
enum Ipv4Host {
    Decimal(usize),
    Number(Ipv4Addr),
}

#[inline]
pub(super) fn ipv4_serialization<'a>(input: &'a str, buffer: &'a mut [u8; 16]) -> Option<&'a str> {
    match parse_ipv4_address(input.as_bytes())? {
        Ipv4Host::Decimal(len) => Some(&input[..len]),
        Ipv4Host::Number(address) => Some(serialize_ipv4_address(address, buffer)),
    }
}

// https://url.spec.whatwg.org/#concept-ipv4-parser
fn parse_ipv4_address(input: &[u8]) -> Option<Ipv4Host> {
    // 1–3. Split on dots, ignoring one trailing empty part. An address has at most four parts.
    let input = if let Some(input) = input.strip_suffix(b".") {
        report_validation_error(State::Host, 0, None, "IPv4-empty-part");
        input
    } else {
        input
    };

    // The usual dotted decimal form is already canonical. It shares
    // the same grammar as an IPv4 address embedded in IPv6.
    if (7..=15).contains(&input.len()) && parse_ipv4_octets(input).is_ok() {
        return Some(Ipv4Host::Decimal(input.len()));
    }

    // 4–5. Parse each number. Only the last one may occupy more than one octet.
    let mut ipv4 = 0u32;
    let mut shift = 32;
    let mut input = input;
    loop {
        let length = input.iter().position(|&b| b == b'.').unwrap_or(input.len());
        let result = parse_ipv4_number(&input[..length])?;
        if result.validation_error {
            report_validation_error(State::Host, 0, None, "IPv4-non-decimal-part");
        }
        let number = result.number;

        // 6–7. If any but the last item is greater than 255, return failure.
        if number > 255 {
            report_validation_error(State::Host, 0, None, "IPv4-out-of-range-part");
            if length != input.len() {
                return None;
            }
        }

        // 8–10. The last number must fit in the remaining bits.
        if length == input.len() {
            if u64::from(number) >= 1u64 << shift {
                return None;
            }
            ipv4 |= number;
            break;
        }

        // 11–12. Pack earlier octets from most significant to least significant.
        if shift == 8 {
            report_validation_error(State::Host, 0, None, "IPv4-too-many-parts");
            return None;
        }
        shift -= 8;
        ipv4 |= number << shift;
        input = &input[length + 1..];
    }
    // 13. Return ipv4.
    Some(Ipv4Host::Number(Ipv4Addr::from(ipv4)))
}

// Match exactly four decimal octets with no leading zeroes. This is the
// canonical IPv4 form and the grammar for an embedded IPv4 address in IPv6.
#[inline(always)]
fn parse_ipv4_octets(input: &[u8]) -> Result<[u8; 4], &'static str> {
    use wide::{bytemuck::cast, u8x16, u32x4};
    const INVALID: &str = "IPv4-in-IPv6-invalid-code-point";
    if !(7..=15).contains(&input.len()) {
        return Err(INVALID);
    }
    if input.len() == 7 {
        let [a, b'.', b, b'.', c, b'.', d] = *input else {
            return Err(INVALID);
        };
        let octets = [a, b, c, d].map(|b| b.wrapping_sub(b'0'));
        return octets.iter().all(|&b| b < 10).then_some(octets).ok_or(INVALID);
    }
    // Load the two overlapping halves and shuffle away the duplicate
    // digits. The unused lanes contain zero after the shuffle.
    let bytes = u8x16::from_array(cast([
        *input.first_chunk::<8>().unwrap(),
        *input.last_chunk::<8>().unwrap(),
    ]));
    let lanes = u8x16::from_array([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    let indices = lanes + (lanes.simd_ge(8) & u8x16::splat((16 - input.len()) as u8));
    let digits = (bytes - u8x16::splat(b'0')).shuffle_zeroing(indices);
    let dots = digits.simd_eq(b'.'.wrapping_sub(b'0'));
    let mut mask = dots.to_bitmask();
    if mask.count_ones() != 3 || !(digits.simd_lt(10) | dots).all() {
        return Err(INVALID);
    }
    let starts = (mask << 1) | 1;
    let ends = mask | (1 << input.len());
    if starts & digits.simd_eq(0).to_bitmask() & !(ends >> 1) != 0 {
        return Err(INVALID);
    }
    // Each octet must have one to three digits. Only three-digit
    // octets can exceed 255. Check the hundreds, tens and ones in
    // parallel so validation alone does not have to unpack the values.
    if starts & ends != 0 {
        return Err(INVALID);
    }
    let three = starts & !((ends >> 1) | (ends >> 2));
    if three & !(ends >> 3) != 0 {
        return Err(INVALID);
    }
    let above_five = digits.simd_gt(5).to_bitmask();
    let above_55 = (above_five >> 1) | ((digits.simd_eq(5).to_bitmask() >> 1) & (above_five >> 2));
    if three & (digits.simd_gt(2).to_bitmask() | (digits.simd_eq(2).to_bitmask() & above_55)) != 0 {
        return Err("IPv4-in-IPv6-out-of-range-part");
    }
    let first = mask.trailing_zeros();
    mask &= mask - 1;
    let second = mask.trailing_zeros();
    mask &= mask - 1;
    let third = mask.trailing_zeros();
    let end = u32x4::from_array([first, second, third, input.len() as u32]);
    let length = end - u32x4::from_array([0, first + 1, second + 1, third + 1]);
    // Gather the three bytes before each dot, in reverse order. A dot
    // or padding byte contributes zero to a one-digit octet.
    let indices = (end * u32x4::splat(0x01010101) + u32x4::splat(u32::from_ne_bytes([15, 14, 13, 16])))
        & u32x4::splat(0x0f0f0f0f);
    let groups: [[u8; 4]; 4] = cast((digits & !dots).shuffle(cast(indices)));
    let packed = u32x4::from_array(groups.map(u32::from_le_bytes));
    let mask = u32x4::splat(255);
    let ones = packed & mask;
    let tens = (packed >> 8u32) & mask;
    let hundreds = (packed >> 16u32) & mask & length.simd_eq(3).select(mask, u32x4::ZERO);
    let values = ones + tens * u32x4::splat(10) + hundreds * u32x4::splat(100);
    Ok(values.to_array().map(|x| x as u8))
}

// https://url.spec.whatwg.org/#ends-in-a-number-checker
#[inline(always)]
pub(super) fn ends_in_a_number_checker(input: &[u8]) -> bool {
    let Some((&last, head)) = input.split_last() else {
        return false;
    };
    if !may_be_numeric(last) {
        return false;
    }
    let (last, head) = if last == b'.' {
        let Some((&last, head)) = head.split_last() else {
            return false;
        };
        (last, head)
    } else {
        (last, head)
    };
    match head {
        [] | [.., b'.'] => last.is_ascii_digit(),
        [b] | [.., b'.', b] => {
            (last.is_ascii_digit() && b.is_ascii_digit()) || (*b == b'0' && matches!(last, b'x' | b'X'))
        }
        [a, b] | [.., b'.', a, b] => {
            last.is_ascii_digit() && a.is_ascii_digit() && b.is_ascii_digit()
                || (*a == b'0' && matches!(*b, b'x' | b'X') && last.is_ascii_hexdigit())
        }
        [.., b] => may_be_numeric(*b) && last_label_is_numeric(input),
    }
}

#[inline(always)]
pub(super) fn may_be_numeric(byte: u8) -> bool {
    // Most hosts cannot end in an IPv4 number. Check the last byte
    // before looking for a decimal or hexadecimal label.
    const CANDIDATE: [bool; 256] = {
        let mut table = [false; 256];
        let mut i = 0;
        while i < 128 {
            table[i] = (i as u8).is_ascii_hexdigit() || matches!(i as u8, b'.' | b'x' | b'X');
            i += 1;
        }
        table
    };
    CANDIDATE[byte as usize]
}

#[inline(never)]
pub(super) fn last_label_is_numeric(input: &[u8]) -> bool {
    // 1-3. Take the last part, ignoring a single trailing dot.
    let input = input.strip_suffix(b".").unwrap_or(input);
    // 4–5. Walk the last label once, backwards. A decimal label selects
    // IPv4 even if it is out of range. A hexadecimal label must start with
    // 0x (case-insensitive) and may have zero digits.
    let mut decimal = true;
    let mut i = input.len();
    while let Some(block) = input[..i].last_chunk::<16>() {
        use wide::u8x16;
        let x = u8x16::from_array(*block);
        let digits = (x - u8x16::splat(b'0')).simd_lt(10);
        let letters = ((x | u8x16::splat(32)) - u8x16::splat(b'a')).simd_lt(6);
        let count = (!(digits | letters).to_bitmask() as u16).leading_zeros();
        decimal &= (!(digits.to_bitmask() as u16)).leading_zeros() >= count;
        i -= count as usize;
        if count != 16 {
            break;
        }
    }
    while i != 0 {
        i -= 1;
        match input[i] {
            b'0'..=b'9' => (),
            b'a'..=b'f' | b'A'..=b'F' => decimal = false,
            b'x' | b'X' => return i != 0 && input[i - 1] == b'0' && (i == 1 || input[i - 2] == b'.'),
            b'.' => return decimal && i + 1 != input.len(),
            _ => return false,
        }
    }
    decimal && !input.is_empty()
}

// https://url.spec.whatwg.org/#concept-host-parser
// NB: The serialized host is appended to output. Nothing is appended on failure.
pub(crate) fn parse_host_into(input: UrlInput<'_>, is_opaque: bool, output: &mut String) -> Option<HostKind> {
    // 1. If input starts with U+005B ([), then:
    if input.starts_with("[") {
        // 1. If input does not end with U+005D (]), IPv6-unclosed validation error, return failure.
        let closed = match input {
            UrlInput::Utf8(input) => input.ends_with(']'),
            UrlInput::Latin1(input) => input.ends_with(b"]"),
            UrlInput::Utf16(input) => input.ends_with(&[u16::from(b']')]),
        };
        if !closed {
            report_validation_error(State::Host, 0, None, "IPv6-unclosed");
            return None;
        }

        // 2. Parse the address between the brackets.
        // At most six "ffff:" pieces plus "255.255.255.255" fit between the brackets.
        let mut buffer = [0; 45];
        let bytes = match input.slice(1..input.len() - 1) {
            UrlInput::Utf8(input) => input.as_bytes(),
            UrlInput::Latin1(input) => input,
            UrlInput::Utf16(input) => {
                let bytes = buffer.get_mut(..input.len())?;
                for (byte, &unit) in bytes.iter_mut().zip(input) {
                    *byte = u8::try_from(unit).ok()?;
                }
                bytes
            }
        };
        match parse_ipv6_address(bytes, &mut [0; 64])? {
            Ipv6Host::Canonical { uppercase: true } => input.append_ascii_lowercase_to(output),
            Ipv6Host::Canonical { uppercase: false } => input.append_ascii_to(output),
            Ipv6Host::Rewritten(text) => output.push_str(text),
        }
        return Some(HostKind::Ipv6);
    }

    // 2. If isOpaque is true, then return the result of opaque-host parsing input.
    if is_opaque {
        return parse_opaque_host(input, output);
    }

    // 3. Assert: input is not the empty string.
    // NB: Callers outside the basic URL parser can pass the empty string, so return failure rather than asserting.
    if input.is_empty() {
        return None;
    }

    if !cfg!(feature = "debug-validation-errors")
        && let UrlInput::Utf8(text) = input
        && super::scan::LOWERCASE_HOST.find_short(text.as_bytes()) == text.len()
    {
        if ends_in_a_number_checker(text.as_bytes()) {
            output.push_str(ipv4_serialization(text, &mut [0; 16])?);
            return Some(HostKind::Ipv4);
        }
        output.push_str(text);
        return Some(HostKind::Domain);
    }

    parse_domain(input, output)
}

pub(super) fn parse_domain(input: UrlInput<'_>, output: &mut String) -> Option<HostKind> {
    // 4. Let domain be the result of running UTF-8 decode without BOM on the percent-decoding of input.
    if input.find('%').is_some() {
        return parse_percent_encoded_domain(input, output);
    }
    parse_decoded_domain(input, output)
}

#[inline(never)]
fn parse_percent_encoded_domain(input: UrlInput<'_>, output: &mut String) -> Option<HostKind> {
    let mut buffer = [0; 256];
    let owned;
    let bytes = if let UrlInput::Utf8(input) = input
        && input.len() <= buffer.len()
    {
        let length = percent_decode_into::<false>(input.as_bytes(), &mut buffer);
        &buffer[..length]
    } else {
        owned = percent_decode_input(input);
        &owned[..]
    };
    // The replacement character produced by decoding malformed UTF-8 is
    // disallowed by UTS #46, so decoding errors always mean failure.
    let Ok(decoded) = str::from_utf8(bytes) else {
        report_validation_error(State::Host, 0, None, "domain-to-ASCII");
        return None;
    };
    parse_decoded_domain(UrlInput::Utf8(decoded), output)
}

fn parse_decoded_domain(domain: UrlInput<'_>, output: &mut String) -> Option<HostKind> {
    // 5. Let asciiDomain be the result of running domain to ASCII with domain and false.
    // 6. If asciiDomain is failure, then return failure.
    let ascii_domain_start = output.len();
    if !domain_to_ascii_into(domain, false, output) {
        return None;
    }
    let ascii_domain = &output[ascii_domain_start..];

    // 7. domain_to_ascii_into already checked for forbidden domain code points in step 6.

    // 8. If asciiDomain ends in a number, then return the result of IPv4 parsing asciiDomain.
    if ends_in_a_number_checker(ascii_domain.as_bytes()) {
        match parse_ipv4_address(ascii_domain.as_bytes()) {
            Some(Ipv4Host::Decimal(len)) => output.truncate(ascii_domain_start + len),
            Some(Ipv4Host::Number(address)) => {
                output.truncate(ascii_domain_start);
                output.push_str(serialize_ipv4_address(address, &mut [0; 16]));
            }
            None => {
                output.truncate(ascii_domain_start);
                return None;
            }
        }
        return Some(HostKind::Ipv4);
    }

    // 9. Return asciiDomain.
    Some(HostKind::Domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_non_opaque_host_is_failure() {
        assert_eq!(parse_host_into(UrlInput::from(""), false, &mut String::new()), None);
    }
}
