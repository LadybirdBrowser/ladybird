/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::decoder_registrations::audio_decoders;
use crate::tests::read_test_file;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::aac;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::frame_flags::FrameFlags;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;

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
    let duration = Duration::from_time_units((frame_index as i64 + 1) * frames_per_packet, 1, sample_rate) - timestamp;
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

#[test]
fn resampling_contiguous_packets_preserves_contiguous_output() {
    use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;

    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(44100, ChannelMap::mono()),
        &[],
    )
    .unwrap();
    let mut converter = FFmpegAudioConverter::try_create().unwrap();
    converter
        .set_output_sample_specification(SampleSpecification::new(48000, ChannelMap::mono()))
        .unwrap();
    let mut input = Box::<AudioBlock>::default();
    let mut output = Box::<AudioBlock>::default();
    let mut next_frame = 0;
    let mut read_output = |converter: &mut FFmpegAudioConverter| loop {
        if let Err(error) = converter.retrieve_block(&mut output) {
            return error.category();
        }
        assert_eq!(output.first_frame_index(), next_frame);
        next_frame = output.end_frame_index();
    };

    for i in 0..147 {
        let packet = create_audio_frame(CodecID::S16LE, i, 1024, 44100, &[0; 2048]);
        decoder.receive_coded_data(&packet).unwrap();
        decoder.write_next_block(&mut input).unwrap();
        converter.push_block(&input).unwrap();
        assert_eq!(read_output(&mut converter), DecoderErrorCategory::NeedsMoreInput);
    }
    converter.signal_end_of_stream();
    assert_eq!(read_output(&mut converter), DecoderErrorCategory::EndOfStream);
    assert_eq!(next_frame, 160 * 1024);
}
