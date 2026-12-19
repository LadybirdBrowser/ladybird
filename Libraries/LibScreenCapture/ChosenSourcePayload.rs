/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The payload of a source that the user chose outside the ScreenCaptureServer, in the browser's own picker or through
//! the desktop's portal, as Hub writes it and the server's backend reads it: the platform's handle of the source, such
//! as that of a window or the node of PipeWire that the portal named, as eight bytes with the least significant first,
//! and then what else the backend needs to capture the source, if anything, such as a capture item that COM marshalled
//! on Windows. Hub and the server both include this file.

/// The most bytes that a payload may have, as ScreenCapture::ChosenSource allows.
pub const MAX_PAYLOAD_BYTES: usize = 256;

const NATIVE_HANDLE_BYTES: usize = size_of::<u64>();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChosenSourcePayload<'a> {
    pub native_handle: u64,
    pub capture_item: &'a [u8],
}

impl<'a> ChosenSourcePayload<'a> {
    /// None if the payload would be too large to hand over.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let length = NATIVE_HANDLE_BYTES.checked_add(self.capture_item.len())?;
        if length > MAX_PAYLOAD_BYTES {
            return None;
        }
        let mut payload = Vec::with_capacity(length);
        payload.extend_from_slice(&self.native_handle.to_le_bytes());
        payload.extend_from_slice(self.capture_item);
        Some(payload)
    }

    /// None if the bytes are no payload.
    pub fn decode(payload: &'a [u8]) -> Option<Self> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let (native_handle, capture_item) = payload.split_first_chunk::<NATIVE_HANDLE_BYTES>()?;
        Some(Self {
            native_handle: u64::from_le_bytes(*native_handle),
            capture_item,
        })
    }
}

#[cfg(test)]
mod chosen_source_payload_tests {
    use super::*;

    #[test]
    fn a_payload_reads_back_as_it_was_written() {
        let capture_item: Vec<u8> = (0..68).collect();
        let payload = ChosenSourcePayload {
            native_handle: 0x0123_4567_89ab_cdef,
            capture_item: &capture_item,
        };
        let bytes = payload.encode().unwrap();
        assert_eq!(bytes.len(), 8 + 68);
        assert_eq!(&bytes[..8], &[0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01]);
        assert_eq!(ChosenSourcePayload::decode(&bytes), Some(payload));
    }

    #[test]
    fn a_payload_may_name_the_handle_alone() {
        let payload = ChosenSourcePayload {
            native_handle: 42,
            capture_item: &[],
        };
        let bytes = payload.encode().unwrap();
        assert_eq!(bytes, 42u64.to_le_bytes());
        assert_eq!(ChosenSourcePayload::decode(&bytes), Some(payload));
    }

    #[test]
    fn a_payload_fits_what_hub_may_hand_over() {
        let largest = vec![0u8; MAX_PAYLOAD_BYTES - 8];
        let too_large = vec![0u8; MAX_PAYLOAD_BYTES - 7];
        let payload_with = |capture_item| ChosenSourcePayload {
            native_handle: 1,
            capture_item,
        };
        assert_eq!(
            payload_with(&largest).encode().map(|bytes| bytes.len()),
            Some(MAX_PAYLOAD_BYTES)
        );
        assert_eq!(payload_with(&too_large).encode(), None);
        let mut too_long = payload_with(&largest).encode().unwrap();
        too_long.push(0);
        assert_eq!(ChosenSourcePayload::decode(&too_long), None);
    }

    #[test]
    fn bytes_shorter_than_a_handle_are_no_payload() {
        assert_eq!(ChosenSourcePayload::decode(&[]), None);
        assert_eq!(ChosenSourcePayload::decode(&[1, 2, 3, 4, 5, 6, 7]), None);
    }
}
