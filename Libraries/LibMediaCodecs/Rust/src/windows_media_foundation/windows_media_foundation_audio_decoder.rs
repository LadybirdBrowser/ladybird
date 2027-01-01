/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_discard_intervals::AudioDiscardIntervals;
use crate::ffi::{FfiError, result_from_ffi};
use crate::windows_media_foundation::{
    OutputStreamInfo, ProcessedOutput, create_decoder_transform, create_input_sample, duration_from_sample_time,
    output_stream_info, process_output, set_first_acceptable_output_type, start_media_foundation,
};
use ak::ScopeGuard;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::aac;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use std::collections::VecDeque;
use std::sync::OnceLock;
use windows::Win32::Foundation::TRUE;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSample, IMFTransform, MF_E_NOTACCEPTING, MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_CHANNEL_MASK, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_MT_USER_DATA, MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFCreateMediaType,
    MFMediaType_Audio, MFSampleExtension_Discontinuity, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
};
use windows::core::GUID;

// Libraries/LibMediaCodecs/WindowsMediaFoundation/WindowsChannelMaskFFI.h declares the same function.
unsafe extern "C" {
    fn ladybird_media_windows_channel_mask_to_channel_map(channel_mask: u32, channel_map: *mut ChannelMap) -> FfiError;
}

struct Transform {
    transform: IMFTransform,
    // Absent until the transform has accepted an output type.
    output_stream_info: Option<OutputStreamInfo>,
    output_sample_specification: SampleSpecification,
    outputs_float: bool,

    // A packet the transform refused until it has output what it is holding.
    pending_input: Option<IMFSample>,
    drain_requested: bool,
    next_input_is_discontinuous: bool,
    pending_coded_frame_timestamps: VecDeque<Duration>,
    discard_intervals: AudioDiscardIntervals,
}

impl Transform {
    fn new(transform: IMFTransform) -> Self {
        Self {
            transform,
            output_stream_info: None,
            output_sample_specification: SampleSpecification::default(),
            outputs_float: true,
            pending_input: None,
            drain_requested: false,
            next_input_is_discontinuous: false,
            pending_coded_frame_timestamps: VecDeque::new(),
            discard_intervals: AudioDiscardIntervals::default(),
        }
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        if self.output_stream_info.is_some() {
            // SAFETY: `self.transform` holds a reference to the transform, and nothing uses it after this.
            let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0) };
        }
    }
}

fn aac_audio_object_type_is_supported(codec: &ParsedCodec) -> bool {
    let Some(parameters) = codec.aac_parameters() else {
        return true;
    };
    if parameters.object_type_indication == aac::MPEG2_LOW_COMPLEXITY_OBJECT_TYPE_INDICATION {
        return true;
    }
    if parameters.object_type_indication != aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION {
        return false;
    }
    let Some(audio_object_type) = parameters.audio_object_type else {
        return true;
    };
    matches!(
        audio_object_type,
        aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE
            | aac::SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE
            | aac::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE
    )
}

fn create_aac_input_type(
    container_sample_specification: &SampleSpecification,
    audio_specific_config: &[u8],
) -> DecoderErrorOr<IMFMediaType> {
    // The transform takes the fields of HEAACWAVEINFO that follow its WAVEFORMATEX, then the AudioSpecificConfig. A
    // payload type of zero says that packets are raw access units.
    const NO_AUDIO_PROFILE_SPECIFIED: u16 = 0xFE;
    let mut user_data = vec![0u8; 12];
    user_data[2] = NO_AUDIO_PROFILE_SPECIFIED as u8;
    libmedia_rust::decoder_try_alloc!(user_data.try_reserve(audio_specific_config.len()));
    user_data.extend_from_slice(audio_specific_config);

    // SAFETY: Each key and GUID is a constant, and the user data is read during the call that is given it.
    let media_type = unsafe {
        MFCreateMediaType().and_then(|media_type| {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            media_type.SetUINT32(
                &MF_MT_AUDIO_SAMPLES_PER_SECOND,
                container_sample_specification.sample_rate(),
            )?;
            media_type.SetUINT32(
                &MF_MT_AUDIO_NUM_CHANNELS,
                u32::from(container_sample_specification.channel_count()),
            )?;
            media_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            media_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            media_type.SetBlob(&MF_MT_USER_DATA, &user_data)?;
            Ok(media_type)
        })
    };
    media_type.map_err(|_| {
        DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to create a Media Foundation media type",
        )
    })
}

fn output_channel_map(output_type: &IMFMediaType, channel_count: u32) -> DecoderErrorOr<ChannelMap> {
    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
    let Ok(channel_mask) = (unsafe { output_type.GetUINT32(&MF_MT_AUDIO_CHANNEL_MASK) }) else {
        if channel_count == 1 {
            return Ok(ChannelMap::mono());
        }
        if channel_count == 2 {
            return Ok(ChannelMap::stereo());
        }
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Media Foundation output {channel_count} channels without saying where they go"),
        ));
    };

    let mut channel_map = ChannelMap::invalid();
    // SAFETY: The function writes the channel map if it succeeds.
    let result = unsafe { ladybird_media_windows_channel_mask_to_channel_map(channel_mask, &raw mut channel_map) };
    if let Err(error) = result_from_ffi(&result) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Media Foundation output an unsupported channel layout: {error}"),
        ));
    }
    if u32::from(channel_map.channel_count()) != channel_count {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Media Foundation output a channel layout that does not match its channel count",
        ));
    }
    Ok(channel_map)
}

fn negotiate_output_format(transform: &mut Transform) -> DecoderErrorOr<()> {
    let media_transform = &transform.transform;
    let output_type = match set_first_acceptable_output_type(
        media_transform,
        &|subtype: &GUID| *subtype == MFAudioFormat_Float,
        None,
    ) {
        Ok(output_type) => output_type,
        Err(_) => {
            set_first_acceptable_output_type(media_transform, &|subtype: &GUID| *subtype == MFAudioFormat_PCM, None)?
        }
    };

    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
    let subtype = unsafe { output_type.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or(GUID::zeroed());
    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
    let bits_per_sample = unsafe { output_type.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) }.unwrap_or(0);
    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
    let sample_rate = unsafe { output_type.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
    if sample_rate == 0 {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "Media Foundation output no sample rate",
        ));
    }
    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
    let channel_count = unsafe { output_type.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
    if channel_count == 0 || channel_count as usize > ChannelMap::capacity() {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Media Foundation cannot output {channel_count} channels"),
        ));
    }

    let outputs_float = subtype == MFAudioFormat_Float;
    let expected_bits_per_sample = if outputs_float { 32 } else { 16 };
    if bits_per_sample != expected_bits_per_sample {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Media Foundation output {bits_per_sample}-bit samples"),
        ));
    }

    let channel_map = output_channel_map(&output_type, channel_count)?;
    let stream_info = output_stream_info(media_transform)?;

    let was_streaming = transform.output_stream_info.is_some();
    transform.output_stream_info = Some(stream_info);
    transform.output_sample_specification = SampleSpecification::new(sample_rate, channel_map);
    transform.outputs_float = outputs_float;
    // SAFETY: The borrowed `media_transform` holds a reference to the transform.
    if !was_streaming && unsafe { media_transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }.is_err() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Unknown,
            "Media Foundation decoder refused to start streaming",
        ));
    }
    Ok(())
}

fn submit_input(transform: &mut Transform, sample: IMFSample) -> DecoderErrorOr<()> {
    // SAFETY: `transform.transform` and `sample` hold references to the transform and the sample.
    let result = unsafe { transform.transform.ProcessInput(0, &sample, 0) };
    if let Err(error) = result {
        if error.code() == MF_E_NOTACCEPTING {
            transform.pending_input = Some(sample);
            return Ok(());
        }
        return Err(DecoderError::format(
            DecoderErrorCategory::Corrupted,
            format_args!(
                "Media Foundation decoder rejected a packet with result {:#x}",
                error.code().0 as u32
            ),
        ));
    }
    Ok(())
}

fn drain_unless_input_is_pending(transform: &Transform) {
    if transform.pending_input.is_some() || !transform.drain_requested {
        return;
    }
    // SAFETY: `transform.transform` holds a reference to the transform.
    let _ = unsafe { transform.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) };
    // SAFETY: `transform.transform` holds a reference to the transform.
    let _ = unsafe { transform.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
}

fn request_drain(transform: &mut Transform) {
    transform.drain_requested = true;
    drain_unless_input_is_pending(transform);
}

// Decodes the audio codecs we cannot ship decoders for through the ones Windows provides as Media Foundation
// transforms.
pub struct WindowsMediaFoundationAudioDecoder {
    codec_id: CodecID,
    container_sample_specification: SampleSpecification,
    codec_configuration: Box<[u8]>,

    transform: Option<Box<Transform>>,
    // Takes over once the transform it replaces has drained what it withheld.
    replacement_transform: Option<Box<Transform>>,
    end_of_stream_signaled: bool,

    // Each output sample is timed from the packet it was decoded from, and its frames are counted from there.
    output_timeline_start: Option<Duration>,
    frames_output_on_timeline: i64,

    // The interleaved samples of the output being written out.
    output_samples: Vec<f32>,
    output_sample_specification: SampleSpecification,
    output_frames_written: usize,
}

// SAFETY: The transforms are in the process's multithreaded apartment, and are only called through &mut self.
unsafe impl Send for WindowsMediaFoundationAudioDecoder {}

impl WindowsMediaFoundationAudioDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if codec.codec_id() != CodecID::AAC || !aac_audio_object_type_is_supported(codec) {
            return None;
        }

        start_media_foundation().ok()?;
        // Activating a transform to answer this costs enough that the answer is worth keeping.
        static TRANSFORM_IS_AVAILABLE: OnceLock<bool> = OnceLock::new();
        let transform_is_available = *TRANSFORM_IS_AVAILABLE.get_or_init(|| {
            let sample_specification = SampleSpecification::new(48_000, ChannelMap::stereo());
            let configuration = aac::create_configuration_record(
                aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
                sample_specification.sample_rate(),
                sample_specification.channel_count(),
                None,
                &aac::GeneralAudioSpecificConfig::default(),
            );
            let Ok(configuration) = configuration else {
                return false;
            };
            let Ok(input_type) = create_aac_input_type(&sample_specification, &configuration) else {
                return false;
            };
            create_decoder_transform(CodecID::AAC, &input_type, None).is_ok()
        });
        if !transform_is_available {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    }

    pub fn try_create(
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
        Ok(Box::new(Self::try_create_windows_media_foundation(
            codec_id,
            sample_specification,
            codec_initialization_data,
        )?))
    }

    fn try_create_windows_media_foundation(
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<WindowsMediaFoundationAudioDecoder> {
        if codec_id != CodecID::AAC {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("Media Foundation has no audio decoder for codec {codec_id}"),
            ));
        }

        start_media_foundation()?;
        let codec_configuration = try_copy_bytes(codec_initialization_data)?;
        Ok(WindowsMediaFoundationAudioDecoder::new(
            codec_id,
            sample_specification,
            codec_configuration,
        ))
    }

    fn new(codec_id: CodecID, sample_specification: &SampleSpecification, codec_configuration: Box<[u8]>) -> Self {
        Self {
            codec_id,
            container_sample_specification: *sample_specification,
            codec_configuration,
            transform: None,
            replacement_transform: None,
            end_of_stream_signaled: false,
            output_timeline_start: None,
            frames_output_on_timeline: 0,
            output_samples: Vec::new(),
            output_sample_specification: SampleSpecification::default(),
            output_frames_written: 0,
        }
    }

    fn ensure_transform_for_frame(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        let new_configuration = coded_frame.new_codec_configuration();
        let configuration_changed = new_configuration.is_some_and(|new_configuration| {
            !new_configuration.is_empty() && *new_configuration != *self.codec_configuration
        });
        if let Some(transform) = &self.transform
            && !configuration_changed
            && !transform.discard_intervals.needs_flush_before(coded_frame)
        {
            return Ok(());
        }

        let mut configuration: &[u8] = &self.codec_configuration;
        if configuration_changed {
            configuration = new_configuration.unwrap();
        }
        if configuration.is_empty() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Media Foundation cannot decode AAC without an Audio Specific Config",
            ));
        }

        let input_type = create_aac_input_type(&self.container_sample_specification, configuration)?;
        let mut transform = Box::new(Transform::new(create_decoder_transform(
            self.codec_id,
            &input_type,
            None,
        )?));
        // Some decoders refuse every output format until they have seen input, so this is retried when they ask.
        let _ = negotiate_output_format(&mut transform);

        if configuration_changed {
            self.codec_configuration = try_copy_bytes(configuration)?;
        }

        if self.transform.is_none() {
            self.transform = Some(transform);
            return Ok(());
        }
        request_drain(self.transform.as_mut().unwrap());
        self.replacement_transform = Some(transform);
        Ok(())
    }

    fn switch_to_replacement_transform(&mut self) {
        self.transform = Some(self.replacement_transform.take().unwrap());
    }

    fn copy_output_sample(&mut self, sample: &IMFSample) -> DecoderErrorOr<()> {
        let transform = self.transform.as_mut().unwrap();

        // The sample is copied, since a block may take only part of it.
        // SAFETY: `sample` holds a reference to the sample.
        let Ok(buffer) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Failed to read a Media Foundation output sample",
            ));
        };
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut length: u32 = 0;
        // SAFETY: `buffer` holds a reference, and the function writes the pointer to its memory and its data length.
        if unsafe { buffer.Lock(&raw mut data, None, Some(&raw mut length)) }.is_err() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Failed to lock a Media Foundation output buffer",
            ));
        }
        let _unlock_buffer = ScopeGuard::new(|| {
            // SAFETY: `buffer` holds a reference to the buffer, locked above, and nothing reads its memory after this.
            let _ = unsafe { buffer.Unlock() };
        });
        // SAFETY: The locked buffer holds the length of data that the function wrote, until it is unlocked.
        let data = unsafe { ak::slice_from_raw_parts(data.cast_const(), length as usize) };

        let sample_specification = transform.output_sample_specification;
        let mut sample_size = size_of::<i16>();
        if transform.outputs_float {
            sample_size = size_of::<f32>();
        }
        let frame_count = data
            .len()
            .checked_div(sample_size.wrapping_mul(usize::from(sample_specification.channel_count())))
            .unwrap();
        let sample_count = frame_count.wrapping_mul(usize::from(sample_specification.channel_count()));

        let mut previous_output_end = None;
        if let Some(output_timeline_start) = self.output_timeline_start {
            previous_output_end = Some(
                output_timeline_start
                    + Duration::from_time_units(
                        self.frames_output_on_timeline,
                        1,
                        self.output_sample_specification.sample_rate(),
                    ),
            );
        }
        let mut output_start = previous_output_end;
        // SAFETY: `sample` holds a reference to the sample.
        if let Ok(sample_time) = unsafe { sample.GetSampleTime() } {
            output_start = Some(duration_from_sample_time(sample_time));
        }
        let Some(output_start) = output_start else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Media Foundation decoder output a sample with no time",
            ));
        };

        // The MFT output's time can be slightly off our input time in both directions, so stamp our output with the
        // latest time before the MFT output's midpoint. Anything before that time is dropped, since the output is
        // monotonic.
        let output_midpoint = output_start
            + Duration::from_time_units(
                frame_count as i64,
                1,
                sample_specification.sample_rate().wrapping_mul(2),
            );
        let mut packet_start = None;
        while let Some(&first_timestamp) = transform.pending_coded_frame_timestamps.front()
            && first_timestamp <= output_midpoint
        {
            packet_start = transform.pending_coded_frame_timestamps.pop_front();
        }

        if let Some(packet_start) = packet_start {
            self.output_timeline_start = Some(packet_start);
            self.frames_output_on_timeline = 0;
        } else if previous_output_end.is_none() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Media Foundation decoder produced a sample that matches no packet",
            ));
        } else if self.output_sample_specification.sample_rate() != sample_specification.sample_rate() {
            self.output_timeline_start = previous_output_end;
            self.frames_output_on_timeline = 0;
        }

        self.output_samples.clear();
        libmedia_rust::decoder_try_alloc!(self.output_samples.try_reserve(sample_count));
        self.output_samples.resize(sample_count, 0.0);
        if transform.outputs_float {
            let (values, _) = data.as_chunks::<{ size_of::<f32>() }>();
            for (output_sample, value) in self.output_samples.iter_mut().zip(values) {
                *output_sample = f32::from_ne_bytes(*value);
            }
        } else {
            let (values, _) = data.as_chunks::<{ size_of::<i16>() }>();
            for (output_sample, value) in self.output_samples.iter_mut().zip(values) {
                *output_sample = f32::from(i16::from_ne_bytes(*value)) / 32768.0;
            }
        }

        self.output_sample_specification = sample_specification;
        self.output_frames_written = 0;
        Ok(())
    }

    fn write_output_into_block(&mut self, block: &mut AudioBlock) {
        let sample_specification = self.output_sample_specification;
        let channel_count = usize::from(sample_specification.channel_count());
        let sample_rate = sample_specification.sample_rate();
        let timestamp = self.output_timeline_start.unwrap()
            + Duration::from_time_units(self.frames_output_on_timeline, 1, sample_rate);

        let available_frame_count = self
            .output_samples
            .len()
            .checked_div(channel_count)
            .unwrap()
            .wrapping_sub(self.output_frames_written);
        let mut frame_count = available_frame_count.min(AudioBlock::max_frame_count(channel_count));
        frame_count = self
            .transform
            .as_ref()
            .unwrap()
            .discard_intervals
            .frames_until_next_boundary(timestamp, sample_rate, frame_count);
        block.initialize_at_media_time(sample_specification, timestamp, frame_count);

        for channel in 0..channel_count {
            let channel_data = block.channel_data_mut(channel);
            for (frame, channel_sample) in channel_data.iter_mut().enumerate() {
                *channel_sample = self.output_samples[self
                    .output_frames_written
                    .wrapping_add(frame)
                    .wrapping_mul(channel_count)
                    .wrapping_add(channel)];
            }
        }
        self.output_frames_written = self.output_frames_written.wrapping_add(frame_count);
        self.frames_output_on_timeline = self.frames_output_on_timeline.saturating_add(frame_count as i64);
    }
}

impl AudioDecoder for WindowsMediaFoundationAudioDecoder {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        if self.end_of_stream_signaled {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "Media Foundation decoder has been drained",
            ));
        }
        if self.replacement_transform.is_some()
            || self
                .transform
                .as_ref()
                .is_some_and(|transform| transform.pending_input.is_some())
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Media Foundation decoder has not taken the previous packet yet",
            ));
        }
        if coded_frame.data().len() > u32::MAX as usize {
            return Err(DecoderError::corrupted("Coded frame is too large for Media Foundation"));
        }

        self.ensure_transform_for_frame(coded_frame)?;

        let transform = if let Some(replacement_transform) = &mut self.replacement_transform {
            replacement_transform
        } else {
            self.transform.as_mut().unwrap()
        };
        let sample = create_input_sample(
            coded_frame.data(),
            coded_frame.presentation_timestamp(),
            coded_frame.duration(),
        )?;
        if transform.next_input_is_discontinuous {
            // SAFETY: `sample` holds a reference to the sample, and the key is a constant.
            let _ = unsafe { sample.SetUINT32(&MFSampleExtension_Discontinuity, TRUE.0 as u32) };
        }
        submit_input(transform, sample)?;
        transform.next_input_is_discontinuous = false;
        libmedia_rust::decoder_try_alloc!(transform.pending_coded_frame_timestamps.try_reserve(1));
        transform
            .pending_coded_frame_timestamps
            .push_back(coded_frame.presentation_timestamp());
        transform.discard_intervals.register_frame(coded_frame);
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.end_of_stream_signaled = true;
        if let Some(replacement_transform) = &mut self.replacement_transform {
            request_drain(replacement_transform);
        } else if let Some(transform) = &mut self.transform {
            request_drain(transform);
        }
    }

    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        while self.transform.is_some() {
            let has_unwritten_output = self.output_sample_specification.is_valid()
                && self.output_frames_written
                    < self
                        .output_samples
                        .len()
                        .checked_div(usize::from(self.output_sample_specification.channel_count()))
                        .unwrap();
            if has_unwritten_output {
                self.write_output_into_block(block);
                if self.transform.as_mut().unwrap().discard_intervals.should_discard(block) {
                    continue;
                }
                return Ok(());
            }

            let transform = self.transform.as_mut().unwrap();
            let output = process_output(&transform.transform, transform.output_stream_info.as_ref())?;
            match output {
                ProcessedOutput::Sample(sample) => {
                    self.copy_output_sample(&sample)?;
                    continue;
                }
                ProcessedOutput::OutputTypeNeeded => {
                    negotiate_output_format(transform)?;
                    continue;
                }
                ProcessedOutput::NeedsMoreInput => {}
            }

            if let Some(pending_input) = transform.pending_input.take() {
                submit_input(transform, pending_input)?;
                drain_unless_input_is_pending(transform);
                continue;
            }
            // A transform that was asked to drain has now output everything it withheld.
            if transform.drain_requested && self.replacement_transform.is_some() {
                self.switch_to_replacement_transform();
                continue;
            }
            break;
        }

        if self.end_of_stream_signaled {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "Media Foundation decoder has been drained",
            ));
        }
        Err(DecoderError::with_description(
            DecoderErrorCategory::NeedsMoreInput,
            "Media Foundation decoder needs more input",
        ))
    }

    fn flush(&mut self) {
        if self.replacement_transform.is_some() {
            self.switch_to_replacement_transform();
        }
        if let Some(transform) = &mut self.transform {
            // SAFETY: `transform.transform` holds a reference to the transform.
            let _ = unsafe { transform.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
            transform.pending_input = None;
            transform.drain_requested = false;
            transform.next_input_is_discontinuous = true;
            transform.pending_coded_frame_timestamps.clear();
            transform.discard_intervals.clear();
        }

        self.end_of_stream_signaled = false;
        self.output_samples.clear();
        self.output_frames_written = 0;
        self.output_timeline_start = None;
        self.frames_output_on_timeline = 0;
    }

    fn name(&self) -> String {
        "Media Foundation".to_string()
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
