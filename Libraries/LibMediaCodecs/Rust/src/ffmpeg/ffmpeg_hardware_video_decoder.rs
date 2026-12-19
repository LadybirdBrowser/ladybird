/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decode_completion_queue::DecodeCompletionQueue;
use crate::ffmpeg::ffmpeg_decoder_shim::FFmpegStatus;
use crate::ffmpeg::ffmpeg_hardware_decoder_shim::{
    FFmpegHardwareCompletedFrame, FFmpegHardwareCompletionSide, FFmpegHardwareDecoderBackend,
    FFmpegHardwareDecoderSession, FFmpegHardwareFrame, FFmpegHardwareSurface,
};
use crate::ffmpeg::ffmpeg_helpers::{ffmpeg_decoder_name_of_library, hexadecimal_with_sign, send_coded_frame_through};
use crate::ffmpeg::video_frames_awaiting_output::{Frame, VideoFramesAwaitingOutput};
use crate::video_bitstream_analysis::VideoBitstreamAnalysis;
use crate::video_surface_budget::{VideoSurfaceBudget, VideoSurfaceContents};
use crate::video_surface_cache::VideoSurfaceCache;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codecs::h265::BaseLayerRestriction;
use libmedia_rust::codecs::vp9;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::coding_independent_code_points::CodingIndependentCodePoints;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_surface::VideoSurface;
use std::sync::Arc;

// Makes the surface that another device reads a frame through from what the acceleration exported of the frame. It
// runs on the completion thread.
pub type ExportedSurfaceToVideoSurface = fn(FFmpegHardwareSurface) -> DecoderErrorOr<Arc<VideoSurface>>;

#[cfg(target_os = "linux")]
pub fn video_surface_from_dma_buf(surface: FFmpegHardwareSurface) -> DecoderErrorOr<Arc<VideoSurface>> {
    let FFmpegHardwareSurface::DmaBuf { id, dma_buf } = surface;
    match VideoSurface::create_from_dma_buf(id, dma_buf) {
        Ok(surface) => Ok(Arc::new(surface)),
        Err(error) => Err(DecoderError::format(
            DecoderErrorCategory::Memory,
            format_args!("Could not create a surface for a decoded image: {error}"),
        )),
    }
}

struct DecodingFrame {
    // Taken by the output that holds it.
    frame: Option<FFmpegHardwareFrame>,
    timing: Frame,
    // The codec context that decoded the frame can be replaced before the frame goes out.
    cicp: CodingIndependentCodePoints,
    // What the acceleration noted about the frame when FFmpeg handed it out.
    completion_value: u64,
}

struct DecodedOutput {
    surface: Arc<VideoSurface>,
    // Holds the decoded pixels until the frame they go out in is released.
    contents: VideoSurfaceContents,
    timing: Frame,
    size: Size<u32>,
    bit_depth: u8,
    cicp: CodingIndependentCodePoints,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndOfStreamIsFinal {
    Yes,
    No,
}

// Only the completion thread uses this.
struct FrameCompleter {
    completion_side: FFmpegHardwareCompletionSide,
    surface_cache: VideoSurfaceCache,
    to_video_surface: ExportedSurfaceToVideoSurface,
}

impl FrameCompleter {
    fn complete_frame(&mut self, decoding_frame: &mut DecodingFrame) -> DecoderErrorOr<DecodedOutput> {
        let frame = decoding_frame.frame.as_ref().unwrap();
        let mut completed_frame = self
            .completion_side
            .complete_frame(frame, decoding_frame.completion_value)?;
        if let Some(copy) = completed_frame.copy.take() {
            let surface = (self.to_video_surface)(copy.surface)?;
            return Ok(output_holding_contents(
                decoding_frame,
                surface,
                Arc::new(copy.frame),
                &completed_frame,
            ));
        }
        let surface = self.cached_surface_for_frame(frame, completed_frame.surface_key)?;
        Ok(output_holding_frame(decoding_frame, surface, &completed_frame))
    }

    // A frames context recycles its surfaces, so each one's export is kept by its key and reused when the surface comes
    // back.
    fn cached_surface_for_frame(&mut self, frame: &FFmpegHardwareFrame, key: u64) -> DecoderErrorOr<Arc<VideoSurface>> {
        let mut frames_context_changed = false;
        let result = self
            .completion_side
            .use_frames_context_of(frame, &mut frames_context_changed);
        if frames_context_changed {
            self.surface_cache.clear();
        }
        result?;

        let completion_side = &mut self.completion_side;
        let to_video_surface = self.to_video_surface;
        self.surface_cache
            .surface_for(key, || to_video_surface(completion_side.export_frame(frame)?))
    }
}

// Takes the decoding frame's frame, to be held until the output's frame is released.
fn output_holding_frame(
    decoding_frame: &mut DecodingFrame,
    surface: Arc<VideoSurface>,
    completed_frame: &FFmpegHardwareCompletedFrame,
) -> DecodedOutput {
    let contents: VideoSurfaceContents = Arc::new(decoding_frame.frame.take().unwrap());
    output_holding_contents(decoding_frame, surface, contents, completed_frame)
}

fn output_holding_contents(
    decoding_frame: &DecodingFrame,
    surface: Arc<VideoSurface>,
    contents: VideoSurfaceContents,
    completed_frame: &FFmpegHardwareCompletedFrame,
) -> DecodedOutput {
    let size = Size::<u32>::new(completed_frame.width, completed_frame.height);
    let bit_depth = completed_frame.bit_depth;
    DecodedOutput {
        surface,
        contents,
        timing: decoding_frame.timing,
        size,
        bit_depth,
        cicp: decoding_frame.cicp,
    }
}

fn restricted_codec_configuration(
    base_layer_restriction: &mut Option<BaseLayerRestriction>,
    configuration: &[u8],
) -> DecoderErrorOr<Option<Vec<u8>>> {
    let mut restricted_configuration = None;
    if let Some(restriction) = base_layer_restriction {
        restricted_configuration =
            libmedia_rust::decoder_try_alloc!(restriction.restricted_configuration(configuration));
    }
    Ok(restricted_configuration)
}

// Decodes through one of FFmpeg's hardware accelerations into surfaces that another device reads. The device decodes
// asynchronously, so a thread of the decoder's own waits for each frame to finish and hands it out. Each acceleration
// prepares the frames it decodes into, and finishes and exports each frame.
pub struct FFmpegHardwareVideoDecoder {
    name: String,
    session: FFmpegHardwareDecoderSession,
    surface_budget: Arc<VideoSurfaceBudget>,

    // Only the caller's thread uses these.
    frames_awaiting_output: VideoFramesAwaitingOutput,
    // Set for an H.265 stream.
    base_layer_restriction: Option<BaseLayerRestriction>,
    bitstream_analysis: VideoBitstreamAnalysis,
    // Replacing the codec context starts it from the latest configuration the stream has carried.
    codec_configuration: Vec<u8>,
    received_end_of_stream: bool,

    completion_queue: DecodeCompletionQueue<DecodingFrame, DecodedOutput>,
}

impl FFmpegHardwareVideoDecoder {
    pub fn try_create(
        backend: FFmpegHardwareDecoderBackend,
        acceleration_name: &str,
        completion_thread_name: &str,
        to_video_surface: ExportedSurfaceToVideoSurface,
        codec_id: CodecID,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<FFmpegHardwareVideoDecoder> {
        let mut codec_configuration = Vec::new();
        libmedia_rust::decoder_try_alloc!(codec_configuration.try_reserve_exact(codec_initialization_data.len()));
        codec_configuration.extend_from_slice(codec_initialization_data);

        let mut base_layer_restriction = None;
        if codec_id == CodecID::H265 {
            base_layer_restriction = Some(BaseLayerRestriction::default());
        }

        let restricted_configuration =
            restricted_codec_configuration(&mut base_layer_restriction, &codec_configuration)?;
        let configuration = restricted_configuration.as_deref().unwrap_or(&codec_configuration);
        let session = FFmpegHardwareDecoderSession::create(backend, codec_id, configuration)?;

        let bitstream_analysis =
            VideoBitstreamAnalysis::new(codec_id, codec_initialization_data, base_layer_restriction.is_some())?;
        let mut frame_completer = FrameCompleter {
            // SAFETY: The completion thread alone uses this, and Drop stops that thread before the session is dropped.
            completion_side: unsafe { session.completion_side() },
            surface_cache: VideoSurfaceCache::default(),
            to_video_surface,
        };
        let mut decoder = FFmpegHardwareVideoDecoder {
            name: ffmpeg_decoder_name_of_library(
                backend.library_is_bundled(),
                backend.library_version(),
                acceleration_name,
                codec_id,
            ),
            session,
            surface_budget: VideoSurfaceBudget::new(),
            frames_awaiting_output: VideoFramesAwaitingOutput::default(),
            base_layer_restriction,
            bitstream_analysis,
            codec_configuration,
            received_end_of_stream: false,
            completion_queue: DecodeCompletionQueue::new(),
        };

        decoder.completion_queue.start(
            completion_thread_name,
            Box::new(move |decoding_frame: &mut DecodingFrame| {
                let output = frame_completer.complete_frame(decoding_frame);
                decoding_frame.frame = None;
                output
            }),
        )?;
        Ok(decoder)
    }

    fn replace_codec_context(&mut self) -> DecoderErrorOr<()> {
        // The frames the old context still holds back for reordering come out before the new one starts.
        if self.session.send_end_of_stream().status() == FFmpegStatus::Success {
            self.receive_decoded_frames(EndOfStreamIsFinal::No)?;
        }

        let restricted_configuration =
            restricted_codec_configuration(&mut self.base_layer_restriction, &self.codec_configuration)?;
        let configuration = restricted_configuration.as_deref().unwrap_or(&self.codec_configuration);
        self.session.create_replacement_codec_context(configuration)?;
        // Freeing the old context ends the session that its frames were decoded in, so they must have finished first.
        self.completion_queue.wait_until_decodes_in_progress_are_fewer_than(1);
        self.session.replace_codec_context();
        Ok(())
    }

    fn decode_coded_frame(&mut self, coded_frame: &CodedFrame, key: u64) -> DecoderErrorOr<()> {
        self.completion_queue
            .wait_until_decodes_in_progress_are_fewer_than(self.session.maximum_frames_decoding());

        let mut result = self.send_coded_frame(coded_frame, key);
        // FFmpeg takes no more until the frames it has decoded are taken out.
        if result
            .as_ref()
            .is_err_and(|error| error.category() == DecoderErrorCategory::TryAgain)
        {
            self.receive_decoded_frames(EndOfStreamIsFinal::Yes)?;
            result = self.send_coded_frame(coded_frame, key);
        }
        if result.is_err()
            && let Some(pixel_format_error) = self.session.pixel_format_error()
        {
            return Err(pixel_format_error);
        }
        if let Err(error) = result {
            if self.session.codec_context_must_be_replaced() {
                return Err(error);
            }
            self.completion_queue.record_failure_if_corrupted(error)?;
        }

        self.receive_decoded_frames(EndOfStreamIsFinal::Yes)
    }

    fn send_coded_frame(&mut self, coded_frame: &CodedFrame, key: u64) -> DecoderErrorOr<()> {
        let session = &mut self.session;
        send_coded_frame_through(coded_frame, key, |packet| {
            let result = session.send_packet(packet);
            if result.status() == FFmpegStatus::Failed {
                return Err(result.to_decoder_error());
            }
            Ok(result.status())
        })
    }

    fn receive_decoded_frames(&mut self, end_of_stream_is_final: EndOfStreamIsFinal) -> DecoderErrorOr<()> {
        loop {
            let mut presentation_timestamp = 0;
            let result = self.session.receive_frame(&mut presentation_timestamp);
            match result.status() {
                FFmpegStatus::Success => {}
                FFmpegStatus::TryAgain => return Ok(()),
                FFmpegStatus::EndOfFile => {
                    if end_of_stream_is_final == EndOfStreamIsFinal::Yes && !self.received_end_of_stream {
                        self.received_end_of_stream = true;
                        self.completion_queue.enqueue_end_of_stream();
                    }
                    return Ok(());
                }
                _ => {
                    if let Some(pixel_format_error) = self.session.pixel_format_error() {
                        return Err(pixel_format_error);
                    }
                    if self.session.codec_context_must_be_replaced() {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::NotImplemented,
                            "The stream changes its format within a coded frame",
                        ));
                    }
                    if result.status() == FFmpegStatus::OtherError {
                        let error = DecoderError::format(
                            DecoderErrorCategory::Corrupted,
                            format_args!(
                                "FFmpeg codec failed to decode a frame with code {}",
                                hexadecimal_with_sign(result.error_code())
                            ),
                        );
                        if self.session.codec_context_must_be_replaced() {
                            return Err(error);
                        }
                        self.completion_queue.record_failure(error);
                        return Ok(());
                    }
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Unknown,
                        format_args!(
                            "FFmpeg codec encountered an unexpected error retrieving frames with code {}",
                            hexadecimal_with_sign(result.error_code())
                        ),
                    ));
                }
            }

            let timing = self.frames_awaiting_output.take(presentation_timestamp);
            let Some(timing) = timing.filter(|timing| timing.intent != DecodeIntent::Reference) else {
                self.session.discard_received_frame();
                continue;
            };

            let decoding_frame = self.session.take_received_frame()?;
            self.completion_queue.enqueue(DecodingFrame {
                frame: Some(decoding_frame.frame),
                timing,
                cicp: decoding_frame.cicp,
                completion_value: decoding_frame.completion_value,
            });
        }
    }
}

impl Drop for FFmpegHardwareVideoDecoder {
    fn drop(&mut self) {
        self.completion_queue.stop();
        // The thread completes frames through the acceleration, which has been destroyed by now, so the queue checks that
        // it was stopped.
        drop(self.completion_queue.discard_all());
    }
}

impl VideoDecoder for FFmpegHardwareVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.surface_budget.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.completion_queue.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.completion_queue.has_any_decode_in_progress()
    }

    fn restricts_to_base_layer(&self) -> bool {
        self.base_layer_restriction.is_some()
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
        if let Some(pixel_format_error) = self.session.pixel_format_error() {
            return Err(pixel_format_error);
        }

        if let Some(configuration) = coded_frame.new_codec_configuration()
            && !configuration.is_empty()
        {
            let mut codec_configuration = Vec::new();
            libmedia_rust::decoder_try_alloc!(codec_configuration.try_reserve_exact(configuration.len()));
            codec_configuration.extend_from_slice(configuration);
            self.codec_configuration = codec_configuration;
        }

        let mut pictures_output_for_frame = 1;
        if coded_frame.codec_id() == CodecID::VP9 {
            pictures_output_for_frame = vp9::shown_frame_count(coded_frame.data());
        }
        let key =
            self.frames_awaiting_output
                .add(coded_frame, bitstream_metadata, intent, pictures_output_for_frame)?;
        let result = self.decode_coded_frame(coded_frame, key);
        if !self.session.codec_context_must_be_replaced() {
            return result;
        }
        // A new context lacks the earlier frames, so only a keyframe can start it.
        if !coded_frame.is_keyframe() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "The stream changes its format on a frame other than a keyframe",
            ));
        }

        self.replace_codec_context()?;
        let result = self.decode_coded_frame(coded_frame, key);
        if result.as_ref().is_err_and(|error| {
            matches!(
                error.category(),
                DecoderErrorCategory::NotImplemented | DecoderErrorCategory::Memory
            )
        }) {
            return result;
        }
        if result.is_err() || self.session.codec_context_must_be_replaced() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "The stream changes its format on a keyframe that a new decoder cannot start from",
            ));
        }
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        let result = self.session.send_end_of_stream();
        assert!(matches!(
            result.status(),
            FFmpegStatus::Success | FFmpegStatus::EndOfFile
        ));
        if let Err(error) = self.receive_decoded_frames(EndOfStreamIsFinal::Yes) {
            self.completion_queue.record_failure(error);
        }
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        _target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        self.receive_decoded_frames(EndOfStreamIsFinal::Yes)?;

        // Frames still being completed wake the caller when they come out, unless it is draining, when nothing else can
        // arrive to do so.
        let output = self.completion_queue.take_completed(self.received_end_of_stream)?;
        let Some(storage) = self
            .surface_budget
            .try_hold(output.surface.clone(), output.contents.clone())
        else {
            self.completion_queue.return_to_front(output);
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video surface the decoder may hand out is held elsewhere",
            ));
        };

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(&output.timing.high_dynamic_range_metadata);
        color_metadata.cicp.adopt_specified_values(output.cicp);
        Ok(Arc::new(VideoFrame::new(
            output.timing.timestamp,
            output.timing.duration,
            output.size,
            output.bit_depth,
            Subsampling::yuv420(),
            color_metadata,
            storage,
            None,
        )))
    }

    fn flush(&mut self) {
        self.bitstream_analysis.forget_stream();
        self.session.flush();
        self.frames_awaiting_output.flush();
        self.received_end_of_stream = false;
        drop(self.completion_queue.discard_all());
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}
