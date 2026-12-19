/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_error::DecoderErrorOr;
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::DecodeIntent;
use std::collections::HashMap;

// Frames that FFmpeg never output, such as ones it drops for corruption, stop being kept once this many later ones
// have gone in.
const MAXIMUM_FRAMES_AWAITING_OUTPUT: u64 = 256;

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub timestamp: Duration,
    pub duration: Duration,
    pub intent: DecodeIntent,
    pub high_dynamic_range_metadata: ColorMetadata,
    // What the frame's coded data said of how alpha relates to colour, if anything.
    pub declared_alpha_type: Option<AlphaType>,
    // What the configuration says until the frame is taken, and from then on what holds for the frame. Frames
    // must be taken in the order they come out in.
    pub alpha_type: AlphaType,
}

struct FrameAwaitingOutput {
    frame: Frame,
    outputs_remaining: u8,
}

// FFmpeg returns each packet's timestamp with the frame decoded from it, so a video decoder hands it a key instead and
// keeps the frame's timing, intent and HDR metadata under that key until the frame comes out.
#[derive(Default)]
pub struct VideoFramesAwaitingOutput {
    next_key: u64,
    frames: HashMap<u64, FrameAwaitingOutput>,
    alpha_type_in_output_order: Option<AlphaType>,
    partially_output_key: Option<u64>,
}

impl VideoFramesAwaitingOutput {
    pub fn add(
        &mut self,
        coded_frame: &CodedFrame,
        bitstream_metadata: &VideoBitstreamMetadata,
        intent: DecodeIntent,
        pictures_output_for_frame: u8,
    ) -> DecoderErrorOr<u64> {
        let key = self.next_key;
        self.next_key = self.next_key.wrapping_add(1);
        if self.frames.len() as u64 >= MAXIMUM_FRAMES_AWAITING_OUTPUT {
            let mut stale_frame_count = self.frames.len();
            self.frames
                .retain(|frame_key, _| frame_key.wrapping_add(MAXIMUM_FRAMES_AWAITING_OUTPUT) > key);
            stale_frame_count = stale_frame_count.wrapping_sub(self.frames.len());
            if stale_frame_count > 0 {
                ak::dbgln!("FFmpeg: {} frames were never output", stale_frame_count);
            }
        }
        libmedia_rust::decoder_try_alloc!(self.frames.try_reserve(1));
        self.frames.insert(
            key,
            FrameAwaitingOutput {
                frame: Frame {
                    timestamp: coded_frame.presentation_timestamp(),
                    duration: coded_frame.duration(),
                    intent,
                    high_dynamic_range_metadata: bitstream_metadata.high_dynamic_range_metadata,
                    declared_alpha_type: bitstream_metadata.declared_alpha_type,
                    alpha_type: bitstream_metadata.alpha_type_of_configuration,
                },
                outputs_remaining: pictures_output_for_frame.max(1),
            },
        );
        Ok(key)
    }

    // Only the last picture output for a frame takes it, since that is the one to display.
    pub fn take(&mut self, key: i64) -> Option<Frame> {
        let key = key as u64;
        if let Some(stale_key) = self.partially_output_key.take_if(|partial_key| *partial_key != key)
            && self.frames.remove(&stale_key).is_some()
        {
            ak::dbgln!("FFmpeg: A frame was dropped for outputting fewer pictures than it shows");
        }

        let Some(awaiting_frame) = self.frames.get_mut(&key) else {
            ak::dbgln!("FFmpeg: Dropping a frame whose timing was forgotten");
            return None;
        };
        if awaiting_frame.outputs_remaining > 1 {
            awaiting_frame.outputs_remaining = awaiting_frame.outputs_remaining.wrapping_sub(1);
            self.partially_output_key = Some(key);
            return None;
        }
        self.partially_output_key = None;

        let mut frame = self.frames.remove(&key).unwrap().frame;
        if frame.declared_alpha_type.is_some() {
            self.alpha_type_in_output_order = frame.declared_alpha_type;
        }
        frame.alpha_type = self.alpha_type_in_output_order.unwrap_or(frame.alpha_type);
        Some(frame)
    }

    pub fn size(&self) -> usize {
        self.frames.len()
    }

    pub fn flush(&mut self) {
        self.frames.clear();
        self.alpha_type_in_output_order = None;
        self.partially_output_key = None;
    }
}

#[cfg(test)]
mod tests;
