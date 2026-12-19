/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2024, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::{AcquiredSlot, VideoFramePool};
use crate::ffmpeg::ffmpeg_decoder_shim::{
    FFmpegDecoderOptions, FFmpegDecoderSession, FFmpegLibrary, FFmpegPixelFormat, FFmpegStatus, FFmpegVideoFrame,
    decodes_h265_alpha_layers,
};
use crate::ffmpeg::ffmpeg_helpers::{
    ffmpeg_decoder_name, hardware_concurrency, hexadecimal_with_sign, send_coded_frame,
};
use crate::ffmpeg::video_frames_awaiting_output::{Frame, VideoFramesAwaitingOutput};
use crate::video_bitstream_analysis::VideoBitstreamAnalysis;
use ak::time::Duration;
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::h265::BaseLayerRestriction;
use libmedia_rust::codecs::vp9;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use libmedia_rust::gfx::{AlphaType, IntSize, Size};
use libmedia_rust::limits::MAX_VIDEO_FRAME_AREA;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::{FramePlaneLayout, frame_plane_layout};
use std::sync::Arc;

// FFmpeg's libopenh264 wrapper has no flush callback. Its reference pictures and end-of-stream state survive
// avcodec_flush_buffers(), so the next keyframe after a seek needs a fresh decoder.
struct OpenH264State {
    library: FFmpegLibrary,
    configuration: Box<[u8]>,
    needs_reopen: bool,
}

pub struct FFmpegVideoDecoder {
    name: String,
    decodes_alpha_layers: bool,
    session: FFmpegDecoderSession,
    openh264: Option<OpenH264State>,
    frame_pool: VideoFramePool,
    pending_frame: Option<Frame>,
    frames_awaiting_output: VideoFramesAwaitingOutput,
    bitstream_analysis: VideoBitstreamAnalysis,
}

impl FFmpegVideoDecoder {
    pub fn capabilities_of_library(library: FFmpegLibrary, codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
            return None;
        }
        if !library.has_decoder(codec.codec_id()) {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        })
    }

    pub fn try_create_with_library(
        library: FFmpegLibrary,
        codec_id: CodecID,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<FFmpegVideoDecoder> {
        Self::try_create_with_library_and_alpha_layers(
            library,
            codec_id,
            codec_initialization_data,
            decodes_h265_alpha_layers(),
        )
    }

    fn try_create_with_library_and_alpha_layers(
        library: FFmpegLibrary,
        codec_id: CodecID,
        codec_initialization_data: &[u8],
        decodes_h265_alpha_layers: bool,
    ) -> DecoderErrorOr<FFmpegVideoDecoder> {
        let mut base_layer_restriction = None;
        if codec_id == CodecID::H265 && !decodes_h265_alpha_layers {
            base_layer_restriction = Some(BaseLayerRestriction::default());
        }

        let mut configuration_for_ffmpeg = codec_initialization_data;
        let mut restricted_configuration = None;
        if let Some(restriction) = &mut base_layer_restriction {
            restricted_configuration =
                libmedia_rust::decoder_try_alloc!(restriction.restricted_configuration(codec_initialization_data));
        }
        if let Some(restricted_configuration) = &restricted_configuration {
            configuration_for_ffmpeg = restricted_configuration;
        }
        let session = Self::create_session(library, codec_id, configuration_for_ffmpeg)?;
        let mut openh264 = None;
        if codec_id == CodecID::H264 && library.uses_openh264() {
            openh264 = Some(OpenH264State {
                library,
                configuration: try_copy_bytes(configuration_for_ffmpeg)?,
                needs_reopen: false,
            });
        }

        let frame_pool = match VideoFramePool::create() {
            Ok(frame_pool) => frame_pool,
            Err(error) => {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Memory,
                    format_args!("Failed to create a video frame pool: {error}"),
                ));
            }
        };

        let bitstream_analysis =
            VideoBitstreamAnalysis::new(codec_id, codec_initialization_data, base_layer_restriction.is_some())?;
        Ok(FFmpegVideoDecoder {
            name: ffmpeg_decoder_name(library, "Software", codec_id),
            decodes_alpha_layers: codec_id == CodecID::H265 && base_layer_restriction.is_none(),
            session,
            openh264,
            frame_pool,
            pending_frame: None,
            frames_awaiting_output: VideoFramesAwaitingOutput::default(),
            bitstream_analysis,
        })
    }

    fn create_session(
        library: FFmpegLibrary,
        codec_id: CodecID,
        configuration: &[u8],
    ) -> DecoderErrorOr<FFmpegDecoderSession> {
        let options = FFmpegDecoderOptions {
            thread_count: hardware_concurrency().min(4),
            // Frame threading and dav1d's frame delay hold decoded frames back until more coded data arrives.
            decodes_with_low_delay: true,
            limits_pixel_count: true,
            max_pixel_count: MAX_VIDEO_FRAME_AREA as i64,
            ..FFmpegDecoderOptions::default()
        };

        FFmpegDecoderSession::create(library, codec_id, configuration, &options).map_err(|result| {
            match result.status() {
                FFmpegStatus::DecoderNotFound => DecoderError::format(
                    DecoderErrorCategory::NotImplemented,
                    format_args!("Could not find FFmpeg decoder for codec {codec_id}"),
                ),
                FFmpegStatus::CodecContextAllocationFailed => DecoderError::format(
                    DecoderErrorCategory::Memory,
                    format_args!("Failed to allocate FFmpeg codec context for codec {codec_id}"),
                ),
                FFmpegStatus::CodecOpenFailed => DecoderError::format(
                    DecoderErrorCategory::Unknown,
                    format_args!("Unknown error occurred when opening FFmpeg codec {codec_id}"),
                ),
                _ => result.to_decoder_error(),
            }
        })
    }

    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        Self::capabilities_of_library(FFmpegLibrary::bundled(), codec)
    }

    pub fn try_create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(Self::try_create_with_library(
            FFmpegLibrary::bundled(),
            codec_id,
            codec_initialization_data,
        )?))
    }

    fn copy_pending_frame_into(
        &self,
        video_frame: &FFmpegVideoFrame,
        acquired_slot: &mut AcquiredSlot,
        layout: &FramePlaneLayout,
        bit_depth: u8,
        subsampling: Subsampling,
        has_alpha: bool,
    ) -> DecoderErrorOr<()> {
        let size = Size::<u32>::new(video_frame.width as u32, video_frame.height as u32);
        let y_plane_size = size;
        let uv_plane_size = subsampling.subsampled_size(size);

        let buffers = [
            (0, layout.y_size),
            (layout.u_offset, layout.u_size),
            (layout.v_offset, layout.v_size),
            (layout.alpha_offset, layout.alpha_size),
        ];
        let plane_sizes = [y_plane_size, uv_plane_size, uv_plane_size, y_plane_size];
        let mut plane_count = 3;
        if has_alpha {
            plane_count = 4;
        }

        let component_size: usize = if bit_depth <= 8 { 1 } else { 2 };

        let pixel_format = video_frame.pixel_format();
        let has_chroma = !matches!(
            pixel_format,
            FFmpegPixelFormat::GRAY8 | FFmpegPixelFormat::GRAY10 | FFmpegPixelFormat::GRAY12
        );

        for plane in 0..plane_count {
            let (destination_offset, destination_size) = buffers[plane];
            if plane > 0 && !has_chroma {
                // The chroma planes of a picture without chroma are filled with the level that adds no color.
                let neutral_chroma = 1u32 << (u32::from(bit_depth).wrapping_sub(1));
                fill_plane(
                    acquired_slot,
                    destination_offset,
                    destination_size,
                    component_size,
                    neutral_chroma,
                );
                continue;
            }

            let line_size = video_frame.plane_line_sizes[plane];
            assert!(line_size != 0);
            if line_size < 0 {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "Reversed scanlines are not supported",
                ));
            }
            let line_size = line_size as usize;

            let plane_size = plane_sizes[plane];
            let source = video_frame.plane_data[plane];
            assert!(!source.is_null());

            let output_line_size = (plane_size.width() as usize).checked_mul(component_size).unwrap();
            assert!(output_line_size <= line_size);
            assert!(destination_size >= output_line_size.checked_mul(plane_size.height() as usize).unwrap());

            for row in 0..plane_size.height() as usize {
                let source_offset = row.checked_mul(line_size).unwrap();
                // SAFETY: The frame holds a row of this length at each line size multiple until its next &mut call.
                let source_line = unsafe { ak::slice_from_raw_parts(source.add(source_offset), output_line_size) };
                let destination_line_offset = row.checked_mul(output_line_size).unwrap();
                acquired_slot.copy_from(
                    destination_offset.checked_add(destination_line_offset).unwrap(),
                    source_line,
                );
            }
        }

        Ok(())
    }
}

impl Drop for FFmpegVideoDecoder {
    fn drop(&mut self) {
        self.frame_pool.shed_storage();
    }
}

fn fill_plane(acquired_slot: &mut AcquiredSlot, offset: usize, byte_count: usize, component_size: usize, value: u32) {
    assert!(
        offset
            .checked_add(byte_count)
            .is_some_and(|end| end <= acquired_slot.size())
    );
    // SAFETY: The plane was just checked to lie within the slot, whose bytes are mapped for writing while it is held.
    let plane = unsafe { acquired_slot.as_mut_ptr().add(offset) };
    if component_size == 1 {
        // SAFETY: The plane holds this many bytes.
        unsafe { plane.write_bytes(value as u8, byte_count) };
        return;
    }
    let plane = plane.cast::<u16>();
    for index in 0..byte_count.checked_div(size_of::<u16>()).unwrap() {
        // SAFETY: The plane holds this many samples of two bytes each.
        unsafe { plane.add(index).write_unaligned(value as u16) };
    }
}

impl VideoDecoder for FFmpegVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.frame_pool.set_slot_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}

    fn has_any_decode_in_progress(&self) -> bool {
        false
    }

    fn restricts_to_base_layer(&self) -> bool {
        self.bitstream_analysis.restricts_to_base_layer()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        let analyzed_frame = self.bitstream_analysis.analyze(coded_frame)?;
        let frame_to_send = analyzed_frame.restricted_frame.as_ref().unwrap_or(coded_frame);
        self.receive_analyzed_coded_data(frame_to_send, &analyzed_frame.bitstream_metadata, intent)
    }

    fn receive_analyzed_coded_data(
        &mut self,
        coded_frame: &CodedFrame,
        bitstream_metadata: &VideoBitstreamMetadata,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        if let Some(openh264) = &mut self.openh264 {
            if let Some(configuration) = coded_frame.new_codec_configuration()
                && configuration != openh264.configuration.as_ref()
            {
                openh264.configuration = try_copy_bytes(configuration)?;
            }
            if openh264.needs_reopen {
                self.session = Self::create_session(openh264.library, CodecID::H264, &openh264.configuration)?;
                openh264.needs_reopen = false;
            }
        }
        let mut pictures_output_for_frame = 1;
        if coded_frame.codec_id() == CodecID::VP9 {
            pictures_output_for_frame = vp9::shown_frame_count(coded_frame.data());
        }
        let key =
            self.frames_awaiting_output
                .add(coded_frame, bitstream_metadata, intent, pictures_output_for_frame)?;
        send_coded_frame(&mut self.session, coded_frame, key)
    }

    fn signal_end_of_stream(&mut self) {
        let result = self.session.send_end_of_stream();
        assert!(matches!(
            result.status(),
            FFmpegStatus::Success | FFmpegStatus::EndOfFile
        ));
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        _target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        while self.pending_frame.is_none() {
            let result = self.session.receive_frame();

            match result.status() {
                FFmpegStatus::Success => {
                    let Some(frame) = self
                        .frames_awaiting_output
                        .take(self.session.video_frame().presentation_timestamp)
                    else {
                        continue;
                    };
                    if frame.intent == DecodeIntent::Reference {
                        continue;
                    }
                    self.pending_frame = Some(frame);
                }
                FFmpegStatus::TryAgain => {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::NeedsMoreInput,
                        "FFmpeg decoder has no frames available, send more input",
                    ));
                }
                FFmpegStatus::EndOfFile => {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::EndOfStream,
                        "FFmpeg decoder has been flushed",
                    ));
                }
                FFmpegStatus::InvalidArgument => {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::Invalid,
                        "FFmpeg codec has not been opened",
                    ));
                }
                FFmpegStatus::OtherError => {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!(
                            "FFmpeg codec failed to decode a frame with code {}",
                            hexadecimal_with_sign(result.error_code())
                        ),
                    ));
                }
                _ => {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Unknown,
                        format_args!(
                            "FFmpeg codec encountered an unexpected error retrieving frames with code {}",
                            hexadecimal_with_sign(result.error_code())
                        ),
                    ));
                }
            }
        }
        let pending_frame = self.pending_frame.take().unwrap();
        let video_frame = self.session.video_frame();

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(&pending_frame.high_dynamic_range_metadata);
        let mut cicp = container_color_metadata.cicp;
        cicp.adopt_specified_values(video_frame.coding_independent_code_points());
        color_metadata.cicp = cicp;

        let pixel_format = video_frame.pixel_format();
        let bit_depth: Option<u8> = match pixel_format {
            FFmpegPixelFormat::YUV420P
            | FFmpegPixelFormat::YUV422P
            | FFmpegPixelFormat::YUV444P
            | FFmpegPixelFormat::YUVJ420P
            | FFmpegPixelFormat::YUVJ422P
            | FFmpegPixelFormat::YUVJ444P
            | FFmpegPixelFormat::GBRP
            | FFmpegPixelFormat::GRAY8
            | FFmpegPixelFormat::YUVA420P
            | FFmpegPixelFormat::YUVA422P
            | FFmpegPixelFormat::YUVA444P => Some(8),
            FFmpegPixelFormat::YUV420P10
            | FFmpegPixelFormat::YUV422P10
            | FFmpegPixelFormat::YUV444P10
            | FFmpegPixelFormat::GBRP10
            | FFmpegPixelFormat::GRAY10
            | FFmpegPixelFormat::YUVA420P10
            | FFmpegPixelFormat::YUVA422P10
            | FFmpegPixelFormat::YUVA444P10 => Some(10),
            FFmpegPixelFormat::YUV420P12
            | FFmpegPixelFormat::YUV422P12
            | FFmpegPixelFormat::YUV444P12
            | FFmpegPixelFormat::GBRP12
            | FFmpegPixelFormat::GRAY12
            | FFmpegPixelFormat::YUVA422P12
            | FFmpegPixelFormat::YUVA444P12 => Some(12),
            FFmpegPixelFormat::Unsupported => None,
        };
        let Some(bit_depth) = bit_depth else {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!(
                    "FFmpeg decoder produced an unsupported pixel format {}",
                    video_frame.ffmpeg_pixel_format
                ),
            ));
        };

        let subsampling = match pixel_format {
            FFmpegPixelFormat::YUV420P
            | FFmpegPixelFormat::YUV420P10
            | FFmpegPixelFormat::YUV420P12
            | FFmpegPixelFormat::YUVJ420P
            | FFmpegPixelFormat::YUVA420P
            | FFmpegPixelFormat::YUVA420P10
            // A picture with no chroma is given the smallest chroma planes there are.
            | FFmpegPixelFormat::GRAY8
            | FFmpegPixelFormat::GRAY10
            | FFmpegPixelFormat::GRAY12 => Subsampling::yuv420(),
            FFmpegPixelFormat::YUV422P
            | FFmpegPixelFormat::YUV422P10
            | FFmpegPixelFormat::YUV422P12
            | FFmpegPixelFormat::YUVJ422P
            | FFmpegPixelFormat::YUVA422P
            | FFmpegPixelFormat::YUVA422P10
            | FFmpegPixelFormat::YUVA422P12 => Subsampling::yuv422(),
            _ => Subsampling::yuv444(),
        };

        let mut alpha_type: Option<AlphaType> = None;
        if self.decodes_alpha_layers
            && matches!(
                pixel_format,
                FFmpegPixelFormat::YUVA420P
                    | FFmpegPixelFormat::YUVA422P
                    | FFmpegPixelFormat::YUVA444P
                    | FFmpegPixelFormat::YUVA420P10
                    | FFmpegPixelFormat::YUVA422P10
                    | FFmpegPixelFormat::YUVA444P10
                    | FFmpegPixelFormat::YUVA422P12
                    | FFmpegPixelFormat::YUVA444P12
            )
        {
            alpha_type = Some(pending_frame.alpha_type);
        }

        let size = IntSize::new(video_frame.width, video_frame.height);
        let layout = match frame_plane_layout(size, bit_depth, subsampling, alpha_type.is_some()) {
            Ok(layout) => layout,
            Err(error) => {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Invalid,
                    format_args!("Failed to compute video frame plane layout: {error}"),
                ));
            }
        };

        let Some(mut acquired_slot) = self.frame_pool.try_acquire(layout.total_byte_count) else {
            self.pending_frame = Some(pending_frame);
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video frame slot is held elsewhere",
            ));
        };

        if layout.total_byte_count > acquired_slot.size() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Video frame format does not fit its buffer",
            ));
        }
        self.copy_pending_frame_into(
            &video_frame,
            &mut acquired_slot,
            &layout,
            bit_depth,
            subsampling,
            alpha_type.is_some(),
        )?;

        let frame = Arc::new(VideoFrame::new(
            pending_frame.timestamp,
            pending_frame.duration,
            size.to_type(),
            bit_depth,
            subsampling,
            color_metadata,
            acquired_slot.into_storage(),
            alpha_type,
        ));
        Ok(frame)
    }

    fn flush(&mut self) {
        self.bitstream_analysis.forget_stream();
        self.session.flush();
        if let Some(openh264) = &mut self.openh264 {
            openh264.needs_reopen = true;
        }
        self.pending_frame = None;
        self.frames_awaiting_output.flush();
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(all(test, cpp_media_libraries))]
pub(crate) mod tests;
