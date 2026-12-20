/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv::RawYUVFormat;
use ak::time::Duration;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::frame_plane_layout;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::collections::VecDeque;
use std::sync::Arc;

#[cfg(any(not(test), cpp_media_libraries))]
pub(crate) use libmediadecoders_rust::ffi::{AcquiredSlot, VideoFramePool};
// Unit tests that are built without the C++ libraries cannot reach the pool, which is C++.
#[cfg(all(test, not(cpp_media_libraries)))]
pub(crate) use crate::tests::video_frame_pool_stand_in::{
    AcquiredSlotStandIn as AcquiredSlot, VideoFramePoolStandIn as VideoFramePool,
};

struct PendingFrame {
    timestamp: Duration,
    duration: Duration,
    format: RawYUVFormat,
    data: Box<[u8]>,
    picture_storage: Option<Arc<VideoFrameStorage>>,
}

// The bytes that a storage's buffer holds, which are none for a surface.
fn buffer_size_of(storage: &VideoFrameStorage) -> u64 {
    match storage.pixel_mapping() {
        Some(mapping) => mapping.len() as u64,
        None => storage.pixel_buffer().map_or(0, AnonymousBuffer::size),
    }
}

// Hands out raw YUV frames as they are, copied into frame buffers unless they are in one already.
pub struct RawYUVVideoDecoder {
    format: RawYUVFormat,
    frame_pool: VideoFramePool,
    pending_frames: VecDeque<PendingFrame>,
    reached_end_of_stream: bool,
}

impl RawYUVVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if codec.codec_id() != CodecID::RawYUV {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    }

    pub fn create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        if codec_id != CodecID::RawYUV {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("Raw YUV decoder can't decode {codec_id}"),
            ));
        }
        let format = match RawYUVFormat::from_configuration(codec_initialization_data) {
            Ok(format) => format,
            Err(error) => {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("Invalid raw YUV configuration: {error}"),
                ));
            }
        };
        let frame_pool = libmedia_rust::decoder_try_alloc!(VideoFramePool::create());
        Ok(Box::new(RawYUVVideoDecoder::new(format, frame_pool)))
    }

    fn new(format: RawYUVFormat, frame_pool: VideoFramePool) -> Self {
        Self {
            format,
            frame_pool,
            pending_frames: VecDeque::new(),
            reached_end_of_stream: false,
        }
    }
}

impl VideoDecoder for RawYUVVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.frame_pool.set_slot_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}

    fn has_any_decode_in_progress(&self) -> bool {
        !self.pending_frames.is_empty()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            match RawYUVFormat::from_configuration(configuration) {
                Ok(format) => self.format = format,
                Err(error) => {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Invalid raw YUV configuration: {error}"),
                    ));
                }
            }
        }

        // Every raw frame stands alone, so one that is only a reference needs nothing done.
        if intent == DecodeIntent::Reference {
            return Ok(());
        }

        let layout = libmedia_rust::decoder_try_alloc!(frame_plane_layout(
            self.format.size,
            self.format.bit_depth,
            self.format.subsampling,
            false
        ));
        // A picture that is in a frame's storage already is handed out as it is.
        let picture_storage = coded_frame.picture_storage().cloned();
        let mut data = Box::default();
        if let Some(picture_storage) = &picture_storage {
            if buffer_size_of(picture_storage) < layout.total_byte_count as u64 {
                return Err(DecoderError::corrupted("Raw YUV picture does not fit its storage"));
            }
        } else {
            if !coded_frame.data().is_empty() && coded_frame.data().len() != layout.total_byte_count {
                return Err(DecoderError::corrupted("Raw YUV frame is not the size of its planes"));
            }
            data = try_copy_bytes(coded_frame.data())?;
        }
        self.pending_frames.push_back(PendingFrame {
            timestamp: coded_frame.presentation_timestamp(),
            duration: coded_frame.duration(),
            format: self.format,
            data,
            picture_storage,
        });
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
        let Some(pending) = self.pending_frames.front() else {
            if self.reached_end_of_stream {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "Every raw frame has been taken",
                ));
            }
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "No raw frame is waiting",
            ));
        };

        let storage = match &pending.picture_storage {
            Some(picture_storage) => picture_storage.clone(),
            None => {
                let layout = libmedia_rust::decoder_try_alloc!(frame_plane_layout(
                    pending.format.size,
                    pending.format.bit_depth,
                    pending.format.subsampling,
                    false
                ));
                // Only a slot that is held now can be freed to let a later acquire succeed.
                let any_slot_was_held = self.frame_pool.held_slot_count() > 0;
                let Some(mut acquired_slot) = self.frame_pool.try_acquire(layout.total_byte_count) else {
                    if !any_slot_was_held {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::Memory,
                            "Could not allocate a video frame slot",
                        ));
                    }
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::TryAgain,
                        "Every video frame slot is held elsewhere",
                    ));
                };

                if pending.data.is_empty() {
                    // SAFETY: The slot's bytes are mapped for writing for as long as the slot is held.
                    unsafe {
                        pending
                            .format
                            .fill_with_black(acquired_slot.as_mut_ptr(), acquired_slot.size());
                    }
                } else {
                    acquired_slot.copy_from(0, &pending.data);
                }
                acquired_slot.into_storage()
            }
        };

        let mut color_metadata = ColorMetadata {
            cicp: pending.format.cicp,
            ..ColorMetadata::default()
        };
        color_metadata.adopt_specified_values(container_color_metadata);
        let frame = Arc::new(VideoFrame::new(
            pending.timestamp,
            pending.duration,
            pending.format.size.to_type(),
            pending.format.bit_depth,
            pending.format.subsampling,
            color_metadata,
            storage,
            None,
        ));
        self.pending_frames.pop_front();
        Ok(frame)
    }

    fn flush(&mut self) {
        self.pending_frames.clear();
        self.reached_end_of_stream = false;
    }

    fn name(&self) -> String {
        "Raw YUV".to_string()
    }
}

#[cfg(test)]
pub(crate) mod tests;
