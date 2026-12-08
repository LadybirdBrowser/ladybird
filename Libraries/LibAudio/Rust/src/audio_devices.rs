/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{ByteString, Decode, Encode};

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct AudioDeviceInfo {
    pub dom_device_id: ByteString,
    pub label: ByteString,
    pub group_id: ByteString,
    pub sample_rate_hz: u32,
    pub channel_count: u32,
    pub is_default: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{DecodeError, Decoder, Encoder};

    fn device() -> AudioDeviceInfo {
        AudioDeviceInfo {
            dom_device_id: ByteString(b"pulse:sink:a".to_vec()),
            label: ByteString(b"Speakers \xff".to_vec()),
            group_id: ByteString(Vec::new()),
            sample_rate_hz: 48_000,
            channel_count: 2,
            is_default: true,
        }
    }

    fn expected_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&12u32.to_ne_bytes());
        bytes.extend_from_slice(b"pulse:sink:a");
        bytes.extend_from_slice(&10u32.to_ne_bytes());
        bytes.extend_from_slice(b"Speakers \xff");
        bytes.extend_from_slice(&0u32.to_ne_bytes());
        bytes.extend_from_slice(&48_000u32.to_ne_bytes());
        bytes.extend_from_slice(&2u32.to_ne_bytes());
        bytes.push(1);
        bytes
    }

    #[test]
    fn devices_go_as_their_fields_in_order() {
        let expected = expected_bytes();
        let mut encoder = Encoder::new();
        encoder.encode(&device()).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, expected);
        assert!(attachments.is_empty());

        let mut decoder = Decoder::new(&expected, []);
        assert_eq!(decoder.decode::<AudioDeviceInfo>(), Ok(device()));
        assert!(decoder.is_at_end());
    }

    #[test]
    fn devices_with_an_invalid_default_flag_are_refused() {
        let mut bytes = expected_bytes();
        *bytes.last_mut().unwrap() = 2;
        assert_eq!(
            Decoder::new(&bytes, []).decode::<AudioDeviceInfo>(),
            Err(DecodeError::InvalidBoolean(2))
        );
    }

    #[test]
    fn devices_whose_strings_run_past_the_message_are_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1000u32.to_ne_bytes());
        bytes.extend_from_slice(b"pulse");
        assert!(Decoder::new(&bytes, []).decode::<AudioDeviceInfo>().is_err());
    }

    #[test]
    fn devices_missing_fields_are_refused() {
        let bytes = expected_bytes();
        assert_eq!(
            Decoder::new(&bytes[..bytes.len() - 1], []).decode::<AudioDeviceInfo>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }
}
