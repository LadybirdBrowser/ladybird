/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_discard_intervals::AudioDiscardIntervals;
use crate::audio_toolbox::frameworks::*;
use crate::ffi::result_from_ffi;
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
use std::ffi::c_void;
use std::mem::offset_of;

struct Converter {
    converter: AudioConverterRef,
    output_sample_specification: SampleSpecification,
    frames_per_packet: Option<u32>,
    // Frames the converter has taken input for but not output yet, such as those that SBR delays.
    withheld_frame_count: i64,
    discard_intervals: AudioDiscardIntervals,
    packet_description: AudioStreamPacketDescription,
}

impl Drop for Converter {
    fn drop(&mut self) {
        if !self.converter.is_null() {
            // SAFETY: The converter is one that AudioConverterNew() made, and nothing uses it after this.
            unsafe { AudioConverterDispose(self.converter) };
        }
    }
}

// Our own unique result to be returned by the input callback to end a conversion without triggering EOS.
const CONVERTER_NEEDS_INPUT: OSStatus = i32::from_be_bytes(*b"moar");

// AudioBufferList ends in a single-element array that callers are expected to allocate past, so this reserves room
// for as many channels as a channel map can describe.
#[repr(C)]
struct ChannelMapAudioBufferList {
    buffer_count: u32,
    buffers: [AudioBuffer; ChannelMap::capacity()],
}

const _: () =
    assert!(offset_of!(ChannelMapAudioBufferList, buffer_count) == offset_of!(AudioBufferList, number_buffers));
const _: () = assert!(offset_of!(ChannelMapAudioBufferList, buffers) == offset_of!(AudioBufferList, buffers));

struct InputFormat {
    description: AudioStreamBasicDescription,
    magic_cookie: Box<[u8]>,
}

fn format_id_for_aac(parameters: Option<&aac::Parameters>) -> Option<AudioFormatID> {
    let Some(parameters) = parameters else {
        return Some(K_AUDIO_FORMAT_MPEG4_AAC);
    };
    if parameters.object_type_indication == aac::MPEG2_LOW_COMPLEXITY_OBJECT_TYPE_INDICATION {
        return Some(K_AUDIO_FORMAT_MPEG4_AAC);
    }
    if parameters.object_type_indication != aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION {
        return None;
    }
    let Some(audio_object_type) = parameters.audio_object_type else {
        return Some(K_AUDIO_FORMAT_MPEG4_AAC);
    };

    match audio_object_type {
        aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE => Some(K_AUDIO_FORMAT_MPEG4_AAC),
        aac::SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE => Some(K_AUDIO_FORMAT_MPEG4_AAC_HE),
        aac::LOW_DELAY_AUDIO_OBJECT_TYPE => Some(K_AUDIO_FORMAT_MPEG4_AAC_LD),
        aac::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE => Some(K_AUDIO_FORMAT_MPEG4_AAC_HE_V2),
        aac::ENHANCED_LOW_DELAY_AUDIO_OBJECT_TYPE => Some(K_AUDIO_FORMAT_MPEG4_AAC_ELD),
        _ => None,
    }
}

fn format_id_for_codec(codec: &ParsedCodec) -> Option<AudioFormatID> {
    match codec.codec_id() {
        CodecID::AAC => format_id_for_aac(codec.aac_parameters()),
        _ => None,
    }
}

fn platform_has_decoder_for_format(format_id: AudioFormatID) -> bool {
    let mut decoders_size: u32 = 0;
    // SAFETY: The specifier is the format ID, and the function writes the size.
    let status = unsafe {
        AudioFormatGetPropertyInfo(
            K_AUDIO_FORMAT_PROPERTY_DECODERS,
            size_of::<AudioFormatID>() as u32,
            (&raw const format_id).cast(),
            &raw mut decoders_size,
        )
    };
    if status != NO_ERR {
        return false;
    }
    decoders_size > 0
}

fn input_format_for_codec(
    codec_id: CodecID,
    container_sample_specification: &SampleSpecification,
    codec_configuration: &[u8],
) -> DecoderErrorOr<InputFormat> {
    let mut format = InputFormat {
        description: AudioStreamBasicDescription::default(),
        magic_cookie: Box::default(),
    };
    format.description.sample_rate = f64::from(container_sample_specification.sample_rate());
    format.description.channels_per_frame = u32::from(container_sample_specification.channel_count());

    match codec_id {
        CodecID::AAC => {
            if codec_configuration.is_empty() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "AudioToolbox cannot decode AAC without an Audio Specific Config",
                ));
            }
            format.description.format_id = K_AUDIO_FORMAT_MPEG4_AAC;
            format.magic_cookie = aac::elementary_stream_descriptor_for_configuration_record(codec_configuration)?;
            Ok(format)
        }
        _ => Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AudioToolbox has no decoder for codec {codec_id}"),
        )),
    }
}

fn resolve_input_description(format: &InputFormat) -> DecoderErrorOr<AudioStreamBasicDescription> {
    let mut description = format.description;
    if format.magic_cookie.is_empty() {
        return Ok(description);
    }

    let mut description_size = size_of::<AudioStreamBasicDescription>() as u32;
    // SAFETY: The specifier is the magic cookie's bytes, and the function writes at most the given size.
    let status = unsafe {
        AudioFormatGetProperty(
            K_AUDIO_FORMAT_PROPERTY_FORMAT_INFO,
            format.magic_cookie.len() as u32,
            format.magic_cookie.as_ptr().cast(),
            &raw mut description_size,
            (&raw mut description).cast(),
        )
    };
    if status != NO_ERR {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AudioToolbox could not read the codec configuration, status {status}"),
        ));
    }

    // A layered format such as HE-AAC lists every layer it can be decoded as, highest quality first.
    let format_info = AudioFormatInfo {
        asbd: description,
        magic_cookie: format.magic_cookie.as_ptr().cast(),
        magic_cookie_size: format.magic_cookie.len() as u32,
    };

    let mut list_size: u32 = 0;
    // SAFETY: The specifier is the format info, whose cookie outlives the call, and the function writes the size.
    let status = unsafe {
        AudioFormatGetPropertyInfo(
            K_AUDIO_FORMAT_PROPERTY_FORMAT_LIST,
            size_of::<AudioFormatInfo>() as u32,
            (&raw const format_info).cast(),
            &raw mut list_size,
        )
    };
    if status != NO_ERR {
        return Ok(description);
    }
    let mut layers = vec![
        AudioFormatListItem::default();
        (list_size as usize)
            .checked_div(size_of::<AudioFormatListItem>())
            .unwrap()
    ];
    // SAFETY: The list holds the size given, which the function writes at most.
    let status = unsafe {
        AudioFormatGetProperty(
            K_AUDIO_FORMAT_PROPERTY_FORMAT_LIST,
            size_of::<AudioFormatInfo>() as u32,
            (&raw const format_info).cast(),
            &raw mut list_size,
            layers.as_mut_ptr().cast(),
        )
    };
    if status != NO_ERR {
        return Ok(description);
    }
    layers.truncate(
        (list_size as usize)
            .checked_div(size_of::<AudioFormatListItem>())
            .unwrap(),
    );

    for layer in &layers {
        if platform_has_decoder_for_format(layer.asbd.format_id) {
            return Ok(layer.asbd);
        }
    }
    Ok(description)
}

fn planar_float_description(sample_rate: f64, channel_count: u32) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        sample_rate,
        format_id: K_AUDIO_FORMAT_LINEAR_PCM,
        format_flags: K_AUDIO_FORMAT_FLAGS_NATIVE_FLOAT_PACKED | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
        bytes_per_packet: size_of::<f32>() as u32,
        frames_per_packet: 1,
        bytes_per_frame: size_of::<f32>() as u32,
        channels_per_frame: channel_count,
        bits_per_channel: size_of::<f32>().wrapping_mul(8) as u32,
        reserved: 0,
    }
}

fn output_channel_map(converter: &Converter, channel_count: u32) -> DecoderErrorOr<ChannelMap> {
    let mut layout_size: u32 = 0;
    // SAFETY: AudioConverterNew() made the converter, only Drop disposes of it, and the function writes the size.
    let status = unsafe {
        AudioConverterGetPropertyInfo(
            converter.converter,
            K_AUDIO_CONVERTER_OUTPUT_CHANNEL_LAYOUT,
            &raw mut layout_size,
            std::ptr::null_mut(),
        )
    };
    if status != NO_ERR {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AudioToolbox did not describe its output channel layout, status {status}"),
        ));
    }
    if (layout_size as usize) < offset_of!(AudioChannelLayout, channel_descriptions) {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "AudioToolbox described its output channel layout incompletely",
        ));
    }

    // Word-sized storage keeps the layout aligned for its fields.
    let mut layout_storage = vec![
        0u32;
        (layout_size as usize)
            .max(size_of::<AudioChannelLayout>())
            .div_ceil(size_of::<u32>())
    ];
    // SAFETY: AudioConverterNew() made the converter, only Drop disposes of it, and at most the storage is written.
    let status = unsafe {
        AudioConverterGetProperty(
            converter.converter,
            K_AUDIO_CONVERTER_OUTPUT_CHANNEL_LAYOUT,
            &raw mut layout_size,
            layout_storage.as_mut_ptr().cast(),
        )
    };
    if status != NO_ERR {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AudioToolbox did not describe its output channel layout, status {status}"),
        ));
    }
    let mut channel_map = ChannelMap::invalid();
    // SAFETY: The storage holds a layout of the size that AudioToolbox wrote, and is aligned for it.
    let result = unsafe {
        ladybird_media_core_audio_channel_layout_to_channel_map(
            layout_storage.as_ptr().cast(),
            layout_size,
            &raw mut channel_map,
        )
    };
    if let Err(error) = result_from_ffi(&result) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AudioToolbox output an unsupported channel layout: {error}"),
        ));
    }
    if u32::from(channel_map.channel_count()) != channel_count {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "AudioToolbox output a channel layout that does not match its channel count",
        ));
    }
    Ok(channel_map)
}

// What the input callback reads and changes while a conversion runs.
struct InputContext<'a> {
    has_pending_packet: &'a mut bool,
    pending_packet: &'a [u8],
    has_replacement_converter: bool,
    end_of_stream_signaled: bool,
    frames_per_packet: Option<u32>,
    withheld_frame_count: &'a mut i64,
    packet_description: &'a mut AudioStreamPacketDescription,
}

unsafe extern "C" fn supply_input(
    _: AudioConverterRef,
    packet_count: *mut u32,
    buffers: *mut AudioBufferList,
    packet_descriptions: *mut *mut AudioStreamPacketDescription,
    user_data: *mut c_void,
) -> OSStatus {
    crate::rust_panic::abort_on_panic(|| {
        // SAFETY: The user data is the context that convert_into_block() passes, which outlives the conversion.
        let context = unsafe { &mut *user_data.cast::<InputContext<'_>>() };
        // SAFETY: AudioToolbox passes a list with room for the one buffer of a packet of compressed input.
        let buffer = unsafe { &mut (*buffers).buffers[0] };

        // A replacement converter is waiting for the pending packet, so this one only has to finish its output.
        if *context.has_pending_packet && !context.has_replacement_converter {
            *context.has_pending_packet = false;
            *context.withheld_frame_count = context
                .withheld_frame_count
                .saturating_add(i64::from(context.frames_per_packet.unwrap_or(0)));

            let packet = context.pending_packet;
            *context.packet_description = AudioStreamPacketDescription {
                start_offset: 0,
                variable_frames_in_packet: 0,
                data_byte_size: packet.len() as u32,
            };
            // SAFETY: AudioToolbox passes a count to write.
            unsafe { *packet_count = 1 };
            buffer.data = packet.as_ptr().cast_mut().cast();
            buffer.data_byte_size = packet.len() as u32;
            if !packet_descriptions.is_null() {
                // SAFETY: The description lives in the converter, which outlives the conversion.
                unsafe { *packet_descriptions = &raw mut *context.packet_description };
            }
            return NO_ERR;
        }

        // SAFETY: AudioToolbox passes a count to write.
        unsafe { *packet_count = 0 };
        buffer.data = std::ptr::null_mut();
        buffer.data_byte_size = 0;
        if context.end_of_stream_signaled || context.has_replacement_converter {
            return NO_ERR;
        }
        CONVERTER_NEEDS_INPUT
    })
}

pub struct AudioToolboxAudioDecoder {
    codec_id: CodecID,
    container_sample_specification: SampleSpecification,
    codec_configuration: Box<[u8]>,

    converter: Option<Box<Converter>>,
    // Takes over once the converter it replaces has output what it withheld.
    replacement_converter: Option<Box<Converter>>,

    pending_packet: Vec<u8>,
    pending_packet_timestamp: Duration,
    has_pending_packet: bool,
    converter_awaits_input: bool,
    end_of_stream_signaled: bool,

    // The converter's output carries no timestamps, so they are counted from the packet that started the timeline.
    output_timeline_start: Duration,
    frames_output_on_timeline: i64,
}

// SAFETY: An AudioConverter is not bound to the thread that created it, and the decoder only calls it through &mut self.
unsafe impl Send for AudioToolboxAudioDecoder {}

impl AudioToolboxAudioDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        let format_id = format_id_for_codec(codec)?;
        if !platform_has_decoder_for_format(format_id) {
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
        Ok(Box::new(Self::try_create_audio_toolbox(
            codec_id,
            sample_specification,
            codec_initialization_data,
        )?))
    }

    fn try_create_audio_toolbox(
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<AudioToolboxAudioDecoder> {
        if format_id_for_codec(&ParsedCodec::new(codec_id)).is_none() {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("AudioToolbox has no decoder for codec {codec_id}"),
            ));
        }

        let codec_configuration = try_copy_bytes(codec_initialization_data)?;
        Ok(AudioToolboxAudioDecoder::new(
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
            converter: None,
            replacement_converter: None,
            pending_packet: Vec::new(),
            pending_packet_timestamp: Duration::zero(),
            has_pending_packet: false,
            converter_awaits_input: true,
            end_of_stream_signaled: false,
            output_timeline_start: Duration::zero(),
            frames_output_on_timeline: 0,
        }
    }

    fn create_converter(
        codec_id: CodecID,
        container_sample_specification: &SampleSpecification,
        codec_configuration: &[u8],
    ) -> DecoderErrorOr<Box<Converter>> {
        let format = input_format_for_codec(codec_id, container_sample_specification, codec_configuration)?;
        let mut input_description = resolve_input_description(&format)?;
        if input_description.channels_per_frame == 0
            || input_description.channels_per_frame as usize > ChannelMap::capacity()
        {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!(
                    "AudioToolbox cannot output {} channels",
                    input_description.channels_per_frame
                ),
            ));
        }
        if input_description.sample_rate < 1.0 || input_description.sample_rate > f64::from(u32::MAX) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "AudioToolbox was given an invalid sample rate",
            ));
        }

        let mut converter = Box::new(Converter {
            converter: std::ptr::null_mut(),
            output_sample_specification: SampleSpecification::default(),
            frames_per_packet: None,
            withheld_frame_count: 0,
            discard_intervals: AudioDiscardIntervals::default(),
            packet_description: AudioStreamPacketDescription::default(),
        });

        let mut output_description =
            planar_float_description(input_description.sample_rate, input_description.channels_per_frame);
        // SAFETY: Both descriptions are read during the call, and the function writes the converter if it succeeds.
        let status = unsafe {
            AudioConverterNew(
                &raw const input_description,
                &raw const output_description,
                &raw mut converter.converter,
            )
        };
        if status != NO_ERR {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("AudioToolbox has no decoder for this format, status {status}"),
            ));
        }

        if !format.magic_cookie.is_empty() {
            // SAFETY: AudioConverterNew() made it, only Drop disposes of it, and the cookie outlives the call.
            let status = unsafe {
                AudioConverterSetProperty(
                    converter.converter,
                    K_AUDIO_CONVERTER_DECOMPRESSION_MAGIC_COOKIE,
                    format.magic_cookie.len() as u32,
                    format.magic_cookie.as_ptr().cast(),
                )
            };
            if status != NO_ERR {
                return Err(DecoderError::format(
                    DecoderErrorCategory::NotImplemented,
                    format_args!("AudioToolbox rejected the codec configuration, status {status}"),
                ));
            }
        }

        let mut description_size = size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: AudioConverterNew() made the converter, only Drop disposes of it, and at most the size is written.
        let status = unsafe {
            AudioConverterGetProperty(
                converter.converter,
                K_AUDIO_CONVERTER_CURRENT_INPUT_STREAM_DESCRIPTION,
                &raw mut description_size,
                (&raw mut input_description).cast(),
            )
        };
        if status != NO_ERR {
            return Err(DecoderError::format(
                DecoderErrorCategory::Unknown,
                format_args!("AudioToolbox did not describe its input format, status {status}"),
            ));
        }
        description_size = size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: AudioConverterNew() made the converter, only Drop disposes of it, and at most the size is written.
        let status = unsafe {
            AudioConverterGetProperty(
                converter.converter,
                K_AUDIO_CONVERTER_CURRENT_OUTPUT_STREAM_DESCRIPTION,
                &raw mut description_size,
                (&raw mut output_description).cast(),
            )
        };
        if status != NO_ERR {
            return Err(DecoderError::format(
                DecoderErrorCategory::Unknown,
                format_args!("AudioToolbox did not describe its output format, status {status}"),
            ));
        }

        let channel_map = output_channel_map(&converter, output_description.channels_per_frame)?;
        converter.output_sample_specification =
            SampleSpecification::new(output_description.sample_rate as u32, channel_map);
        if input_description.frames_per_packet != 0 {
            converter.frames_per_packet = Some(input_description.frames_per_packet);
        }
        Ok(converter)
    }

    fn ensure_converter_for_frame(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        let new_configuration = coded_frame.new_codec_configuration();
        let configuration_changed = new_configuration.is_some_and(|new_configuration| {
            !new_configuration.is_empty() && *new_configuration != *self.codec_configuration
        });
        if let Some(converter) = &self.converter
            && !configuration_changed
            && !converter.discard_intervals.needs_flush_before(coded_frame)
        {
            return Ok(());
        }

        let mut configuration: &[u8] = &self.codec_configuration;
        if configuration_changed {
            configuration = new_configuration.unwrap();
        }
        let converter = Self::create_converter(self.codec_id, &self.container_sample_specification, configuration)?;
        if configuration_changed {
            self.codec_configuration = configuration.into();
        }

        if self.converter.is_none() {
            self.converter = Some(converter);
        } else {
            self.replacement_converter = Some(converter);
        }
        Ok(())
    }

    fn start_output_timeline_at_pending_packet(&mut self) {
        let converter = self.converter.as_ref().unwrap();
        // Output that the converter is still withholding precedes this packet's own.
        let sample_rate = converter.output_sample_specification.sample_rate();
        self.output_timeline_start =
            self.pending_packet_timestamp - Duration::from_time_units(converter.withheld_frame_count, 1, sample_rate);
        self.frames_output_on_timeline = 0;
    }

    fn convert_into_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        let converter = self.converter.as_mut().unwrap();
        let sample_specification = converter.output_sample_specification;
        let channel_count = sample_specification.channel_count();
        let timestamp = self.output_timeline_start
            + Duration::from_time_units(self.frames_output_on_timeline, 1, sample_specification.sample_rate());
        let mut frame_capacity = AudioBlock::max_frame_count(usize::from(channel_count));
        frame_capacity = converter.discard_intervals.frames_until_next_boundary(
            timestamp,
            sample_specification.sample_rate(),
            frame_capacity,
        );
        block.initialize_at_media_time(sample_specification, timestamp, frame_capacity);

        let mut buffer_list = ChannelMapAudioBufferList {
            buffer_count: u32::from(channel_count),
            buffers: [AudioBuffer::default(); ChannelMap::capacity()],
        };
        for (buffer, channel_data) in buffer_list.buffers.iter_mut().zip(block.all_channel_data_mut()) {
            *buffer = AudioBuffer {
                number_channels: 1,
                data_byte_size: channel_data.len().wrapping_mul(size_of::<f32>()) as u32,
                data: channel_data.as_mut_ptr().cast(),
            };
        }

        let mut frame_count = frame_capacity as u32;
        let audio_converter = converter.converter;
        let mut context = InputContext {
            has_pending_packet: &mut self.has_pending_packet,
            pending_packet: &self.pending_packet,
            has_replacement_converter: self.replacement_converter.is_some(),
            end_of_stream_signaled: self.end_of_stream_signaled,
            frames_per_packet: converter.frames_per_packet,
            withheld_frame_count: &mut converter.withheld_frame_count,
            packet_description: &mut converter.packet_description,
        };
        // SAFETY: Only Converter's Drop disposes of it, the context outlives the call, and each buffer holds its count.
        let status = unsafe {
            AudioConverterFillComplexBuffer(
                audio_converter,
                supply_input,
                (&raw mut context).cast(),
                &raw mut frame_count,
                (&raw mut buffer_list).cast(),
                std::ptr::null_mut(),
            )
        };

        converter.withheld_frame_count = converter
            .withheld_frame_count
            .saturating_sub(i64::from(frame_count))
            .max(0);

        if status == CONVERTER_NEEDS_INPUT {
            self.converter_awaits_input = true;
        } else if status != NO_ERR {
            frame_count = 0;
        }
        self.frames_output_on_timeline = self.frames_output_on_timeline.saturating_add(i64::from(frame_count));

        if frame_count == 0 {
            block.clear();
        } else {
            block.trim(frame_count as usize);
        }

        if status != NO_ERR && status != CONVERTER_NEEDS_INPUT {
            return Err(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!("AudioToolbox failed to decode a packet with status {status}"),
            ));
        }
        Ok(())
    }
}

impl AudioDecoder for AudioToolboxAudioDecoder {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        if self.end_of_stream_signaled {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "AudioToolbox decoder has been drained",
            ));
        }
        if self.has_pending_packet {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "AudioToolbox decoder has not taken the previous packet yet",
            ));
        }
        if coded_frame.data().len() > u32::MAX as usize {
            return Err(DecoderError::corrupted("Coded frame is too large for AudioToolbox"));
        }

        self.ensure_converter_for_frame(coded_frame)?;

        self.pending_packet.clear();
        libmedia_rust::decoder_try_alloc!(self.pending_packet.try_reserve(coded_frame.data().len()));
        self.pending_packet.extend_from_slice(coded_frame.data());
        self.pending_packet_timestamp = coded_frame.presentation_timestamp();
        self.has_pending_packet = true;
        self.converter_awaits_input = false;
        self.replacement_converter
            .as_mut()
            .or(self.converter.as_mut())
            .unwrap()
            .discard_intervals
            .register_frame(coded_frame);

        if self.replacement_converter.is_none() {
            self.start_output_timeline_at_pending_packet();
        }
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.end_of_stream_signaled = true;
    }

    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        while self.converter.is_some() {
            let draining = self.end_of_stream_signaled || self.replacement_converter.is_some();
            if !draining && self.converter_awaits_input {
                break;
            }

            self.convert_into_block(block)?;
            if !block.is_empty() {
                if self.converter.as_mut().unwrap().discard_intervals.should_discard(block) {
                    continue;
                }
                return Ok(());
            }
            if !draining || self.replacement_converter.is_none() {
                break;
            }

            self.converter = self.replacement_converter.take();
            self.start_output_timeline_at_pending_packet();
        }

        if self.end_of_stream_signaled {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "AudioToolbox decoder has been drained",
            ));
        }
        Err(DecoderError::with_description(
            DecoderErrorCategory::NeedsMoreInput,
            "AudioToolbox decoder needs more input",
        ))
    }

    fn flush(&mut self) {
        if self.replacement_converter.is_some() {
            self.converter = self.replacement_converter.take();
        }
        if let Some(converter) = &mut self.converter {
            // SAFETY: The Converter owns the converter, which only its Drop disposes of.
            unsafe { AudioConverterReset(converter.converter) };
            converter.withheld_frame_count = 0;
            converter.discard_intervals.clear();
        }

        self.has_pending_packet = false;
        self.converter_awaits_input = true;
        self.end_of_stream_signaled = false;
        self.frames_output_on_timeline = 0;
    }

    fn name(&self) -> String {
        "AudioToolbox".to_string()
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
