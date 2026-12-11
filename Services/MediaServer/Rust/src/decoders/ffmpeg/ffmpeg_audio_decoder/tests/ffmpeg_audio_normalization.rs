/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::ffi::load_bundled_ffmpeg;
use crate::decoders::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track_type::TrackType;
use std::sync::Arc;

trait Sample: Copy {
    const MIN: Self;
    const MAX: Self;
    const SIZE: usize;
    fn append_little_endian(self, buffer: &mut Vec<u8>);
}

impl Sample for i16 {
    const MIN: Self = i16::MIN;
    const MAX: Self = i16::MAX;
    const SIZE: usize = 2;
    fn append_little_endian(self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&self.to_le_bytes());
    }
}

impl Sample for i32 {
    const MIN: Self = i32::MIN;
    const MAX: Self = i32::MAX;
    const SIZE: usize = 4;
    fn append_little_endian(self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&self.to_le_bytes());
    }
}

fn make_square_wav<T: Sample>(sample_count: usize) -> Vec<u8> {
    const CHANNEL_COUNT: u16 = 1;
    const SAMPLE_RATE: u32 = 8_000;
    let bits_per_sample = (T::SIZE * 8) as u16;
    let block_align = CHANNEL_COUNT * T::SIZE as u16;
    let byte_rate = SAMPLE_RATE * u32::from(block_align);

    let data_size = (sample_count * T::SIZE) as u32;
    let riff_chunk_size = 36 + data_size;

    let mut buffer = Vec::with_capacity(44 + data_size as usize);

    buffer.extend_from_slice(b"RIFF");
    buffer.extend_from_slice(&riff_chunk_size.to_le_bytes());
    buffer.extend_from_slice(b"WAVE");

    buffer.extend_from_slice(b"fmt ");
    buffer.extend_from_slice(&16u32.to_le_bytes());
    buffer.extend_from_slice(&1u16.to_le_bytes());
    buffer.extend_from_slice(&CHANNEL_COUNT.to_le_bytes());
    buffer.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buffer.extend_from_slice(&byte_rate.to_le_bytes());
    buffer.extend_from_slice(&block_align.to_le_bytes());
    buffer.extend_from_slice(&bits_per_sample.to_le_bytes());

    buffer.extend_from_slice(b"data");
    buffer.extend_from_slice(&data_size.to_le_bytes());

    for sample_index in 0..sample_count {
        let sample = if sample_index % 2 == 0 { T::MIN } else { T::MAX };
        sample.append_little_endian(&mut buffer);
    }

    buffer
}

fn decode_and_expect<T: Sample>() {
    const SAMPLE_COUNT: usize = 2048;
    let wav_data = make_square_wav::<T>(SAMPLE_COUNT);
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&wav_data);
    let demuxer = create_demuxer(&stream).unwrap();

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());
    let track = &tracks[0];
    let mut reader = demuxer.create_context_for_track(track).unwrap();

    let mut saw_negative_full_scale_sample = false;
    let mut saw_positive_peak_sample = false;
    let mut decoded_frame_count = 0;

    let mut decoder: Option<Box<dyn AudioDecoder>> = None;
    let mut block = Box::<AudioBlock>::default();
    let mut write_available_blocks = |decoder: &mut dyn AudioDecoder| loop {
        if let Err(error) = decoder.write_next_block(&mut block) {
            return error.category();
        }
        assert!(!block.is_empty());
        for channel in 0..usize::from(block.channel_count()) {
            for &sample in block.channel_data(channel) {
                assert!(sample >= -1.0);
                if T::SIZE >= size_of::<i32>() {
                    assert!(sample <= 1.0);
                } else {
                    assert!(sample < 1.0);
                }
                if sample == -1.0 {
                    saw_negative_full_scale_sample = true;
                }
                if sample > 0.0 {
                    saw_positive_peak_sample = true;
                }
            }
        }
        decoded_frame_count += block.frame_count();
    };

    loop {
        let frame = match reader.get_next_sample_for_track() {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        if let Some(codec_initialization_data) = frame.new_codec_configuration() {
            load_bundled_ffmpeg().unwrap();
            decoder = Some(
                FFmpegAudioDecoder::try_create(
                    frame.codec_id(),
                    &track.audio_data().sample_specification,
                    codec_initialization_data,
                )
                .unwrap(),
            );
        }
        let decoder = decoder.as_mut().unwrap();
        decoder.receive_coded_data(&frame).unwrap();
        assert_eq!(
            write_available_blocks(decoder.as_mut()),
            DecoderErrorCategory::NeedsMoreInput
        );
    }
    let decoder = decoder.as_mut().unwrap();
    decoder.signal_end_of_stream();
    assert_eq!(
        write_available_blocks(decoder.as_mut()),
        DecoderErrorCategory::EndOfStream
    );

    assert_eq!(decoded_frame_count, SAMPLE_COUNT);
    assert!(saw_negative_full_scale_sample);
    assert!(saw_positive_peak_sample);
}

#[test]
fn signed_16bit_pcm_to_float() {
    decode_and_expect::<i16>();
}

#[test]
fn signed_32bit_pcm_to_float() {
    decode_and_expect::<i32>();
}
