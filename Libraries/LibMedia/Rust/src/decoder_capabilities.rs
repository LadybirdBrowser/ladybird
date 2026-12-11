/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_parameters::ParsedCodec;
use libipc_rust::wire::{Decode, Encode};
use std::cell::OnceCell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[repr(C)]
pub struct DecoderCapabilities {
    pub smooth: bool,
    pub power_efficient: bool,
}

impl DecoderCapabilities {
    pub fn intersect_with(&mut self, other: DecoderCapabilities) {
        self.smooth &= other.smooth;
        self.power_efficient &= other.power_efficient;
    }
}

pub type DecoderCapabilitiesFunction = fn(&ParsedCodec) -> Option<DecoderCapabilities>;

// A codec that decoder registrations are asked about. It is encoded once for all those that take it encoded.
pub struct CodecQuery<'a> {
    codec: &'a ParsedCodec,
    encoded_codec: OnceCell<Vec<u8>>,
}

impl<'a> CodecQuery<'a> {
    pub fn new(codec: &'a ParsedCodec) -> Self {
        Self {
            codec,
            encoded_codec: OnceCell::new(),
        }
    }

    pub fn codec(&self) -> &'a ParsedCodec {
        self.codec
    }

    pub fn encoded_codec(&self, encode: impl FnOnce(&ParsedCodec) -> Vec<u8>) -> &[u8] {
        self.encoded_codec.get_or_init(|| encode(self.codec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec_id::CodecID;
    use libipc_rust::wire::{DecodeError, Decoder, Encoder};
    use std::cell::Cell;

    #[test]
    fn a_queried_codec_is_encoded_once() {
        let codec = ParsedCodec::new(CodecID::Opus);
        let query = CodecQuery::new(&codec);
        let encode_count = Cell::new(0u32);
        let encode = |_: &ParsedCodec| {
            encode_count.set(encode_count.get().wrapping_add(1));
            vec![1, 2]
        };
        assert_eq!(query.encoded_codec(encode), [1, 2]);
        assert_eq!(query.encoded_codec(encode), [1, 2]);
        assert_eq!(encode_count.get(), 1);
    }

    #[test]
    fn capabilities_go_as_two_bools() {
        let capabilities = DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        };
        let mut encoder = Encoder::new();
        encoder.encode(&capabilities).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, [1u8, 0]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<DecoderCapabilities>(),
            Ok(capabilities)
        );
    }

    #[test]
    fn capabilities_that_are_not_bools_are_refused() {
        assert_eq!(
            Decoder::new(&[2, 0], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::InvalidBoolean(2))
        );
        assert_eq!(
            Decoder::new(&[0, 2], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::InvalidBoolean(2))
        );
        assert_eq!(
            Decoder::new(&[0], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }
}
