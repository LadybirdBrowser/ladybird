/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codecs::h265::BaseLayerRestriction;
use libmedia_rust::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::DecoderErrorOr;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;

// What a video decoder is given with each frame in place of reading the frame's bitstream itself. One follows the
// frames given to one decoder, in decoding order.
pub struct VideoBitstreamAnalysis {
    metadata_tracker: VideoBitstreamMetadataTracker,
    base_layer_restriction: Option<BaseLayerRestriction>,
}

pub struct AnalyzedFrame {
    pub bitstream_metadata: VideoBitstreamMetadata,
    // A copy of the frame whose video parameter sets declare the base layer alone, if any of them needed restricting.
    pub restricted_frame: Option<CodedFrame>,
}

impl VideoBitstreamAnalysis {
    pub fn new(
        codec_id: CodecID,
        codec_initialization_data: &[u8],
        restricts_to_base_layer: bool,
    ) -> DecoderErrorOr<Self> {
        let mut base_layer_restriction = None;
        if restricts_to_base_layer {
            let mut restriction = BaseLayerRestriction::default();
            libmedia_rust::decoder_try_alloc!(restriction.restricted_configuration(codec_initialization_data));
            base_layer_restriction = Some(restriction);
        }
        Ok(Self {
            metadata_tracker: VideoBitstreamMetadataTracker::new(codec_id, codec_initialization_data),
            base_layer_restriction,
        })
    }

    pub fn analyze(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<AnalyzedFrame> {
        self.metadata_tracker.apply_coded_frame(coded_frame);
        let bitstream_metadata = VideoBitstreamMetadata::of_latest_frame(&self.metadata_tracker);
        let mut restricted_frame = None;
        if let Some(restriction) = &mut self.base_layer_restriction {
            restricted_frame = libmedia_rust::decoder_try_alloc!(restriction.restricted_frame(coded_frame));
        }
        Ok(AnalyzedFrame {
            bitstream_metadata,
            restricted_frame,
        })
    }

    pub fn restricts_to_base_layer(&self) -> bool {
        self.base_layer_restriction.is_some()
    }

    // As a decoder's flush calls for.
    pub fn forget_stream(&mut self) {
        self.metadata_tracker.forget_stream();
    }
}

#[cfg(test)]
mod tests;
