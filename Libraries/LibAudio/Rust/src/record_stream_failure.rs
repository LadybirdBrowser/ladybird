/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

// Why the AudioServer could not open a capture stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum RecordStreamFailure {
    // The Browser refused it: the tab may no longer capture, or the system keeps the microphone from the browser.
    Refused,
    DeviceUnavailable,
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{Decoder, Encoder};

    #[test]
    fn failures_go_as_their_byte() {
        let mut encoder = Encoder::new();
        encoder.encode(&RecordStreamFailure::Refused).unwrap();
        encoder.encode(&RecordStreamFailure::DeviceUnavailable).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, [0u8, 1u8]);
        assert!(attachments.is_empty());

        let mut decoder = Decoder::new(&[0, 1], []);
        assert_eq!(
            decoder.decode::<RecordStreamFailure>(),
            Ok(RecordStreamFailure::Refused)
        );
        assert_eq!(
            decoder.decode::<RecordStreamFailure>(),
            Ok(RecordStreamFailure::DeviceUnavailable)
        );
    }

    #[test]
    fn failures_naming_no_variant_are_refused() {
        for byte in [2, 0xff] {
            assert!(Decoder::new(&[byte], []).decode::<RecordStreamFailure>().is_err());
        }
    }
}
