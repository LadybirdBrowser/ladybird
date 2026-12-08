/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::marker::PhantomData;

pub const MAXIMUM_DECODER_SET_COUNT: u32 = 1u32 << 8;
pub const MAXIMUM_DECODER_COUNT_IN_SET: u32 = 1u32 << 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioTrackType;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VideoTrackType;

// Identifies a decoder by the set of decoders it was installed in and its index within the set, so that creating
// another one can continue after it. Each kind of track indexes its own registry, so their selections are distinct
// types and cannot be exchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DecoderSelection<TrackType> {
    set_index: i32,
    decoder_index: u32,
    track_type: PhantomData<TrackType>,
}

impl<TrackType> Default for DecoderSelection<TrackType> {
    fn default() -> Self {
        Self {
            set_index: -1,
            decoder_index: 0,
            track_type: PhantomData,
        }
    }
}

impl<TrackType> DecoderSelection<TrackType> {
    pub fn new(set_index: i32, decoder_index: u32) -> Self {
        assert!(set_index >= 0);
        assert!((set_index as u32) < MAXIMUM_DECODER_SET_COUNT);
        Self {
            set_index,
            decoder_index,
            track_type: PhantomData,
        }
    }

    pub fn has_value(&self) -> bool {
        self.set_index >= 0
    }

    pub fn set_index(&self) -> i32 {
        self.set_index
    }

    pub fn decoder_index(&self) -> u32 {
        self.decoder_index
    }
}

pub type AudioDecoderSelection = DecoderSelection<AudioTrackType>;
pub type VideoDecoderSelection = DecoderSelection<VideoTrackType>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_names_a_decoder_once_it_is_given_one() {
        let selection = VideoDecoderSelection::default();
        assert!(!selection.has_value());
        let selection = VideoDecoderSelection::new(2, 5);
        assert!(selection.has_value());
        assert_eq!(selection.set_index(), 2);
        assert_eq!(selection.decoder_index(), 5);
        assert_eq!(selection, VideoDecoderSelection::new(2, 5));
        assert_ne!(selection, VideoDecoderSelection::new(2, 6));
        assert!(!AudioDecoderSelection::default().has_value());
    }
}
