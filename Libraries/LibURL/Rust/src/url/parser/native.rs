/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Latin-1 and UTF-16 inputs. Only the ASCII serialization survives parsing.

use std::borrow::Cow;

use encoding_rs::UTF_8;

use super::{Parser, is_ascii_c0_control_or_space};
use crate::url::{ParsedUrl, SchemeType, UrlInput, UrlRef, idna, input, scan};

#[inline(never)]
fn map_host_prefix(
    input: UrlInput<'_>,
    bytes: &mut [u8],
    start: usize,
    ascii: usize,
) -> Result<(usize, usize), idna::MappingError> {
    use crate::url::idna::MappingError;
    let mut projected = (ascii + 1).next_multiple_of(64).min(input.len());
    let mut end = start + scan::SPECIAL_HOST_END.find_short(&bytes[start..projected]);
    if end == projected && end < input.len() && end - start < 128 {
        projected = (end + 64).min(input.len());
        input
            .slice(end..projected)
            .narrow(bytes[end..].first_chunk_mut().unwrap());
        end += scan::SPECIAL_HOST_END.find_short(&bytes[end..projected]);
    }
    if end <= ascii
        || (end == projected && (end < input.len() || bytes[end - 1] <= b' '))
        || end - start > 128
        || matches!(bytes.get(end), Some(b':' | b'@'))
        || bytes[start..end].contains(&b'%')
        || scan::TAB_OR_NEWLINE.find_short(&bytes[start..end]) != end - start
    {
        return Err(MappingError::Fallback);
    }
    let domain = input.slice(ascii..end);
    let mut mapped = idna::AsciiDomain::new();
    idna::mapped_native(&bytes[start..ascii], domain, &mut mapped)?;
    let output_end = start + mapped.len();
    if output_end > bytes.len() {
        return Err(MappingError::Fallback);
    }
    bytes[start..output_end].copy_from_slice(mapped.as_bytes());
    Ok((end, output_end))
}

impl Parser {
    // Use a bounded stack buffer so common Latin-1 and UTF-16 inputs can use the byte scanner
    // without an intermediate heap allocation. Larger inputs can reuse the transcoding buffer.
    #[inline(never)]
    pub(super) fn parse_converted<'a>(self, input: UrlInput<'a>, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        if let UrlInput::Latin1(bytes) = input
            && bytes.is_ascii()
        {
            return self.parse(input::validated_str(bytes), base);
        }
        if !cfg!(feature = "debug-validation-errors") && input.len() <= 1024 && self.encoding == UTF_8 {
            return self.parse_escaped_input(input, base);
        }
        // Non-ASCII inputs without a base still have to start with an ASCII
        // scheme. Reject an invalid prefix before transcoding the entire string.
        const BUFFER_SIZE: usize = 256;
        // UTF-16 expands by at most three bytes per code unit. Do this check
        // only for inputs that might need a heap buffer.
        if input.len() > BUFFER_SIZE / 3 && base.is_none() {
            let length = input.ascii_prefix_length(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
            if !matches!(input.suffix(length).first_code_point(), Some(':' | '\t' | '\r' | '\n'))
                && !(length == 0 && input.first_code_point().is_some_and(is_ascii_c0_control_or_space))
            {
                return None;
            }
        }
        self.parse_transcoded(input, base)
    }

    #[inline(never)]
    fn parse_transcoded<'a>(self, input: UrlInput<'_>, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        const BUFFER_SIZE: usize = 256;
        #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
        if let UrlInput::Latin1(bytes) = input
            && bytes.len() >= 32
        {
            if super::special::missing_host(bytes) {
                return None;
            }
            return self.parse_latin1(bytes, base);
        }
        #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
        if let UrlInput::Utf16(units) = input
            && units.len() >= 48
        {
            let prefix = units.first_chunk::<16>().unwrap().map(|u| u.min(255) as u8);
            if super::special::missing_host(&prefix) {
                return None;
            }
            return self.parse_utf16(units, base);
        }
        let mut buffer = arrayvec::ArrayString::<BUFFER_SIZE>::zero_filled();
        if input.len() > buffer.len() {
            return self.parse_long_converted(input, base);
        }
        let (read, written) = input.convert_to_utf8(&mut buffer);
        if read != input.len() {
            return self.parse_long_converted(input, base);
        }
        let text = &buffer[..written];
        let url = self.parse(text, base)?;
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization.into_owned()),
            components: url.components,
            blob_url_entry: (),
        })
    }

    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    #[inline(never)]
    fn parse_latin1<'a>(self, bytes: &[u8], base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        let mut heap;
        let mut stack;
        let buffer: &mut [u8] = if bytes.len() <= 256 {
            stack = [0; 512];
            &mut stack
        } else {
            heap = vec![0; UrlInput::Latin1(bytes).utf8_space()?.checked_add(16)?];
            &mut heap
        };
        let written = input::latin1_to_utf8(bytes, buffer);
        let text = input::validated_str(&buffer[..written]);
        let url = self.parse(text, base)?;
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization.into_owned()),
            components: url.components,
            blob_url_entry: (),
        })
    }

    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    #[inline(never)]
    fn parse_utf16<'a>(self, units: &[u16], base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        let mut heap;
        let mut stack;
        let buffer: &mut [u8] = if units.len() <= 256 {
            stack = [0; 784];
            &mut stack
        } else {
            if units.iter().fold(0u16, |mask, &unit| mask | unit) <= 127 {
                let bytes = units.iter().map(|&u| u as u8).collect();
                let text = String::from_utf8(bytes).expect("ASCII is UTF-8");
                return self.parse_buffer(text, base);
            }
            heap = vec![0; UrlInput::Utf16(units).utf8_space()?.checked_add(36)?];
            &mut heap
        };
        let written = input::utf16_to_utf8(units, buffer);
        let text = input::validated_str(&buffer[..written]);
        let url = self.parse(text, base)?;
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization.into_owned()),
            components: url.components,
            blob_url_entry: (),
        })
    }

    #[inline(never)]
    fn parse_escaped_input<'a>(self, input: UrlInput<'_>, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        use crate::url::percent_encoding::ESCAPES;
        let mut buffer = [0; 1024];
        let mut written = input.project_ascii(&mut buffer);
        let prefix = &buffer[..written];
        if written == input.len() {
            let text = input::scratch_str(&buffer, written);
            let url = self.parse(text, base)?;
            return Some(ParsedUrl {
                serialization: Cow::Owned(url.serialization.into_owned()),
                components: url.components,
                blob_url_entry: (),
            });
        }
        let authority = if let Some((start, _)) = super::special::special_scheme(prefix) {
            if matches!(prefix.get(start), Some(b'?' | b'#')) {
                return None;
            }
            Some(start)
        } else if prefix.starts_with(b"//")
            && base.is_some_and(|b| b.is_special() && b.scheme_type() != SchemeType::File)
        {
            Some(2)
        } else {
            None
        };
        let mut consumed = written;
        if let Some(start) = authority
            && scan::SPECIAL_AUTHORITY_END.find_short(&prefix[start..]) == written - start
        {
            let end = match map_host_prefix(input, &mut buffer, start, written) {
                Ok((consumed, new_length)) => (consumed, new_length),
                Err(idna::MappingError::Invalid) => return None,
                Err(idna::MappingError::Fallback) => return self.parse_transcoded(input, base),
            };
            consumed = end.0;
            written = end.1;
        }
        let tail = input.suffix(consumed);
        if tail.len() > 64 || written + tail.len() * 9 > buffer.len() {
            #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
            {
                let dst = &mut buffer[written..];
                let encoded = match tail {
                    UrlInput::Latin1(bytes) if 2 * bytes.len() <= dst.len() => input::latin1_to_utf8(bytes, dst),
                    UrlInput::Utf16(units) if 3 * units.len() + 16 <= dst.len() => input::utf16_to_utf8(units, dst),
                    _ => return self.parse_transcoded(input, base),
                };
                let text = input::validated_str(&buffer[..written + encoded]);
                let url = self.parse(text, base)?;
                return Some(ParsedUrl {
                    serialization: Cow::Owned(url.serialization.into_owned()),
                    components: url.components,
                    blob_url_entry: (),
                });
            }
            #[cfg(not(any(target_feature = "ssse3", target_feature = "neon")))]
            return self.parse_transcoded(input, base);
        }
        let input_length = input.len();
        let input = tail;
        #[inline(always)]
        fn escape(bytes: &mut [u8], b: u8) {
            let start = 3 * usize::from(b);
            bytes[..3].copy_from_slice(&ESCAPES[start..start + 3]);
        }
        match input {
            UrlInput::Latin1(bytes) => {
                for &b in bytes {
                    if b.is_ascii() {
                        buffer[written] = b;
                        written += 1;
                    } else {
                        let out = &mut buffer[written..written + 6];
                        escape(out, 0xc0 | (b >> 6));
                        escape(&mut out[3..], 0x80 | (b & 63));
                        written += 6;
                    }
                }
            }
            UrlInput::Utf16(mut units) => {
                while let Some((&c, rest)) = units.split_first() {
                    units = rest;
                    if c <= 127 {
                        buffer[written] = c as u8;
                        written += 1;
                    } else if c < 2048 {
                        let out = &mut buffer[written..written + 6];
                        escape(out, 0xc0 | (c >> 6) as u8);
                        escape(&mut out[3..], 0x80 | (c as u8 & 63));
                        written += 6;
                    } else if (0xd800..=0xdbff).contains(&c)
                        && units.first().is_some_and(|&n| (0xdc00..=0xdfff).contains(&n))
                    {
                        let v = 65536 + ((u32::from(c) & 1023) << 10) + (u32::from(units[0]) & 1023);
                        units = &units[1..];
                        let out = &mut buffer[written..written + 12];
                        escape(out, 0xf0 | (v >> 18) as u8);
                        escape(&mut out[3..], 0x80 | ((v >> 12) as u8 & 63));
                        escape(&mut out[6..], 0x80 | ((v >> 6) as u8 & 63));
                        escape(&mut out[9..], 0x80 | (v as u8 & 63));
                        written += 12;
                    } else {
                        let c = if (0xd800..=0xdfff).contains(&c) { 0xfffd } else { c };
                        let out = &mut buffer[written..written + 9];
                        escape(out, 0xe0 | (c >> 12) as u8);
                        escape(&mut out[3..], 0x80 | ((c >> 6) as u8 & 63));
                        escape(&mut out[6..], 0x80 | (c as u8 & 63));
                        written += 9;
                    }
                }
            }
            _ => unreachable!(),
        }
        let n = written.next_multiple_of(64);
        if written < input_length {
            buffer[written..n].fill(0);
        }
        let text = input::scratch_str(&buffer, written);
        let url = self.parse(text, base)?;
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization.into_owned()),
            components: url.components,
            blob_url_entry: (),
        })
    }

    fn parse_long_converted<'a>(self, input: UrlInput<'_>, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        self.parse_buffer(input.to_utf8()?, base)
    }

    fn parse_buffer<'a>(self, text: String, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        let url = self.parse(&text, base)?;
        let components = url.components;
        let text = match url.serialization {
            Cow::Borrowed(_) => text,
            Cow::Owned(output) => output,
        };
        Some(ParsedUrl {
            serialization: Cow::Owned(text),
            components,
            blob_url_entry: (),
        })
    }
}
