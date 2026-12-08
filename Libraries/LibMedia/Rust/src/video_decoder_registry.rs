/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::decoder_capabilities::{CodecQuery, DecoderCapabilities, DecoderCapabilitiesFunction};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_selection::{MAXIMUM_DECODER_COUNT_IN_SET, VideoDecoderSelection};
use crate::video_decoder::VideoDecoder;
use libipc_rust::wire::{Decode, Encode};

pub type VideoDecoderFactory = fn(CodecID, &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>>;

// A decoder that is registered as an object.
pub trait VideoDecoderRegistrationObject: Sync {
    fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities>;
    fn create(&self, codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>>;
}

#[derive(Clone, Copy)]
pub enum VideoDecoderRegistration {
    Functions {
        capabilities: DecoderCapabilitiesFunction,
        create: VideoDecoderFactory,
    },
    Object(&'static dyn VideoDecoderRegistrationObject),
}

impl VideoDecoderRegistration {
    pub fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities> {
        match self {
            Self::Functions { capabilities, .. } => capabilities(codec.codec()),
            Self::Object(registration) => registration.capabilities(codec),
        }
    }

    pub fn create(&self, codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        match self {
            Self::Functions { create, .. } => create(codec_id, codec_initialization_data),
            Self::Object(registration) => registration.create(codec_id, codec_initialization_data),
        }
    }
}

// What a container says of a stream that decides how it has to be decoded, and that neither its codec nor its
// configuration can say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoStreamTraits {
    pub has_alpha_coded_beside_pictures: bool,
}

pub struct CreatedVideoDecoder {
    pub decoder: Box<dyn VideoDecoder>,
    pub selection: VideoDecoderSelection,
}

pub struct VideoDecoderInSet {
    pub decoder: Box<dyn VideoDecoder>,
    pub index: u32,
}

// Which decoders of a set may be created, given the index of one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum DecoderSearch {
    // The first decoder at or after the index that can decode the codec.
    FromIndexOnward,
    // The decoder at the index, or none.
    OnlyAtIndex,
}

// A set of decoders that another process hosts. Creating one asks that process to create a decoder of its set.
#[derive(Clone, Copy)]
pub struct DelegatedVideoDecoderSet {
    pub capabilities: DecoderCapabilitiesFunction,
    pub create: fn(
        codec: &ParsedCodec,
        codec_initialization_data: &[u8],
        decoder_index: u32,
        search: DecoderSearch,
    ) -> DecoderErrorOr<VideoDecoderInSet>,
}

// Makes decoders out of those of the sets after it, starting at the set index given. It refuses what it need not
// wrap, and must index each decoder by wrapped_decoder_index().
#[derive(Clone, Copy)]
pub struct WrappingVideoDecoderSet {
    pub create: fn(
        codec: &ParsedCodec,
        codec_initialization_data: &[u8],
        traits: &VideoStreamTraits,
        first_decoder_index: u32,
        first_wrapped_set_index: i32,
    ) -> DecoderErrorOr<VideoDecoderInSet>,
}

#[derive(Clone, Copy)]
pub enum VideoDecoderSet {
    Registrations(&'static [VideoDecoderRegistration]),
    Delegated(DelegatedVideoDecoderSet),
    Wrapping(WrappingVideoDecoderSet),
}

// A selection fits in the index of a wrapping set's decoder, with the set in the bits above those of the decoder.
pub fn wrapped_decoder_index(wrapped: VideoDecoderSelection) -> u32 {
    (wrapped.set_index() as u32)
        .wrapping_mul(MAXIMUM_DECODER_COUNT_IN_SET)
        .wrapping_add(wrapped.decoder_index())
}

// Where a wrapping set starts looking for a decoder to wrap, given the first index of the wrapping set that it may use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WrappedDecoderPosition {
    pub set_index: i32,
    pub first_decoder_index: u32,
}

pub const fn first_wrapped_decoder_position(
    first_decoder_index: u32,
    first_wrapped_set_index: i32,
) -> WrappedDecoderPosition {
    let position = WrappedDecoderPosition {
        set_index: (first_decoder_index / MAXIMUM_DECODER_COUNT_IN_SET) as i32,
        first_decoder_index: first_decoder_index % MAXIMUM_DECODER_COUNT_IN_SET,
    };
    if position.set_index < first_wrapped_set_index {
        return WrappedDecoderPosition {
            set_index: first_wrapped_set_index,
            first_decoder_index: 0,
        };
    }
    position
}

// For the decoders of a set that this process hosts, including on behalf of a process that delegates to it.
pub fn video_decoder_set_capabilities(
    set: &[VideoDecoderRegistration],
    codec: &CodecQuery<'_>,
) -> Option<DecoderCapabilities> {
    for registration in set {
        let capabilities = registration.capabilities(codec);
        if capabilities.is_some() {
            return capabilities;
        }
    }
    None
}

pub fn create_video_decoder_in_set(
    set: &[VideoDecoderRegistration],
    codec: &CodecQuery<'_>,
    codec_initialization_data: &[u8],
    first_decoder_index: u32,
    search: DecoderSearch,
) -> DecoderErrorOr<VideoDecoderInSet> {
    let mut end_index = set.len();
    if search == DecoderSearch::OnlyAtIndex {
        end_index = end_index.min((first_decoder_index as usize).wrapping_add(1));
    }
    let mut decoder_index = first_decoder_index;
    while (decoder_index as usize) < end_index {
        let registration = &set[decoder_index as usize];
        if registration.capabilities(codec).is_none() {
            decoder_index = decoder_index.wrapping_add(1);
            continue;
        }
        let decoder_or_error = registration.create(codec.codec().codec_id(), codec_initialization_data);
        if let Err(error) = &decoder_or_error
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            decoder_index = decoder_index.wrapping_add(1);
            continue;
        }
        return Ok(VideoDecoderInSet {
            decoder: decoder_or_error?,
            index: decoder_index,
        });
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!(
            "No further decoder in the set can decode codec {}",
            codec.codec().codec_id()
        ),
    ))
}

#[cfg(test)]
#[allow(clippy::unnecessary_wraps)]
mod tests {
    use super::*;
    use crate::coded_frame::CodedFrame;
    use crate::color::color_metadata::ColorMetadata;
    use crate::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback};
    use crate::video_frame::VideoFrame;
    use ak::time::Duration;
    use std::sync::Arc;

    struct NamedDecoder(&'static str);

    impl VideoDecoder for NamedDecoder {
        fn set_storage_freed_callback(&mut self, _: Option<StorageFreedCallback>) {}
        fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}
        fn has_any_decode_in_progress(&self) -> bool {
            false
        }
        fn receive_coded_data(&mut self, _: &CodedFrame, _: DecodeIntent) -> DecoderErrorOr<()> {
            Ok(())
        }
        fn signal_end_of_stream(&mut self) {}
        fn take_next_output(&mut self, _: &ColorMetadata, _: Option<Duration>) -> DecoderErrorOr<Arc<VideoFrame>> {
            Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "No output",
            ))
        }
        fn flush(&mut self) {}
        fn name(&self) -> String {
            self.0.to_string()
        }
    }

    fn decodes_vp9(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        (codec.codec_id() == CodecID::VP9).then_some(DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        })
    }

    fn decodes_everything(_: &ParsedCodec) -> Option<DecoderCapabilities> {
        Some(DecoderCapabilities {
            smooth: false,
            power_efficient: true,
        })
    }

    fn create_first(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(NamedDecoder("first")))
    }

    fn create_unimplemented(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Not here",
        ))
    }

    fn create_failing(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Err(DecoderError::with_description(DecoderErrorCategory::Memory, "Failed"))
    }

    fn create_last(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(NamedDecoder("last")))
    }

    const SET: [VideoDecoderRegistration; 4] = [
        VideoDecoderRegistration::Functions {
            capabilities: decodes_vp9,
            create: create_first,
        },
        VideoDecoderRegistration::Functions {
            capabilities: decodes_everything,
            create: create_unimplemented,
        },
        VideoDecoderRegistration::Functions {
            capabilities: decodes_everything,
            create: create_last,
        },
        VideoDecoderRegistration::Functions {
            capabilities: decodes_everything,
            create: create_failing,
        },
    ];

    #[test]
    fn the_first_decoder_of_a_set_that_can_decode_the_codec_is_created() {
        let vp9 = ParsedCodec::new(CodecID::VP9);
        let h264 = ParsedCodec::new(CodecID::H264);
        assert_eq!(
            video_decoder_set_capabilities(&SET, &CodecQuery::new(&vp9)),
            Some(DecoderCapabilities {
                smooth: true,
                power_efficient: false
            })
        );
        assert_eq!(
            video_decoder_set_capabilities(&SET, &CodecQuery::new(&h264)),
            Some(DecoderCapabilities {
                smooth: false,
                power_efficient: true
            })
        );
        assert_eq!(video_decoder_set_capabilities(&SET[..1], &CodecQuery::new(&h264)), None);

        let created = |codec: &ParsedCodec, index: u32, search: DecoderSearch| {
            create_video_decoder_in_set(&SET, &CodecQuery::new(codec), &[], index, search)
                .map(|decoder| (decoder.decoder.name(), decoder.index))
                .map_err(|error| error.category())
        };
        assert_eq!(
            created(&vp9, 0, DecoderSearch::FromIndexOnward),
            Ok(("first".to_string(), 0))
        );
        // A decoder that is not implemented for the codec is passed over, as is one that cannot decode it.
        assert_eq!(
            created(&h264, 0, DecoderSearch::FromIndexOnward),
            Ok(("last".to_string(), 2))
        );
        assert_eq!(
            created(&vp9, 1, DecoderSearch::FromIndexOnward),
            Ok(("last".to_string(), 2))
        );
        assert_eq!(
            created(&vp9, 1, DecoderSearch::OnlyAtIndex),
            Err(DecoderErrorCategory::NotImplemented)
        );
        assert_eq!(
            created(&vp9, 2, DecoderSearch::OnlyAtIndex),
            Ok(("last".to_string(), 2))
        );
        // Any other failure to create a decoder ends the search.
        assert_eq!(
            created(&vp9, 3, DecoderSearch::FromIndexOnward),
            Err(DecoderErrorCategory::Memory)
        );
        assert_eq!(
            created(&vp9, 4, DecoderSearch::FromIndexOnward),
            Err(DecoderErrorCategory::NotImplemented)
        );
    }

    #[test]
    fn a_wrapped_selection_fits_in_a_decoder_index() {
        assert_eq!(wrapped_decoder_index(VideoDecoderSelection::new(0, 3)), 3);
        assert_eq!(wrapped_decoder_index(VideoDecoderSelection::new(2, 3)), (2 << 24) + 3);
        assert_eq!(
            first_wrapped_decoder_position((2 << 24) + 3, 1),
            WrappedDecoderPosition {
                set_index: 2,
                first_decoder_index: 3
            }
        );
        assert_eq!(
            first_wrapped_decoder_position(3, 1),
            WrappedDecoderPosition {
                set_index: 1,
                first_decoder_index: 0
            }
        );
    }
}
