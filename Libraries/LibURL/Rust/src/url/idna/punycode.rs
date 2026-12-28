/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Punycode for URL host labels, as specified by RFC 3492.

use super::MappingError;

// https://www.rfc-editor.org/rfc/rfc3492#section-6.1
fn adapt_bias(mut delta: u32, length: u32, first: bool) -> u32 {
    delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / length;
    let mut bias = 0;
    while delta > 455 {
        delta /= 35;
        bias += 36;
    }
    bias + 36 * delta / (delta + 38)
}

// https://www.rfc-editor.org/rfc/rfc3492#section-6.2
// The input has already been mapped to lowercase ASCII. Each decoded
// character uses at least one input byte, so this cannot exhaust the buffer.
pub(super) fn decode_label<'a>(mut input: &[char], decoded: &'a mut [char]) -> Option<&'a [char]> {
    let mut len = 0;
    if let Some(delimiter) = input.iter().rposition(|&c| c == '-') {
        if delimiter == 0 {
            return None;
        }
        decoded[..delimiter].copy_from_slice(&input[..delimiter]);
        len = delimiter;
        input = &input[delimiter + 1..];
    }
    let mut n: u32 = 128;
    let mut i: u32 = 0;
    let mut bias = 72;
    while !input.is_empty() {
        // A zero digit encodes the same code point at the current
        // insertion position and resets the bias. Insert a run together.
        if input.starts_with(&['a', 'a']) {
            let count = 2 + input[2..].iter().take_while(|&&c| c == 'a').count();
            let index = i as usize;
            if index < len {
                decoded.copy_within(index..len, index + count);
            }
            decoded[index..index + count].fill(char::from_u32(n)?);
            input = &input[count..];
            len += count;
            i += count as u32;
            bias = 0;
            continue;
        }
        let start = i;
        let mut weight: u32 = 1;
        let mut k = 36u32;
        loop {
            let (&c, rest) = input.split_first()?;
            input = rest;
            let digit = match c {
                'a'..='z' => u32::from(c) - u32::from('a'),
                '0'..='9' => u32::from(c) - u32::from('0') + 26,
                _ => return None,
            };
            i = i.checked_add(digit.checked_mul(weight)?)?;
            let threshold = k.saturating_sub(bias).clamp(1, 26);
            if digit < threshold {
                break;
            }
            weight = weight.checked_mul(36 - threshold)?;
            k += 36;
        }
        let length = len as u32 + 1;
        bias = adapt_bias(i - start, length, start == 0);
        n = n.checked_add(i / length)?;
        i %= length;
        let c = char::from_u32(n)?;
        if len > i as usize {
            decoded.copy_within(i as usize..len, i as usize + 1);
        }
        decoded[i as usize] = c;
        len += 1;
        i += 1;
    }
    Some(&decoded[..len])
}

#[inline(always)]
fn write_delta(delta: u32, bias: u32, output: &mut impl std::fmt::Write) -> Result<(), MappingError> {
    fn digit(n: u32) -> char {
        char::from(if n < 26 { b'a' + n as u8 } else { b'0' + (n - 26) as u8 })
    }

    let mut q = delta;
    let mut k: u32 = 36;
    loop {
        let threshold = k.saturating_sub(bias).clamp(1, 26);
        if q < threshold {
            break;
        }
        q -= threshold;
        output.write_char(digit(threshold + q % (36 - threshold)))?;
        q /= 36 - threshold;
        k += 36;
    }
    output.write_char(digit(q))?;
    Ok(())
}

// The decoder inserts each new code point at a position in the partially
// decoded label. For long labels, sort once in encoding order and use a
// bitset of emitted positions to compute the same insertion indices.
#[inline(never)]
fn encode_sorted(
    label: &[char],
    mut n: u32,
    mut delta: u32,
    mut bias: u32,
    mut handled: u32,
    output: &mut impl std::fmt::Write,
) -> Result<(), MappingError> {
    let mut order = arrayvec::ArrayVec::<u32, 1000>::new();
    let mut emitted = [0u64; 16];
    for (index, &c) in label.iter().enumerate() {
        if u32::from(c) < n {
            emitted[index / 64] |= 1u64 << (index % 64);
        } else {
            order.push((u32::from(c) << 10) | index as u32);
        }
    }
    order.sort_unstable();
    let mut previous = 0;
    for &entry in &order {
        let c = entry >> 10;
        let index = entry as usize & 1023;
        let bit = 1u64 << (index % 64);
        let before: u32 = emitted[..index / 64].iter().map(|w| w.count_ones()).sum();
        let rank = before + (emitted[index / 64] & (bit - 1)).count_ones();
        emitted[index / 64] |= bit;
        delta += (c - n) * (handled + 1) + rank - previous;
        write_delta(delta, bias, output)?;
        handled += 1;
        bias = adapt_bias(delta, handled, false);
        delta = 0;
        n = c;
        previous = rank + 1;
    }
    Ok(())
}

// https://www.rfc-editor.org/rfc/rfc3492#section-6.3
// The number of code points is at most 1024, so a delta is bounded by
// 1025 * 0x110000.
pub(super) fn encode_label<const LONG: bool>(
    label: &[char],
    output: &mut (impl std::fmt::Write + AsRef<str>),
) -> Result<(), MappingError> {
    let Some(index) = label.iter().position(|c| !c.is_ascii()) else {
        for &c in label {
            output.write_char(c)?;
        }
        return Ok(());
    };
    if label.len() > 1000 || (label.len() > 500 && label.iter().map(|c| c.len_utf16()).sum::<usize>() > 1000) {
        return Err(MappingError::Invalid);
    }
    output.write_str("xn--")?;
    let prefix = output.as_ref().len();
    let mut next = label[index] as u32;
    for &c in label {
        if c.is_ascii() {
            output.write_char(c)?;
        } else {
            next = next.min(c as u32);
        }
    }
    let basic = (output.as_ref().len() - prefix) as u32;
    if basic != 0 {
        output.write_char('-')?;
    }
    let mut remaining_scans = if LONG && label.len() > 64 { 8 } else { usize::MAX };
    let mut handled = basic;
    let mut n = 128;
    let mut delta = 0;
    let mut bias = 72;
    loop {
        delta += (next - n) * (handled + 1);
        n = next;
        next = u32::MAX;
        for &c in label {
            let code = c as u32;
            if code < n {
                delta += 1;
            } else if code > n {
                next = next.min(code);
            } else {
                handled += 1;
                // With a small bias, a delta below four fits in a
                // single digit and leaves a bias of zero.
                if delta < 4 && bias <= 32 {
                    output.write_char(char::from(b'a' + delta as u8))?;
                    bias = 0;
                } else {
                    write_delta(delta, bias, output)?;
                    bias = adapt_bias(delta, handled, handled == basic + 1);
                }
                if handled as usize == label.len() {
                    return Ok(());
                }
                delta = 0;
            }
        }
        delta += 1;
        n += 1;
        remaining_scans -= 1;
        if LONG && remaining_scans == 0 {
            return encode_sorted(label, n, delta, bias, handled, output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_round_trip() {
        let distinct = (0x4e00..0x4f00).filter_map(char::from_u32).collect::<String>();
        for input in [
            "bücher",
            "☕",
            "παράδειγμα",
            "東京",
            "a-ß-🚀",
            &distinct,
            &"é".repeat(1000),
        ] {
            let label: Vec<_> = input.chars().collect();
            let mut encoded = String::new();
            assert!(encode_label::<true>(&label, &mut encoded).is_ok());
            let payload = encoded.strip_prefix("xn--").unwrap();
            assert_eq!(::idna::punycode::encode_str(input).as_deref(), Some(payload));
            let payload = payload.chars().collect::<Vec<_>>();
            let mut buffer = vec!['\0'; payload.len()];
            assert_eq!(decode_label(&payload, &mut buffer), Some(label.as_slice()));
        }
    }

    #[test]
    fn invalid_labels() {
        let mut encoded = String::new();
        assert!(matches!(
            encode_label::<true>(&['🚀'; 501], &mut encoded),
            Err(MappingError::Invalid)
        ));
        for input in ["-a", "abc-!", "9999999999999999999999"] {
            let label: Vec<_> = input.chars().collect();
            assert!(decode_label(&label, &mut vec!['\0'; label.len()]).is_none());
        }
    }
}
