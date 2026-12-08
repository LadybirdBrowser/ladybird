/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder::{
    DecodeCompletedCallback, DecodeCompletion, DecodeIntent, StorageFreedCallback, VideoDecoder,
};
use libmedia_rust::video_frame::VideoFrame;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

pub struct Output {
    pub color: Arc<VideoFrame>,
    // Null for a frame whose coded data came without alpha, or whose alpha was never decoded.
    pub alpha: Option<Arc<VideoFrame>>,
}

// The end of a decoder's stream, or its need for more input or another try.
struct StoppedFor {
    error: DecoderError,
}

struct ColorFrameAwaitingAlpha {
    frame: Arc<VideoFrame>,
    was_submitted_with_alpha: bool,
}

// Decodes a stream whose alpha is coded as a second stream of pictures, with one decoder for each. The frames of the
// two are matched up by their timestamps.
pub struct PairedVideoDecoders {
    color_decoder: Box<dyn VideoDecoder>,
    alpha_decoder: Box<dyn VideoDecoder>,

    // Only the caller's thread uses these.
    color_frames_awaiting_alpha: VecDeque<ColorFrameAwaitingAlpha>,
    alpha_frames_awaiting_color: VecDeque<Arc<VideoFrame>>,
    // Whether each frame submitted for output that has not come out had alpha, by timestamp. Frames of one timestamp
    // are in the order they were submitted in.
    submitted_frames_had_alpha: HashMap<i64, Vec<bool>>,
}

impl PairedVideoDecoders {
    pub fn new(color_decoder: Box<dyn VideoDecoder>, alpha_decoder: Box<dyn VideoDecoder>) -> Self {
        Self {
            color_decoder,
            alpha_decoder,
            color_frames_awaiting_alpha: VecDeque::new(),
            alpha_frames_awaiting_color: VecDeque::new(),
            submitted_frames_had_alpha: HashMap::new(),
        }
    }

    pub fn color_decoder(&self) -> &dyn VideoDecoder {
        &*self.color_decoder
    }

    pub fn alpha_decoder(&self) -> &dyn VideoDecoder {
        &*self.alpha_decoder
    }

    // These behave as the same functions of a decoder do, for the two decoders together.
    pub fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        let shared: Option<Arc<dyn Fn() + Send + Sync>> = callback.map(Arc::from);
        for decoder in [&mut self.color_decoder, &mut self.alpha_decoder] {
            let shared = shared.clone();
            decoder.set_storage_freed_callback(Some(Box::new(move || {
                if let Some(callback) = &shared {
                    callback();
                }
            })));
        }
    }

    pub fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        let shared: Option<Arc<dyn Fn(DecodeCompletion) + Send + Sync>> = callback.map(Arc::from);
        for decoder in [&mut self.color_decoder, &mut self.alpha_decoder] {
            let shared = shared.clone();
            decoder.set_decode_completed_callback(Some(Box::new(move |completion: DecodeCompletion| {
                if let Some(callback) = &shared {
                    callback(completion);
                }
            })));
        }
    }

    pub fn has_any_decode_in_progress(&self) -> bool {
        let Some(color_frame_awaiting_alpha) = self.color_frames_awaiting_alpha.front() else {
            return self.color_decoder.has_any_decode_in_progress();
        };
        // A frame is only handed out once it is known what alpha it has, which the alpha decoder may yet say.
        if !color_frame_awaiting_alpha.was_submitted_with_alpha {
            return true;
        }
        self.color_decoder.has_any_decode_in_progress()
            || !self.alpha_frames_awaiting_color.is_empty()
            || self.alpha_decoder.has_any_decode_in_progress()
    }

    // A frame submitted without alpha is handed out without an alpha frame.
    pub fn receive_coded_data(
        &mut self,
        color: &CodedFrame,
        alpha: Option<&CodedFrame>,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        // The alpha goes first. If its decoder refuses it, the colour decoder has not taken a frame that the decoder
        // replacing the pair is given again.
        let timestamp = color.presentation_timestamp();
        if let Some(alpha) = alpha {
            self.alpha_decoder.receive_coded_data(alpha, intent)?;
        }
        self.color_decoder.receive_coded_data(color, intent)?;
        if intent == DecodeIntent::Output {
            self.submitted_frames_had_alpha
                .entry(timestamp.to_nanoseconds())
                .or_default()
                .push(alpha.is_some());
        }
        Ok(())
    }

    pub fn signal_end_of_stream(&mut self) {
        self.color_decoder.signal_end_of_stream();
        self.alpha_decoder.signal_end_of_stream();
    }

    pub fn flush(&mut self) {
        self.color_decoder.flush();
        self.alpha_decoder.flush();
        self.color_frames_awaiting_alpha.clear();
        self.alpha_frames_awaiting_color.clear();
        self.submitted_frames_had_alpha.clear();
    }

    // Takes every frame a decoder has ready. Fails with any error other than those that StoppedFor holds.
    fn take_ready_frames(
        decoder: &mut dyn VideoDecoder,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
        take_frame: &mut dyn FnMut(Arc<VideoFrame>),
    ) -> DecoderErrorOr<StoppedFor> {
        loop {
            let error = match decoder.take_next_output(container_color_metadata, target) {
                Ok(frame) => {
                    take_frame(frame);
                    continue;
                }
                Err(error) => error,
            };
            if [
                DecoderErrorCategory::EndOfStream,
                DecoderErrorCategory::NeedsMoreInput,
                DecoderErrorCategory::TryAgain,
            ]
            .contains(&error.category())
            {
                return Ok(StoppedFor { error });
            }
            return Err(error);
        }
    }

    // Whether the frame that came out with the timestamp was submitted with alpha.
    fn take_record_of_submitted_frame(
        submitted_frames_had_alpha: &mut HashMap<i64, Vec<bool>>,
        timestamp: Duration,
    ) -> bool {
        let key = timestamp.to_nanoseconds();
        // A frame that was submitted with no record of it here is taken to have alpha, which it is then matched to.
        let mut was_submitted_with_alpha = true;
        if let Some(submitted) = submitted_frames_had_alpha.get_mut(&key) {
            // A frame that is never handed out, as a hidden one is not, may share the timestamp of one that is. It
            // leaves its record behind, so a record of alpha is taken ahead of one of none.
            let index_with_alpha = submitted.iter().position(|&had_alpha| had_alpha);
            was_submitted_with_alpha = submitted.remove(index_with_alpha.unwrap_or(0));
            if submitted.is_empty() {
                submitted_frames_had_alpha.remove(&key);
            }
        }
        // Frames come out in the order of their timestamps, so those from before this one never will.
        submitted_frames_had_alpha.retain(|&submitted_timestamp, _| submitted_timestamp >= key);
        was_submitted_with_alpha
    }

    pub fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Output> {
        // Every frame that either decoder has ready is taken, so that neither is kept from taking more coded data by a
        // frame that waits on the other decoder.
        let alpha_frames_awaiting_color = &mut self.alpha_frames_awaiting_color;
        let alpha_decoder_stopped_for = Self::take_ready_frames(
            &mut *self.alpha_decoder,
            &ColorMetadata::default(),
            target,
            &mut |frame| {
                alpha_frames_awaiting_color.push_back(frame);
            },
        )?;
        let color_frames_awaiting_alpha = &mut self.color_frames_awaiting_alpha;
        let submitted_frames_had_alpha = &mut self.submitted_frames_had_alpha;
        let color_decoder_stopped_for = Self::take_ready_frames(
            &mut *self.color_decoder,
            container_color_metadata,
            target,
            &mut |frame| {
                let was_submitted_with_alpha =
                    Self::take_record_of_submitted_frame(submitted_frames_had_alpha, frame.timestamp());
                color_frames_awaiting_alpha.push_back(ColorFrameAwaitingAlpha {
                    frame,
                    was_submitted_with_alpha,
                });
            },
        )?;

        let Some(color_frame_awaiting_alpha) = self.color_frames_awaiting_alpha.front() else {
            return Err(color_decoder_stopped_for.error);
        };

        if !color_frame_awaiting_alpha.was_submitted_with_alpha {
            return Ok(self.hand_out(None));
        }

        let color_timestamp = color_frame_awaiting_alpha.frame.timestamp();
        while let Some(alpha_frame_awaiting_color) = self.alpha_frames_awaiting_color.front() {
            let alpha_timestamp = alpha_frame_awaiting_color.timestamp();
            if alpha_timestamp == color_timestamp {
                let alpha = self.alpha_frames_awaiting_color.pop_front();
                return Ok(self.hand_out(alpha));
            }
            // An alpha frame from after this frame is kept for the frame it belongs to, and one from before it belongs
            // to a frame that was never handed out.
            if alpha_timestamp > color_timestamp {
                return Ok(self.hand_out(None));
            }
            let _ = self.alpha_frames_awaiting_color.pop_front();
        }

        // An alpha stream that ends early leaves the frames after it without alpha.
        if alpha_decoder_stopped_for.error.category() == DecoderErrorCategory::EndOfStream {
            return Ok(self.hand_out(None));
        }
        Err(alpha_decoder_stopped_for.error)
    }

    fn hand_out(&mut self, alpha: Option<Arc<VideoFrame>>) -> Output {
        Output {
            color: self.color_frames_awaiting_alpha.pop_front().unwrap().frame,
            alpha,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
