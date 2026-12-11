/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::coded_frame::CodedFrame;
use crate::color::color_metadata::ColorMetadata;
use crate::decoder_error::DecoderErrorOr;
use crate::video_bitstream_metadata::VideoBitstreamMetadata;
use crate::video_frame::VideoFrame;
use ak::time::Duration;
use libipc_rust::wire::{Decode, Encode};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum DecodeIntent {
    Reference,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DecodeCompletion {
    // A frame or a failure is ready for take_next_output().
    ProducedOutput,
    ProducedNothing,
}

pub type StorageFreedCallback = Box<dyn Fn() + Send + Sync>;
pub type DecodeCompletedCallback = Box<dyn Fn(DecodeCompletion) + Send + Sync>;

pub trait VideoDecoder: Send {
    // Both callbacks are installed before any coded data is received, and run on whichever thread frees the storage
    // or finishes the decode.
    // Called without the decoder's locks held.
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>);
    // Called when a decode finishes while no take_next_output() call is waiting for it, so that a caller blocked
    // elsewhere knows to come back. Decoders whose decodes are complete by the time receive_coded_data() returns
    // never call it. It may be called with the decoder's locks held, so it must not call into the decoder.
    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>);
    // Returns whether output is ready to be taken or may still arrive without more coded data. The decode completed
    // callback is called when a decode finishing makes this stop returning true.
    fn has_any_decode_in_progress(&self) -> bool;

    // An H.265 decoder that answers true is given frames, and new configurations with them, whose video parameter sets
    // declare the base layer alone.
    fn restricts_to_base_layer(&self) -> bool {
        false
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()>;
    // The caller has read the frame's bitstream metadata. If this decoder restricts to the base layer, the frame is
    // already restricted. A decoder that reads the bitstream itself may ignore the metadata.
    fn receive_analyzed_coded_data(
        &mut self,
        coded_frame: &CodedFrame,
        bitstream_metadata: &VideoBitstreamMetadata,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        let _ = bitstream_metadata;
        self.receive_coded_data(coded_frame, intent)
    }
    fn signal_end_of_stream(&mut self);

    // Callers may pass the optional target parameter to indicate the timestamp past which they need output. This
    // allows reordered codecs to produce a seek-resolving frame without filling the reorder queue first.
    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>>;

    fn flush(&mut self);

    // Describes the implementation that decodes, for people diagnosing playback.
    fn name(&self) -> String;
}
