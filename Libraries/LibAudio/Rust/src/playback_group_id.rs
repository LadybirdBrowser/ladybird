/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

// Names the group an output session plays as part of. A client names the group of each session it declares, and the
// AudioServer plays a group only while the client's controller authorizes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct PlaybackGroupId(u64);

impl PlaybackGroupId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{Decoder, Encoder};

    #[test]
    fn group_ids_go_as_their_number() {
        let id = PlaybackGroupId::new(0x0102_0304_0506_0708);
        let expected = 0x0102_0304_0506_0708u64.to_ne_bytes();
        let mut encoder = Encoder::new();
        encoder.encode(&id).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, expected);
        assert!(attachments.is_empty());

        let mut decoder = Decoder::new(&expected, []);
        assert_eq!(decoder.decode::<PlaybackGroupId>(), Ok(id));
        assert_eq!(id.value(), 0x0102_0304_0506_0708);
        assert!(decoder.is_at_end());
    }

    #[test]
    fn group_ids_missing_bytes_are_refused() {
        assert!(Decoder::new(&[0; 7], []).decode::<PlaybackGroupId>().is_err());
    }

    #[test]
    fn group_ids_are_ordered_by_their_number() {
        assert!(PlaybackGroupId::new(1) < PlaybackGroupId::new(2));
        assert_eq!(PlaybackGroupId::default(), PlaybackGroupId::new(0));
    }
}
