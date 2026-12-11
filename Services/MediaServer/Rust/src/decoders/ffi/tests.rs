/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::decoder_registrations::{audio_decoders, ffmpeg_video_decoders};
use crate::tests::{SetsFlagWhenDropped, read_test_file};
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::codecs::aac;
use libmedia_rust::color::coding_independent_code_points::{ColorPrimaries, MatrixCoefficients};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::video_frame_metadata::frame_plane_layout;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn read_ebml_number(data: &[u8], position: &mut usize, keep_length_marker: bool) -> Option<u64> {
    let first = data[*position];
    let length = first.leading_zeros() as usize + 1;
    let mut value = u64::from(first);
    if !keep_length_marker {
        value &= (1u64 << (8 - length)) - 1;
    }
    for &byte in &data[*position + 1..*position + length] {
        value = (value << 8) | u64::from(byte);
    }
    *position += length;
    let is_unknown_size = !keep_length_marker && value == (1u64 << (7 * length)) - 1;
    (!is_unknown_size).then_some(value)
}

#[derive(Default)]
struct MatroskaVideoFrames {
    cluster_timestamp: i64,
    track_number: u64,
    video_track_number: Option<u64>,
    frames: Vec<CodedFrame>,
}

impl MatroskaVideoFrames {
    // Collects the frames of the video track of a file that has no lacing and the default timestamp scale.
    fn collect(&mut self, data: &[u8]) {
        const SEGMENT: u64 = 0x1853_8067;
        const TRACKS: u64 = 0x1654_AE6B;
        const TRACK_ENTRY: u64 = 0xAE;
        const TRACK_NUMBER: u64 = 0xD7;
        const TRACK_TYPE: u64 = 0x83;
        const CLUSTER: u64 = 0x1F43_B675;
        const CLUSTER_TIMESTAMP: u64 = 0xE7;
        const BLOCK_GROUP: u64 = 0xA0;
        const BLOCK: u64 = 0xA1;
        const SIMPLE_BLOCK: u64 = 0xA3;

        const VIDEO_TRACK_TYPE: u64 = 1;

        let mut position = 0;
        while position < data.len() {
            let id = read_ebml_number(data, &mut position, true).unwrap();
            let size = read_ebml_number(data, &mut position, false).map_or(data.len() - position, |size| size as usize);
            let element = &data[position..position + size];
            position += size;
            let unsigned_integer = || element.iter().fold(0, |value, &byte| (value << 8) | u64::from(byte));
            match id {
                SEGMENT | TRACKS | TRACK_ENTRY | CLUSTER | BLOCK_GROUP => self.collect(element),
                TRACK_NUMBER => self.track_number = unsigned_integer(),
                TRACK_TYPE if unsigned_integer() == VIDEO_TRACK_TYPE => {
                    self.video_track_number = Some(self.track_number);
                }
                CLUSTER_TIMESTAMP => self.cluster_timestamp = unsigned_integer() as i64,
                BLOCK | SIMPLE_BLOCK => {
                    let mut header_size = 0;
                    let track_number = read_ebml_number(element, &mut header_size, false);
                    if track_number != self.video_track_number {
                        continue;
                    }
                    let relative_timestamp = i16::from_be_bytes([element[header_size], element[header_size + 1]]);
                    let timestamp = Duration::from_milliseconds(self.cluster_timestamp + i64::from(relative_timestamp));
                    let mut flags = FrameFlags::None;
                    if id == SIMPLE_BLOCK && element[header_size + 2] & 0x80 != 0 {
                        flags = FrameFlags::Keyframe;
                    }
                    self.frames.push(CodedFrame::new(
                        CodecID::VP9,
                        timestamp,
                        timestamp,
                        Duration::zero(),
                        flags,
                        element[header_size + 3..].into(),
                        None,
                    ));
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn read_vp9_frames(path: &str) -> Vec<CodedFrame> {
    let mut video_frames = MatroskaVideoFrames::default();
    video_frames.collect(&read_test_file(path));
    video_frames.frames
}

struct CodedAudioStream {
    codec: ParsedCodec,
    sample_specification: SampleSpecification,
    codec_initialization_data: Vec<u8>,
    frames: Vec<CodedFrame>,
    frame_count: usize,
}

fn create_audio_frame(
    codec_id: CodecID,
    frame_index: usize,
    frames_per_packet: i64,
    sample_rate: u32,
    data: &[u8],
) -> CodedFrame {
    let timestamp = Duration::from_time_units(frame_index as i64 * frames_per_packet, 1, sample_rate);
    let duration = Duration::from_time_units(frames_per_packet, 1, sample_rate);
    CodedFrame::new(
        codec_id,
        timestamp,
        timestamp,
        duration,
        FrameFlags::Keyframe,
        data.into(),
        None,
    )
}

fn read_adts_stream(path: &str) -> CodedAudioStream {
    const SAMPLE_RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    const FRAMES_PER_PACKET: i64 = 1024;

    let data = read_test_file(path);
    let audio_object_type = (data[2] >> 6) + 1;
    let sample_rate_index = (data[2] >> 2) & 0xF;
    let channel_configuration = ((data[2] & 1) << 2) | (data[3] >> 6);
    assert_eq!(channel_configuration, 2);
    let sample_rate = SAMPLE_RATES[usize::from(sample_rate_index)];

    let mut frames = Vec::new();
    let mut position = 0;
    while position + 7 <= data.len() {
        let header = &data[position..];
        assert_eq!(header[0], 0xFF);
        assert_eq!(header[1] & 0xF6, 0xF0);
        let header_size = if header[1] & 1 == 1 { 7 } else { 9 };
        let frame_size =
            (usize::from(header[3] & 3) << 11) | (usize::from(header[4]) << 3) | usize::from(header[5] >> 5);
        frames.push(create_audio_frame(
            CodecID::AAC,
            frames.len(),
            FRAMES_PER_PACKET,
            sample_rate,
            &header[header_size..frame_size],
        ));
        position += frame_size;
    }

    CodedAudioStream {
        codec: ParsedCodec::from_aac(aac::Parameters {
            object_type_indication: 0x40,
            audio_object_type: Some(u32::from(audio_object_type)),
        }),
        sample_specification: SampleSpecification::new(sample_rate, ChannelMap::stereo()),
        codec_initialization_data: vec![
            (audio_object_type << 3) | (sample_rate_index >> 1),
            ((sample_rate_index & 1) << 7) | (channel_configuration << 3),
        ],
        frame_count: frames.len() * FRAMES_PER_PACKET as usize,
        frames,
    }
}

// Reads a stream of MPEG-1 Layer III frames.
fn read_mp3_stream(path: &str) -> CodedAudioStream {
    const BIT_RATES: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const SAMPLE_RATES: [u32; 3] = [44100, 48000, 32000];
    const FRAMES_PER_PACKET: i64 = 1152;

    let data = read_test_file(path);
    let sample_rate = SAMPLE_RATES[usize::from((data[2] >> 2) & 3)];

    let mut frames = Vec::new();
    let mut position = 0;
    while position + 4 <= data.len() {
        let header = &data[position..];
        assert_eq!(header[0], 0xFF);
        assert_eq!(header[1] & 0xFE, 0xFA);
        let bit_rate = BIT_RATES[usize::from(header[2] >> 4)];
        let padding = usize::from((header[2] >> 1) & 1);
        let frame_size = (144_000 * bit_rate / sample_rate as usize + padding).min(header.len());
        frames.push(create_audio_frame(
            CodecID::MP3,
            frames.len(),
            FRAMES_PER_PACKET,
            sample_rate,
            &header[..frame_size],
        ));
        position += frame_size;
    }

    CodedAudioStream {
        codec: ParsedCodec::new(CodecID::MP3),
        sample_specification: SampleSpecification::new(sample_rate, ChannelMap::stereo()),
        codec_initialization_data: Vec::new(),
        frame_count: frames.len() * FRAMES_PER_PACKET as usize,
        frames,
    }
}

// Returns the names of the decoders that decoded the stream.
fn decode_with_every_audio_decoder_for(stream: &CodedAudioStream) -> Vec<String> {
    let mut decoder_names = Vec::new();
    for registration in audio_decoders() {
        if registration.capabilities(&CodecQuery::new(&stream.codec)).is_none() {
            continue;
        }
        let mut decoder = registration
            .create(
                stream.codec.codec_id(),
                &stream.sample_specification,
                &stream.codec_initialization_data,
            )
            .unwrap();
        assert!(!decoder.name().is_empty());
        decoder_names.push(decoder.name());

        let mut block = Box::<AudioBlock>::default();
        let mut decoded_frame_count = 0;
        let mut has_any_sound = false;
        // The blocks follow on from each other, to within the rounding of their timestamps.
        let mut expected_start = stream.frames[0].presentation_timestamp();
        let mut write_blocks = |decoder: &mut dyn AudioDecoder| {
            loop {
                match decoder.write_next_block(&mut block) {
                    Ok(()) => {
                        assert_eq!(*block.sample_specification(), stream.sample_specification);
                        assert!(block.frame_count() > 0);
                        assert!(block.media_time_start() >= expected_start - Duration::from_milliseconds(1));
                        assert!(block.media_time_start() <= expected_start + Duration::from_milliseconds(1));
                        expected_start = block.media_time_end();
                        decoded_frame_count += block.frame_count();
                        has_any_sound |= block.channel_data(0).iter().any(|&sample| sample != 0.0);
                    }
                    Err(error) => return error.category(),
                }
            }
        };
        for coded_frame in &stream.frames {
            decoder.receive_coded_data(coded_frame).unwrap();
            assert_eq!(write_blocks(decoder.as_mut()), DecoderErrorCategory::NeedsMoreInput);
        }
        decoder.signal_end_of_stream();
        assert_eq!(write_blocks(decoder.as_mut()), DecoderErrorCategory::EndOfStream);

        assert!(has_any_sound);
        assert_eq!(decoded_frame_count, stream.frame_count);

        decoder.flush();
        decoder.receive_coded_data(&stream.frames[0]).unwrap();
    }
    decoder_names
}

fn decode_all_output(decoder: &mut dyn VideoDecoder, frames: &mut Vec<Arc<VideoFrame>>) {
    loop {
        match decoder.take_next_output(&ColorMetadata::default(), None) {
            Ok(frame) => frames.push(frame),
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
                return;
            }
        }
    }
}

#[test]
fn the_ffmpeg_video_decoders_decode_vp9_into_frames_that_hold_their_pool_slots() {
    load_bundled_ffmpeg().unwrap();

    let vp9 = ParsedCodec::new(CodecID::VP9);
    let registrations = ffmpeg_video_decoders();
    assert!(!registrations.is_empty());
    assert_eq!(
        registrations[0].capabilities(&CodecQuery::new(&vp9)),
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: false
        })
    );
    assert_eq!(
        registrations[0].capabilities(&CodecQuery::new(&ParsedCodec::new(CodecID::Opus))),
        None
    );

    let mut decoder = registrations[0].create(CodecID::VP9, &[]).unwrap();
    assert!(!decoder.name().is_empty());
    assert!(!decoder.has_any_decode_in_progress());

    let freed_storage_count = Arc::new(AtomicUsize::new(0));
    let callback_was_destroyed = Arc::new(AtomicBool::new(false));
    decoder.set_storage_freed_callback(Some(Box::new({
        let freed_storage_count = freed_storage_count.clone();
        let sets_flag_when_dropped = SetsFlagWhenDropped(callback_was_destroyed.clone());
        move || {
            let _ = &sets_flag_when_dropped;
            freed_storage_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    decoder.set_decode_completed_callback(None);

    let coded_frames = read_vp9_frames("./vp9_in_webm.webm");
    assert_eq!(coded_frames.len(), 25);

    let mut frames = Vec::new();
    let mut last_timestamp = Duration::min();
    for coded_frame in &coded_frames[..4] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
        decode_all_output(decoder.as_mut(), &mut frames);
    }
    assert_eq!(frames.len(), 4);
    for (frame, coded_frame) in frames.iter().zip(&coded_frames) {
        assert_eq!(frame.timestamp(), coded_frame.presentation_timestamp());
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
        assert_eq!(frame.size(), Size::new(854, 480));
        assert_eq!(frame.bit_depth(), 8);
        assert_eq!(frame.subsampling(), Subsampling::yuv420());
        assert_eq!(frame.alpha_type(), None);
        assert!(frame.attached_alpha().is_none());
        assert_eq!(frame.storage().sender_id(), 0);

        let layout = frame.plane_layout_in_buffer().unwrap();
        assert_eq!(
            layout,
            frame_plane_layout(Size::new(854, 480), 8, Subsampling::yuv420(), false).unwrap()
        );
        let buffer = frame.pixel_buffer().unwrap();
        assert_eq!(buffer.size(), layout.total_byte_count as u64);
        let mapping = buffer.map_read_only().unwrap();
        let mut luma = vec![0u8; layout.y_size];
        mapping.copy_to(0, &mut luma).unwrap();
        assert!(luma.iter().any(|&sample| sample != luma[0]));
    }

    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 0);
    frames.pop();
    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 1);

    decoder.flush();
    decoder
        .receive_coded_data(&coded_frames[0], DecodeIntent::Output)
        .unwrap();
    decoder.signal_end_of_stream();
    let error = decoder
        .receive_coded_data(&coded_frames[1], DecodeIntent::Output)
        .unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert!(!error.description().is_empty());

    // The frames keep the pool and its callback alive after the decoder is gone.
    drop(decoder);
    assert!(!callback_was_destroyed.load(Ordering::SeqCst));
    let dropping_thread = std::thread::spawn(move || drop(frames));
    dropping_thread.join().unwrap();
    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 4);
    assert!(callback_was_destroyed.load(Ordering::SeqCst));
}

#[test]
fn a_frame_pool_lends_slots_that_frames_made_in_rust_hold() {
    let pool = VideoFramePool::create().unwrap();
    let freed_slot_count = Arc::new(AtomicUsize::new(0));
    pool.set_slot_freed_callback(Some(Box::new({
        let freed_slot_count = freed_slot_count.clone();
        move || {
            freed_slot_count.fetch_add(1, Ordering::SeqCst);
        }
    })));

    let layout = frame_plane_layout(Size::new(4, 4), 8, Subsampling::yuv420(), false).unwrap();
    let mut slot = pool.try_acquire(layout.total_byte_count).unwrap();
    assert_eq!(slot.size(), layout.total_byte_count);
    assert!(!slot.as_mut_ptr().is_null());
    let luma: Vec<u8> = (1..=16).collect();
    slot.copy_from(0, &luma);
    slot.copy_from(layout.u_offset, &[100; 4]);
    slot.copy_from(layout.v_offset, &[200; 4]);

    let frame = Arc::new(VideoFrame::new(
        Duration::zero(),
        Duration::from_milliseconds(40),
        Size::new(4, 4),
        8,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        slot.storage.clone(),
        None,
    ));
    drop(slot);
    let buffer = frame.pixel_buffer().unwrap();
    assert_eq!(buffer.size(), layout.total_byte_count as u64);
    let mapping = buffer.map_read_only().unwrap();
    let mut pixels = vec![0u8; layout.total_byte_count];
    mapping.copy_to(0, &mut pixels).unwrap();
    assert_eq!(pixels[..16], luma);
    assert_eq!(pixels[layout.u_offset..layout.u_offset + 4], [100; 4]);
    assert_eq!(pixels[layout.v_offset..layout.v_offset + 4], [200; 4]);

    // The pool hands out at most eight slots, and a slot is free again once the last frame holding it is dropped.
    let slots: Vec<AcquiredSlot> = (0..7)
        .map(|_| pool.try_acquire(layout.total_byte_count).unwrap())
        .collect();
    assert!(pool.try_acquire(layout.total_byte_count).is_none());
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 0);
    drop(mapping);
    drop(frame);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 1);

    // The slot is lent again with the buffer it had, which the frame that held it did not close.
    let reused_slot = pool.try_acquire(layout.total_byte_count).unwrap();
    let mapping = reused_slot.storage.pixel_buffer().unwrap().map_read_only().unwrap();
    mapping.copy_to(0, &mut pixels).unwrap();
    assert_eq!(pixels[..16], luma);
    drop(reused_slot);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 2);

    pool.shed_storage();
    drop(pool);
    drop(slots);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 9);
}

#[cfg(not(windows))]
#[test]
fn there_are_no_platform_software_video_decoders() {
    assert!(platform_software_video_decoders().is_empty());
}

#[test]
fn the_ffmpeg_video_decoders_take_av1_with_reserved_color_code_points() {
    load_bundled_ffmpeg().unwrap();

    // A configuration record whose sequence header has reserved color primaries and matrix coefficients.
    let record: [u8; 17] = [
        0x81, 0x08, 0x0c, 0x00, 0x0a, 0x0b, 0x0a, 0x3f, 0xc1, 0xdf, 0xc1, 0x0d, 0xfb, 0x20, 0x62, 0x00, 0x60,
    ];
    let codec = libmedia_rust::codec_parameters::parse_configuration_record(CodecID::AV1, &record).unwrap();
    let cicp = codec.av1_parameters().unwrap().optional_fields.cicp;
    assert_eq!(cicp.color_primaries(), ColorPrimaries::Reserved);
    assert_eq!(cicp.matrix_coefficients(), MatrixCoefficients::Reserved);

    let registrations = ffmpeg_video_decoders();
    assert!(registrations[0].capabilities(&CodecQuery::new(&codec)).is_some());
    assert!(registrations[0].create(CodecID::AV1, &record).is_ok());
}

#[test]
fn the_audio_decoders_decode_into_blocks() {
    load_bundled_ffmpeg().unwrap();

    let aac_decoder_names = decode_with_every_audio_decoder_for(&read_adts_stream("./bbb.adts"));
    let mp3_decoder_names = decode_with_every_audio_decoder_for(&read_mp3_stream("./bbb_without_stream_info.mp3"));
    assert!(!mp3_decoder_names.is_empty());

    // AudioToolbox decodes AAC, which FFmpeg is not built with a decoder of, and FFmpeg decodes MP3.
    #[cfg(target_os = "macos")]
    {
        assert_eq!(audio_decoders().len(), 2);
        assert_eq!(aac_decoder_names.len(), 1);
        assert_eq!(mp3_decoder_names.len(), 1);
        assert_ne!(aac_decoder_names[0], mp3_decoder_names[0]);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = aac_decoder_names;
}

#[test]
fn the_ffmpeg_audio_converter_converts_blocks_to_its_output_specification() {
    load_bundled_ffmpeg().unwrap();

    let mut converter = FFmpegAudioConverter::try_create().unwrap();
    let output_specification = SampleSpecification::new(24000, ChannelMap::mono());
    converter.set_output_sample_specification(output_specification).unwrap();

    let input_specification = SampleSpecification::new(48000, ChannelMap::stereo());
    let mut input = Box::<AudioBlock>::default();
    let mut output = Box::<AudioBlock>::default();
    let mut converted_frame_count = 0;
    let mut has_any_sound = false;
    let mut retrieve_blocks = |converter: &mut FFmpegAudioConverter| {
        loop {
            match converter.retrieve_block(&mut output) {
                Ok(()) => {
                    assert_eq!(*output.sample_specification(), output_specification);
                    converted_frame_count += output.frame_count();
                    has_any_sound |= output.channel_data(0).iter().any(|&sample| sample != 0.0);
                }
                Err(error) => return error.category(),
            }
        }
    };

    const INPUT_FRAME_COUNT: usize = 2048;
    for block_index in 0..4 {
        input.initialize_at_frame_index(
            input_specification,
            (block_index * INPUT_FRAME_COUNT) as i64,
            INPUT_FRAME_COUNT,
        );
        for channel in 0..2 {
            for (frame, sample) in input.channel_data_mut(channel).iter_mut().enumerate() {
                *sample = if (frame / 32) % 2 == 0 { 0.5 } else { -0.5 };
            }
        }
        converter.push_block(&input).unwrap();
        assert_eq!(retrieve_blocks(&mut converter), DecoderErrorCategory::NeedsMoreInput);
    }
    converter.signal_end_of_stream();
    assert_eq!(retrieve_blocks(&mut converter), DecoderErrorCategory::EndOfStream);

    assert!(has_any_sound);
    assert_eq!(converted_frame_count, 4 * INPUT_FRAME_COUNT / 2);

    converter.flush();
    assert!(
        converter
            .set_output_sample_specification(SampleSpecification::default())
            .is_err()
    );
}
