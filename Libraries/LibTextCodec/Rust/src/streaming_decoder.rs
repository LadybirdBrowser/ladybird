/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Decoding a stream of bytes with the decoders of the Encoding Standard, https://encoding.spec.whatwg.org/#encodings,
//! which the encoding_rs crate implements.

use encoding_rs::{CoderResult, Decoder, DecoderResult, Encoding};

#[derive(Debug, PartialEq, Eq)]
pub struct DecodingFailed;

/// The decoder of an encoding together with the error mode and the BOM handling that it decodes with, which keeps
/// the bytes of a character that a chunk of a stream ended in until the next chunk.
pub struct StreamingDecoder {
    encoding: &'static Encoding,
    fatal: bool,
    ignore_bom: bool,
    bom_seen: bool,
    decoder: Decoder,
}

impl StreamingDecoder {
    pub fn new(encoding: &'static Encoding, fatal: bool, ignore_bom: bool) -> Self {
        Self {
            encoding,
            fatal,
            ignore_bom,
            bom_seen: false,
            decoder: encoding.new_decoder_without_bom_handling(),
        }
    }

    pub fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    pub fn fatal(&self) -> bool {
        self.fatal
    }

    pub fn ignore_bom(&self) -> bool {
        self.ignore_bom
    }

    /// https://encoding.spec.whatwg.org/#textdecoder-bom-seen-flag
    pub fn bom_seen(&self) -> bool {
        self.bom_seen
    }

    pub fn with_bom_seen(mut self, bom_seen: bool) -> Self {
        self.bom_seen = bom_seen;
        self
    }

    /// Whether the decoder keeps nothing of the input so far. Never true for an encoding whose ASCII characters are not
    /// bytes, as its decoder does not say.
    pub fn is_between_characters(&self) -> bool {
        self.decoder.latin1_byte_compatible_up_to(&[]).is_some()
    }

    /// Decode a non-final chunk by borrowing its bytes when it is entirely ASCII.
    /// On failure the decoder is unchanged and the caller must pass the chunk to `decode`.
    pub fn try_decode_chunk_as_ascii<'a>(&mut self, input: &'a [u8]) -> Option<&'a [u8]> {
        // NB: Ask encoding_rs about the decoder state with an empty slice. Pending bytes from the previous
        //     chunk can change the interpretation of ASCII. Check the bytes themselves in bulk with AK.
        if !self.encoding.is_ascii_compatible()
            || self.decoder.latin1_byte_compatible_up_to(&[]).is_none()
            || !ak::is_ascii(input)
        {
            return None;
        }
        // NB: ASCII cannot contain U+FEFF, but once we emit anything a later U+FEFF must be preserved.
        if !input.is_empty() {
            self.bom_seen = true;
        }
        Some(input)
    }

    /// Decodes the next bytes of the input to UTF-16. Unless more of the input follows, the bytes are its end: the
    /// decoder then flushes what it kept, and starts over for the next input, whether or not decoding succeeded.
    /// A failure starts over too, discarding the rest of the bytes and whatever the decoder kept of the input.
    pub fn decode(&mut self, input: &[u8], more_input_follows: bool) -> Result<Vec<u16>, DecodingFailed> {
        let mut decoded = self.decode_with_current_decoder(input, !more_input_follows);
        if let Ok(output) = &mut decoded {
            self.remove_bom_from_output(output);
        }
        if decoded.is_err() || !more_input_follows {
            self.start_over();
        }
        decoded
    }

    // https://encoding.spec.whatwg.org/#concept-td-serialize
    fn remove_bom_from_output(&mut self, output: &mut Vec<u16>) {
        // NB: The BOM is removed from the output of a call that succeeded, rather than from the input, so that a call
        //     that fails does not consume it.
        if self.bom_seen || output.is_empty() {
            return;
        }
        self.bom_seen = true;
        let is_unicode_encoding = self.encoding == encoding_rs::UTF_8
            || self.encoding == encoding_rs::UTF_16BE
            || self.encoding == encoding_rs::UTF_16LE;
        if !self.ignore_bom && is_unicode_encoding && output[0] == 0xFEFF {
            output.remove(0);
        }
    }

    fn start_over(&mut self) {
        // NB: encoding_rs finishes a decoder for good once it has seen the end of its input.
        self.decoder = self.encoding.new_decoder_without_bom_handling();
        self.bom_seen = false;
    }

    fn decode_with_current_decoder(&mut self, input: &[u8], last: bool) -> Result<Vec<u16>, DecodingFailed> {
        let output_capacity = self
            .decoder
            .max_utf16_buffer_length(input.len())
            .ok_or(DecodingFailed)?;
        let mut output = vec![0; output_capacity];

        let (input_was_consumed, written) = if self.fatal {
            let (result, _, written) = self
                .decoder
                .decode_to_utf16_without_replacement(input, &mut output, last);
            (matches!(result, DecoderResult::InputEmpty), written)
        } else {
            let (result, _, written, _) = self.decoder.decode_to_utf16(input, &mut output, last);
            (matches!(result, CoderResult::InputEmpty), written)
        };
        if !input_was_consumed {
            return Err(DecodingFailed);
        }
        output.truncate(written);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8_decoder(fatal: bool, ignore_bom: bool) -> StreamingDecoder {
        StreamingDecoder::new(encoding_rs::UTF_8, fatal, ignore_bom)
    }

    fn utf16(string: &str) -> Vec<u16> {
        string.encode_utf16().collect()
    }

    #[test]
    fn borrowed_chunks_count_for_bom_handling() {
        let mut decoder = utf8_decoder(false, false);
        assert_eq!(decoder.try_decode_chunk_as_ascii(b"abc"), Some(&b"abc"[..]));
        assert_eq!(decoder.decode(b"\xef\xbb\xbf", false), Ok(utf16("\u{feff}")));

        assert_eq!(decoder.try_decode_chunk_as_ascii(b""), Some(&b""[..]));
        assert_eq!(decoder.try_decode_chunk_as_ascii(b"\xef\xbb\xbf"), None);
        assert_eq!(decoder.decode(b"\xef\xbb\xbf", false), Ok(Vec::new()));
    }

    #[test]
    fn borrowing_checks_the_encoding_and_decoder_state() {
        let mut utf8 = utf8_decoder(false, false);
        assert_eq!(utf8.decode(b"\xc3", true), Ok(Vec::new()));
        assert_eq!(utf8.try_decode_chunk_as_ascii(b"x"), None);
        assert_eq!(utf8.decode(b"x", true), Ok(utf16("\u{fffd}x")));
        assert_eq!(utf8.try_decode_chunk_as_ascii(b"y"), Some(&b"y"[..]));

        let mut western = StreamingDecoder::new(encoding_rs::WINDOWS_1252, false, false);
        assert_eq!(western.try_decode_chunk_as_ascii(b"abc"), Some(&b"abc"[..]));
        assert_eq!(western.try_decode_chunk_as_ascii(b"caf\xe9"), None);
        assert_eq!(western.decode(b"caf\xe9", true), Ok(utf16("café")));
        assert_eq!(western.try_decode_chunk_as_ascii(b"\x80"), None);
        assert_eq!(western.decode(b"\x80", false), Ok(utf16("€")));

        let mut japanese = StreamingDecoder::new(encoding_rs::ISO_2022_JP, false, false);
        assert_eq!(japanese.try_decode_chunk_as_ascii(b"\x1b(J"), None);
        assert_eq!(japanese.decode(b"\x1b(J", true), Ok(Vec::new()));
        assert_eq!(japanese.try_decode_chunk_as_ascii(b"\\"), None);
        assert_eq!(japanese.decode(b"\\", false), Ok(utf16("¥")));

        let mut utf16 = StreamingDecoder::new(encoding_rs::UTF_16LE, false, false);
        assert_eq!(utf16.try_decode_chunk_as_ascii(b"a\0"), None);
    }

    #[test]
    fn a_character_split_over_chunks() {
        let mut decoder = utf8_decoder(false, false);
        assert_eq!(decoder.decode(&[0x61, 0xC3], true), Ok(utf16("a")));
        assert_eq!(decoder.decode(&[0xA9, 0x62], true), Ok(utf16("\u{E9}b")));
        assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));

        assert_eq!(decoder.decode(&[0x61, 0xE2, 0x82], true), Ok(utf16("a")));
        assert_eq!(decoder.decode(&[0xAC], false), Ok(utf16("\u{20AC}")));
    }

    #[test]
    fn only_valid_utf8_prefixes_are_buffered() {
        let mut decoder = utf8_decoder(false, false);
        for prefix in [[0xE0, 0x80], [0xF4, 0x90]] {
            assert_eq!(decoder.decode(&prefix, true), Ok(utf16("\u{FFFD}\u{FFFD}")));
            assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));
        }

        assert_eq!(decoder.decode(&[0xE0, 0xA0], true), Ok(Vec::new()));
        assert_eq!(decoder.decode(&[0x80], true), Ok(utf16("\u{800}")));
        assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));

        assert_eq!(decoder.decode(&[0xC3], true), Ok(Vec::new()));
        assert_eq!(decoder.decode(&[], false), Ok(utf16("\u{FFFD}")));
    }

    #[test]
    fn utf16_code_units_and_surrogate_pairs_split_over_chunks() {
        let mut little_endian = StreamingDecoder::new(encoding_rs::UTF_16LE, false, false);
        assert_eq!(little_endian.decode(&[0x41, 0x00, 0x42], true), Ok(utf16("A")));
        assert_eq!(little_endian.decode(&[0x00], true), Ok(utf16("B")));
        assert_eq!(little_endian.decode(&[], false), Ok(Vec::new()));

        let mut big_endian = StreamingDecoder::new(encoding_rs::UTF_16BE, false, false);
        assert_eq!(big_endian.decode(&[0x00, 0x41, 0xD8, 0x3D], true), Ok(utf16("A")));
        assert_eq!(big_endian.decode(&[0xDE, 0x00], true), Ok(utf16("\u{1F600}")));
        assert_eq!(big_endian.decode(&[], false), Ok(Vec::new()));
    }

    #[test]
    fn multibyte_characters_split_over_chunks() {
        for (encoding, bytes, expected) in [
            (encoding_rs::GB18030, &[0x81, 0x30, 0x81, 0x30][..], "\u{80}"),
            (encoding_rs::BIG5, &[0xA4, 0xA4], "\u{4E2D}"),
            (encoding_rs::EUC_JP, &[0x8F, 0xA2, 0xAF], "\u{2D8}"),
            (encoding_rs::SHIFT_JIS, &[0x82, 0xA0], "\u{3042}"),
        ] {
            let mut decoder = StreamingDecoder::new(encoding, false, false);
            for split in 0..bytes.len() {
                let (prefix, suffix) = bytes.split_at(split);
                assert_eq!(decoder.decode(prefix, true), Ok(Vec::new()));
                assert_eq!(decoder.decode(suffix, true), Ok(utf16(expected)));
                assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));
            }
        }
    }

    #[test]
    fn the_end_of_the_input_flushes_and_starts_over() {
        let mut decoder = utf8_decoder(false, false);
        assert_eq!(decoder.decode(&[0x61, 0xE2, 0x82], false), Ok(utf16("a\u{FFFD}")));
        assert_eq!(decoder.decode(&[0xAC], false), Ok(utf16("\u{FFFD}")));
        assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));
    }

    #[test]
    fn a_byte_order_mark_is_removed_once_for_every_input() {
        let mut decoder = utf8_decoder(false, false);
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF, 0x61], true), Ok(utf16("a")));
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF, 0x62], false), Ok(utf16("\u{FEFF}b")));
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF, 0x63], false), Ok(utf16("c")));

        let mut keeping = utf8_decoder(false, true);
        assert_eq!(keeping.decode(&[0xEF, 0xBB, 0xBF, 0x61], false), Ok(utf16("\u{FEFF}a")));

        let mut keeping = StreamingDecoder::new(encoding_rs::UTF_16LE, false, true);
        assert_eq!(keeping.decode(&[0xFF, 0xFE, 0x41, 0x00], false), Ok(utf16("\u{FEFF}A")));
    }

    #[test]
    fn fatal_decoding_fails_on_invalid_bytes() {
        let mut decoder = utf8_decoder(true, false);
        assert_eq!(decoder.decode(&[0x61, 0xFF], false), Err(DecodingFailed));
        assert_eq!(decoder.decode(&[0x62], false), Ok(utf16("b")));
        assert_eq!(decoder.decode(&[0xE2, 0x82], false), Err(DecodingFailed));
    }

    #[test]
    fn a_failure_in_the_middle_of_the_input_discards_the_rest_of_its_bytes() {
        let mut decoder = utf8_decoder(true, false);
        assert_eq!(decoder.decode(&[0x61, 0xFF, 0x62], true), Err(DecodingFailed));
        assert_eq!(decoder.decode(&[0x63], true), Ok(utf16("c")));
        assert_eq!(decoder.decode(&[0x64], false), Ok(utf16("d")));

        assert_eq!(decoder.decode(&[0xFD, 0xEF], true), Err(DecodingFailed));
        assert_eq!(decoder.decode(&[], false), Ok(Vec::new()));

        let mut gb18030 = StreamingDecoder::new(encoding_rs::GB18030, true, false);
        assert_eq!(gb18030.decode(&[0x81, 0x30, 0xFF], true), Err(DecodingFailed));
        assert_eq!(gb18030.decode(&[], true), Ok(Vec::new()));
        assert_eq!(gb18030.decode(&[], false), Ok(Vec::new()));
    }

    #[test]
    fn a_failure_keeps_the_byte_order_mark_unseen() {
        let mut decoder = utf8_decoder(true, false);
        assert_eq!(decoder.decode(&[0x61, 0xFF], true), Err(DecodingFailed));
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF, 0x62], true), Ok(utf16("b")));
    }

    #[test]
    fn a_byte_order_mark_split_over_chunks_is_removed() {
        let mut decoder = utf8_decoder(false, false);
        assert_eq!(decoder.decode(&[0xEF, 0xBB], true), Ok(Vec::new()));
        assert_eq!(decoder.decode(&[0xBF, 0x61], true), Ok(utf16("a")));
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF], false), Ok(utf16("\u{FEFF}")));
    }
}
