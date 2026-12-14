/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv_video_decoder::VideoFramePool;
use ak::time::Duration;
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{
    DecodeCompletedCallback, DecodeCompletion, DecodeIntent, StorageFreedCallback, VideoDecoder,
};
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
use libmedia_rust::video_frame::VideoFrame;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Clone, Copy)]
struct WithheldOutput {
    timestamp: Duration,
    duration: Duration,
}

#[derive(Default)]
struct WithheldOutputsState {
    withheld: VecDeque<WithheldOutput>,
    released: VecDeque<WithheldOutput>,
    decode_completed_callback: Option<DecodeCompletedCallback>,
    caller_is_waiting_for_output: bool,
    handed_out_count: usize,
    output_index_that_loses_state: Option<usize>,
    loses_state_at_end_of_stream: bool,
    state_was_lost: bool,
}

// The outputs that a WithholdingVideoDecoder has finished but not handed out yet. A test releases them one at a time,
// from whichever thread it likes, the way a decoder running on threads of its own finishes frames.
#[derive(Default)]
pub struct WithheldOutputs {
    mutex: Mutex<WithheldOutputsState>,
    released_changed: Condvar,
    withheld_changed: Condvar,
    caller_wait_changed: Condvar,
}

impl WithheldOutputs {
    pub fn create() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn release_next(&self) -> bool {
        let mut state = self.mutex.lock().unwrap();
        let Some(output) = state.withheld.pop_front() else {
            return false;
        };
        state.released.push_back(output);
        self.released_changed.notify_all();
        if !state.caller_is_waiting_for_output
            && let Some(decode_completed_callback) = &state.decode_completed_callback
        {
            decode_completed_callback(DecodeCompletion::ProducedOutput);
        }
        true
    }

    // The decoder reports that it lost its state once, instead of handing out the output at this index.
    pub fn lose_state_instead_of_handing_out_output(&self, output_index: usize) {
        let mut state = self.mutex.lock().unwrap();
        state.output_index_that_loses_state = Some(output_index);
    }

    // The decoder reports that it lost its state once, instead of reporting the end of the stream.
    pub fn lose_state_at_end_of_stream(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.loses_state_at_end_of_stream = true;
    }

    pub fn state_was_lost(&self) -> bool {
        let state = self.mutex.lock().unwrap();
        state.state_was_lost
    }

    pub fn withheld_count(&self) -> usize {
        let state = self.mutex.lock().unwrap();
        state.withheld.len()
    }

    pub fn wait_until_withheld_count_reaches(&self, count: usize, timeout: Duration) -> bool {
        let state = self.mutex.lock().unwrap();
        !self
            .withheld_changed
            .wait_timeout_while(state, timeout.to_std_duration(), |state| state.withheld.len() < count)
            .unwrap()
            .1
            .timed_out()
    }

    pub fn wait_until_the_caller_waits_for_output(&self, timeout: Duration) -> bool {
        let state = self.mutex.lock().unwrap();
        !self
            .caller_wait_changed
            .wait_timeout_while(state, timeout.to_std_duration(), |state| {
                !state.caller_is_waiting_for_output
            })
            .unwrap()
            .1
            .timed_out()
    }

    fn wait_for_a_release<'a>(
        &self,
        mut state: MutexGuard<'a, WithheldOutputsState>,
    ) -> MutexGuard<'a, WithheldOutputsState> {
        state.caller_is_waiting_for_output = true;
        self.caller_wait_changed.notify_all();
        state = self.released_changed.wait(state).unwrap();
        state.caller_is_waiting_for_output = false;
        state
    }
}

static WITHHELD_OUTPUTS_FOR_NEW_DECODERS: Mutex<Option<Arc<WithheldOutputs>>> = Mutex::new(None);

// Produces a blank frame for every coded frame it is given, and withholds each one until the test releases it.
pub struct WithholdingVideoDecoder {
    withheld_outputs: Arc<WithheldOutputs>,
    frame_pool: VideoFramePool,
    reached_end_of_stream: bool,
}

impl WithholdingVideoDecoder {
    pub const FRAME_SIZE: Size<u32> = Size::new(16, 16);
    pub const MAXIMUM_WITHHELD_OUTPUTS: usize = 4;

    // Decoders created while this is set withhold their outputs there; the installed registration is skipped otherwise.
    pub fn set_withheld_outputs_for_new_decoders(withheld_outputs: Option<Arc<WithheldOutputs>>) {
        let mut withheld_outputs_for_new_decoders = WITHHELD_OUTPUTS_FOR_NEW_DECODERS.lock().unwrap();
        *withheld_outputs_for_new_decoders = withheld_outputs;
    }

    pub fn registrations() -> &'static [VideoDecoderRegistration] {
        static REGISTRATIONS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
            capabilities: WithholdingVideoDecoder::capabilities,
            create: WithholdingVideoDecoder::create,
        }];
        &REGISTRATIONS
    }

    fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
            return None;
        }
        let withheld_outputs_for_new_decoders = WITHHELD_OUTPUTS_FOR_NEW_DECODERS.lock().unwrap();
        withheld_outputs_for_new_decoders.as_ref()?;
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        })
    }

    fn create(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        let withheld_outputs = {
            let withheld_outputs_for_new_decoders = WITHHELD_OUTPUTS_FOR_NEW_DECODERS.lock().unwrap();
            withheld_outputs_for_new_decoders.clone()
        };
        let Some(withheld_outputs) = withheld_outputs else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No test is withholding outputs",
            ));
        };
        Ok(Box::new(WithholdingVideoDecoder {
            withheld_outputs,
            frame_pool: VideoFramePool::create().unwrap(),
            reached_end_of_stream: false,
        }))
    }
}

impl Drop for WithholdingVideoDecoder {
    fn drop(&mut self) {
        let mut state = self.withheld_outputs.mutex.lock().unwrap();
        state.decode_completed_callback = None;
    }
}

impl VideoDecoder for WithholdingVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.frame_pool.set_slot_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        let mut state = self.withheld_outputs.mutex.lock().unwrap();
        state.decode_completed_callback = callback;
    }

    fn has_any_decode_in_progress(&self) -> bool {
        let state = self.withheld_outputs.mutex.lock().unwrap();
        !state.withheld.is_empty() || !state.released.is_empty()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        if intent == DecodeIntent::Reference {
            return Ok(());
        }
        let mut state = self.withheld_outputs.mutex.lock().unwrap();
        // A device decoding as many frames as it can at once takes the next one only when one of them finishes.
        while state.withheld.len() >= Self::MAXIMUM_WITHHELD_OUTPUTS {
            state = self.withheld_outputs.wait_for_a_release(state);
        }
        state.withheld.push_back(WithheldOutput {
            timestamp: coded_frame.presentation_timestamp(),
            duration: coded_frame.duration(),
        });
        self.withheld_outputs.withheld_changed.notify_all();
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.reached_end_of_stream = true;
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        _: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let mut state = self.withheld_outputs.mutex.lock().unwrap();
        // Draining waits for the withheld outputs, as a decoder waits for its device to finish them, and so does
        // holding as many as a device would decode at once.
        let reached_end_of_stream = self.reached_end_of_stream;
        let must_wait_for_a_release = |state: &WithheldOutputsState| {
            if !state.released.is_empty() || state.withheld.is_empty() {
                return false;
            }
            reached_end_of_stream || state.withheld.len() >= Self::MAXIMUM_WITHHELD_OUTPUTS
        };
        while must_wait_for_a_release(&state) {
            state = self.withheld_outputs.wait_for_a_release(state);
        }
        if state.released.is_empty() {
            if self.reached_end_of_stream {
                if std::mem::replace(&mut state.loses_state_at_end_of_stream, false) {
                    state.state_was_lost = true;
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::NeedsResubmission,
                        "The decoder lost its state",
                    ));
                }
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "Every withheld output has been taken",
                ));
            }
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "No withheld output has been released",
            ));
        }

        if state.output_index_that_loses_state == Some(state.handed_out_count) {
            state.output_index_that_loses_state = None;
            state.state_was_lost = true;
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsResubmission,
                "The decoder lost its state",
            ));
        }

        let byte_count = (Self::FRAME_SIZE.width() * Self::FRAME_SIZE.height() * 3 / 2) as usize;
        let Some(acquired_buffer) = self.frame_pool.try_acquire(byte_count) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video frame slot is held elsewhere",
            ));
        };

        let output = state.released.pop_front().unwrap();
        state.handed_out_count += 1;
        Ok(Arc::new(VideoFrame::new(
            output.timestamp,
            output.duration,
            Self::FRAME_SIZE,
            8,
            Subsampling::yuv420(),
            *container_color_metadata,
            acquired_buffer.into_storage(),
            None,
        )))
    }

    fn flush(&mut self) {
        self.reached_end_of_stream = false;
        let mut state = self.withheld_outputs.mutex.lock().unwrap();
        state.withheld.clear();
        state.released.clear();
    }

    fn name(&self) -> String {
        "Withholding test decoder".to_string()
    }
}
