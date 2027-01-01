/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_discard_intervals::AudioDiscardIntervals;
use crate::ffmpeg::ffmpeg_decoder_shim::{
    FFMPEG_NO_TIMESTAMP, FFmpegDecoderOptions, FFmpegDecoderSession, FFmpegLibrary, FFmpegPacket, FFmpegSampleFormat,
    FFmpegStatus,
};
use crate::ffmpeg::ffmpeg_helpers::{ffmpeg_decoder_name, hardware_concurrency, hexadecimal_with_sign};
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::aac;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::track_type::TrackType;
use std::collections::VecDeque;

pub struct FFmpegAudioDecoder {
    codec_id: CodecID,
    name: String,
    session: FFmpegDecoderSession,
    frame_read_offset: usize,
    // The frame's own sample rate and channel layout sit at positions that change between libavcodec majors,
    // so they are taken from the codec context as each frame arrives.
    frame_sample_specification: SampleSpecification,
    frame_timestamp: Duration,
    frame_end_timestamp: Duration,
    drained_blocks: VecDeque<Box<AudioBlock>>,
    end_of_stream_signaled: bool,
    discard_intervals: AudioDiscardIntervals,
}

fn aac_audio_object_type_is_supported(codec: &ParsedCodec) -> bool {
    let Some(parameters) = codec.aac_parameters() else {
        return true;
    };
    let Some(audio_object_type) = parameters.audio_object_type else {
        return true;
    };
    // We can't ask FFmpeg which variants of AAC are supported, so we use a set here that is likely supported instead.
    matches!(
        audio_object_type,
        aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE
            | aac::SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE
            | aac::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE
    )
}

fn maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(
    codec_id: CodecID,
    codec_configuration: &[u8],
) -> DecoderErrorOr<Option<Box<[u8]>>> {
    if codec_id != CodecID::AAC {
        return Ok(None);
    }
    let Some(spectral_band_replication) = aac::parse_explicit_spectral_band_replication(codec_configuration) else {
        return Ok(None);
    };
    if spectral_band_replication.output_sample_rate > spectral_band_replication.core_sample_rate {
        return Ok(None);
    }
    Ok(Some(aac::create_configuration_record(
        spectral_band_replication.core_audio_object_type,
        spectral_band_replication.core_sample_rate,
        spectral_band_replication.channel_count,
        None,
        &spectral_band_replication.general_audio_specific_config,
    )?))
}

trait Sample: Copy {
    const SIZE: usize;
    fn float_sample(bytes: &[u8]) -> f32;
}

impl Sample for u8 {
    const SIZE: usize = 1;
    fn float_sample(bytes: &[u8]) -> f32 {
        i32::from(bytes[0]).wrapping_sub(128) as f32 / 128.0
    }
}

macro_rules! signed_sample {
    ($type:ty) => {
        impl Sample for $type {
            const SIZE: usize = size_of::<$type>();
            fn float_sample(bytes: &[u8]) -> f32 {
                let inverse_peak: f32 = 1.0 / (<$type>::MAX as f32 + 1.0);
                <$type>::from_ne_bytes(bytes.try_into().unwrap()) as f32 * inverse_peak
            }
        }
    };
}

signed_sample!(i16);
signed_sample!(i32);
signed_sample!(i64);

impl Sample for f32 {
    const SIZE: usize = size_of::<f32>();
    fn float_sample(bytes: &[u8]) -> f32 {
        f32::from_ne_bytes(bytes.try_into().unwrap())
    }
}

impl Sample for f64 {
    const SIZE: usize = size_of::<f64>();
    fn float_sample(bytes: &[u8]) -> f32 {
        f64::from_ne_bytes(bytes.try_into().unwrap()) as f32
    }
}

// The bytes of each plane of a frame that hold its samples, and where in them a frame's sample of a channel is.
struct FramePlanes<'a> {
    planes: [&'a [u8]; ChannelMap::capacity()],
    is_planar: bool,
    channel_count: usize,
}

impl FramePlanes<'_> {
    fn write_channel<T: Sample>(&self, channel: usize, first_source_frame: usize, channel_data: &mut [f32]) {
        for (frame, destination) in channel_data.iter_mut().enumerate() {
            let source_frame = first_source_frame.wrapping_add(frame);
            let mut plane = 0;
            let mut index_in_plane = source_frame.wrapping_mul(self.channel_count).wrapping_add(channel);
            if self.is_planar {
                plane = channel;
                index_in_plane = source_frame;
            }
            let offset = index_in_plane.wrapping_mul(T::SIZE);
            *destination = T::float_sample(&self.planes[plane][offset..offset.wrapping_add(T::SIZE)]);
        }
    }
}

impl FFmpegAudioDecoder {
    pub fn capabilities_of_library(library: FFmpegLibrary, codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if track_type_from_codec_id(codec.codec_id()) != TrackType::Audio {
            return None;
        }
        if codec.codec_id() == CodecID::AAC && !aac_audio_object_type_is_supported(codec) {
            return None;
        }
        if !library.has_decoder(codec.codec_id()) {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    }

    pub fn try_create_with_library(
        library: FFmpegLibrary,
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<FFmpegAudioDecoder> {
        let replacement_initialization_data =
            maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(codec_id, codec_initialization_data)?;
        let mut codec_initialization_data = codec_initialization_data;
        if let Some(replacement_initialization_data) = &replacement_initialization_data {
            codec_initialization_data = replacement_initialization_data;
        }

        if sample_specification.sample_rate() > i32::MAX as u32 {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Sample rate is too large",
            ));
        }

        let mut options = FFmpegDecoderOptions {
            thread_count: hardware_concurrency().min(4),
            sets_sample_rate: true,
            sample_rate: sample_specification.sample_rate(),
            ..FFmpegDecoderOptions::default()
        };
        if sample_specification.channel_map().is_valid() {
            options.channel_map = Some(sample_specification.channel_map());
        }

        let session = match FFmpegDecoderSession::create(library, codec_id, codec_initialization_data, &options) {
            Ok(session) => session,
            Err(result) => {
                return Err(match result.status() {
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
                });
            }
        };

        Ok(FFmpegAudioDecoder {
            codec_id,
            name: ffmpeg_decoder_name(library, "Software", codec_id),
            session,
            frame_read_offset: 0,
            frame_sample_specification: SampleSpecification::default(),
            frame_timestamp: Duration::zero(),
            frame_end_timestamp: Duration::zero(),
            drained_blocks: VecDeque::new(),
            end_of_stream_signaled: false,
            discard_intervals: AudioDiscardIntervals::default(),
        })
    }

    pub fn codec_id(&self) -> CodecID {
        self.codec_id
    }

    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        Self::capabilities_of_library(FFmpegLibrary::bundled(), codec)
    }

    pub fn try_create(
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
        Ok(Box::new(Self::try_create_with_library(
            FFmpegLibrary::bundled(),
            codec_id,
            sample_specification,
            codec_initialization_data,
        )?))
    }

    fn drain_and_flush(&mut self) -> DecoderErrorOr<()> {
        if !self.drained_blocks.is_empty() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "FFmpeg decoder still has output from the previous discontinuity",
            ));
        }
        let mut blocks = VecDeque::new();
        loop {
            let mut block = Box::<AudioBlock>::default();
            if let Err(error) = self.write_next_block(&mut block) {
                // Older FFmpeg bitstream filters can drop a buffered packet on EOF.
                if error.category() == DecoderErrorCategory::NeedsMoreInput && !self.end_of_stream_signaled {
                    self.signal_end_of_stream();
                    continue;
                }
                self.flush();
                self.drained_blocks = blocks;
                if error.category() == DecoderErrorCategory::EndOfStream {
                    return Ok(());
                }
                return Err(error);
            }
            libmedia_rust::decoder_try_alloc!(blocks.try_reserve(1));
            blocks.push_back(block);
        }
    }

    fn receive_next_frame(&mut self) -> DecoderErrorOr<()> {
        let result = self.session.receive_frame();
        match result.status() {
            FFmpegStatus::Success => {}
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
        let frame = self.session.audio_frame();
        assert!(frame.frame_count >= 0);
        // Until its specification is known, the frame counts as consumed so a failure below cannot leave it readable.
        self.frame_read_offset = frame.frame_count as usize;

        let (sample_rate, channel_map, channel_map_result) = self.session.audio_frame_specification();
        if sample_rate <= 0 || sample_rate > i64::from(u32::MAX) {
            return Err(DecoderError::corrupted(
                "FFmpeg decoder created a frame with an invalid sample rate",
            ));
        }

        if channel_map_result.status() != FFmpegStatus::Success {
            return Err(channel_map_result.to_decoder_error());
        }

        let channel_count = u32::from(channel_map.channel_count());
        if frame.is_planar {
            let plane_count = self.session.audio_frame_plane_count_up_to(channel_count);
            if plane_count < channel_count {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!(
                        "FFmpeg decoder created a frame with {plane_count} planes for {channel_count} channels"
                    ),
                ));
            }
        }

        self.frame_sample_specification = SampleSpecification::new(sample_rate as u32, channel_map);
        self.frame_timestamp = self.frame_end_timestamp;
        if frame.presentation_timestamp != FFMPEG_NO_TIMESTAMP {
            self.frame_timestamp = Duration::from_nanoseconds(frame.presentation_timestamp);
        }
        self.frame_end_timestamp =
            self.frame_timestamp + Duration::from_time_units(i64::from(frame.frame_count), 1, sample_rate as u32);
        self.frame_read_offset = 0;
        Ok(())
    }

    fn write_block_up_to_next_discard_boundary(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        let mut frame = self.session.audio_frame();
        assert!(frame.frame_count >= 0);
        if self.frame_read_offset >= frame.frame_count as usize {
            self.receive_next_frame()?;
            frame = self.session.audio_frame();
        }

        let sample_specification = self.frame_sample_specification;
        let is_planar = frame.is_planar;
        let planar_format = frame.sample_format();

        let total_frame_count = frame.frame_count as usize;
        let channel_count = usize::from(sample_specification.channel_map().channel_count());
        let mut timestamp = self.frame_timestamp;
        timestamp += Duration::from_time_units(
            clamp_to::<i64, _>(self.frame_read_offset),
            1,
            sample_specification.sample_rate(),
        );

        let mut frame_count = total_frame_count
            .wrapping_sub(self.frame_read_offset)
            .min(AudioBlock::max_frame_count(channel_count));
        frame_count = self.discard_intervals.frames_until_next_boundary(
            timestamp,
            sample_specification.sample_rate(),
            frame_count,
        );
        block.initialize_at_media_time(sample_specification, timestamp, frame_count);

        let sample_size = match planar_format {
            FFmpegSampleFormat::U8 => size_of::<u8>(),
            FFmpegSampleFormat::S16 => size_of::<i16>(),
            FFmpegSampleFormat::S32 => size_of::<i32>(),
            FFmpegSampleFormat::Float => size_of::<f32>(),
            FFmpegSampleFormat::Double => size_of::<f64>(),
            FFmpegSampleFormat::S64 => size_of::<i64>(),
            FFmpegSampleFormat::Unsupported => unreachable!(),
        };

        assert!(frame.first_plane_line_size > 0);
        let line_size = frame.first_plane_line_size as usize;
        let mut plane_count = 1;
        let mut plane_size = total_frame_count
            .checked_mul(channel_count)
            .and_then(|sample_count| sample_count.checked_mul(sample_size))
            .unwrap();
        if is_planar {
            plane_count = channel_count;
            plane_size = total_frame_count.checked_mul(sample_size).unwrap();
        }
        assert!(line_size >= plane_size);

        // SAFETY: A frame has a plane pointer for each of its channels when its format is planar, and one otherwise.
        let plane_pointers = unsafe { ak::slice_from_raw_parts(frame.planes, plane_count) };
        let mut planes: [&[u8]; ChannelMap::capacity()] = [&[]; ChannelMap::capacity()];
        for (plane, &plane_pointer) in planes.iter_mut().zip(plane_pointers) {
            // SAFETY: Each plane holds the first plane's line size in bytes until the session's next &mut call.
            *plane = unsafe { ak::slice_from_raw_parts(plane_pointer, plane_size) };
        }
        let frame_planes = FramePlanes {
            planes,
            is_planar,
            channel_count,
        };

        for channel in 0..channel_count {
            let channel_data = block.channel_data_mut(channel);
            match planar_format {
                FFmpegSampleFormat::U8 => {
                    frame_planes.write_channel::<u8>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::S16 => {
                    frame_planes.write_channel::<i16>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::S32 => {
                    frame_planes.write_channel::<i32>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::Float => {
                    frame_planes.write_channel::<f32>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::Double => {
                    frame_planes.write_channel::<f64>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::S64 => {
                    frame_planes.write_channel::<i64>(channel, self.frame_read_offset, channel_data);
                }
                FFmpegSampleFormat::Unsupported => unreachable!(),
            }
        }

        self.frame_read_offset = self.frame_read_offset.wrapping_add(frame_count);
        Ok(())
    }
}

impl AudioDecoder for FFmpegAudioDecoder {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        let coded_data = coded_frame.data();
        if coded_data.len() >= i32::MAX as usize {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Coded frame is too large for FFmpeg",
            ));
        }

        let mut new_codec_configuration: &[u8] = &[];
        let mut replacement_configuration = None;
        if let Some(configuration) = coded_frame.new_codec_configuration()
            && !configuration.is_empty()
        {
            new_codec_configuration = configuration;
            replacement_configuration =
                maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(self.codec_id, configuration)?;
        }
        if let Some(replacement_configuration) = &replacement_configuration {
            new_codec_configuration = replacement_configuration;
        }
        if !self.end_of_stream_signaled && self.discard_intervals.needs_flush_before(coded_frame) {
            self.drain_and_flush()?;
        }

        let packet = FFmpegPacket {
            data: ak::Span::new(coded_data),
            presentation_timestamp: coded_frame
                .presentation_timestamp()
                .to_nanoseconds()
                .max(FFMPEG_NO_TIMESTAMP + 1),
            has_decode_timestamp: true,
            decode_timestamp: coded_frame
                .decode_timestamp()
                .to_nanoseconds()
                .max(FFMPEG_NO_TIMESTAMP + 1),
            new_extradata: ak::Span::new(new_codec_configuration),
        };

        let result = self.session.send_packet(&packet);
        match result.status() {
            FFmpegStatus::Success => {
                self.discard_intervals.register_frame(coded_frame);
                Ok(())
            }
            FFmpegStatus::TryAgain => Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "FFmpeg decoder cannot decode any more data until frames have been retrieved",
            )),
            FFmpegStatus::EndOfFile => Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "FFmpeg decoder has been flushed",
            )),
            FFmpegStatus::InvalidArgument => Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "FFmpeg codec has not been opened",
            )),
            FFmpegStatus::OutOfMemory => Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "FFmpeg codec ran out of internal memory",
            )),
            FFmpegStatus::Failed => Err(result.to_decoder_error()),
            _ => Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "FFmpeg codec reports that the data is corrupted",
            )),
        }
    }

    fn signal_end_of_stream(&mut self) {
        self.end_of_stream_signaled = true;
        let result = self.session.send_end_of_stream();
        assert!(matches!(
            result.status(),
            FFmpegStatus::Success | FFmpegStatus::EndOfFile
        ));
    }

    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        if let Some(drained) = self.drained_blocks.pop_front() {
            *block = *drained;
            return Ok(());
        }

        loop {
            self.write_block_up_to_next_discard_boundary(block)?;
            if !self.discard_intervals.should_discard(block) {
                return Ok(());
            }
        }
    }

    fn flush(&mut self) {
        self.end_of_stream_signaled = false;
        self.session.flush();
        self.session.release_frame();
        self.frame_read_offset = 0;
        self.frame_end_timestamp = Duration::zero();
        self.discard_intervals.clear();
        self.drained_blocks.clear();
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
