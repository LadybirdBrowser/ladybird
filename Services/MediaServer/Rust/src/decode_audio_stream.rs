/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use crate::decoders::ffi::FFmpegAudioConverter;
use crate::decoders::registry::create_audio_decoder;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_parameters::parsed_codec_for_coded_frame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::decoder_selection::AudioDecoderSelection;
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track_type::TrackType;
use std::sync::Arc;

// Linear PCM audio held entirely in memory: one Vector of samples per channel, all of equal length.
#[derive(Default)]
pub struct DecodedAudioData {
    pub sample_specification: SampleSpecification,
    pub channels: Vec<Vec<f32>>,
}

// Materializing an entire stream can require a large amount of memory for long inputs, so all sample storage is
// allocated fallibly and any failure is reported as a decoder error instead of crashing the process.
fn append_block_samples(
    block: &AudioBlock,
    data: &mut DecodedAudioData,
    maximum_decoded_byte_count: usize,
) -> DecoderErrorOr<()> {
    if block.frame_count() == 0 {
        return Ok(());
    }

    let cursor = data.channels.first().map_or(0, Vec::len);
    let placement = block.placement_at(cursor as i64);
    if placement.source_offset == block.frame_count() {
        return Ok(());
    }

    if !data.sample_specification.is_valid() {
        data.sample_specification = *block.sample_specification();
        let channel_count = usize::from(block.channel_count());
        if data.channels.try_reserve_exact(channel_count).is_err() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Unable to allocate channel storage",
            ));
        }
        data.channels.resize_with(channel_count, Vec::new);
    }
    assert!(usize::from(block.channel_count()) == data.channels.len());

    let frames = block.frame_count().wrapping_sub(placement.source_offset);
    let new_frame_count = cursor
        .checked_add(placement.silent_frames)
        .and_then(|start| start.checked_add(frames));
    let new_byte_count = new_frame_count
        .and_then(|frame_count| frame_count.checked_mul(data.channels.len()))
        .and_then(|sample_count| sample_count.checked_mul(size_of::<f32>()));
    if new_byte_count.is_none_or(|byte_count| byte_count > maximum_decoded_byte_count) {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Decoded audio stream is too large",
        ));
    }

    for (channel, channel_samples) in data.channels.iter_mut().enumerate() {
        let channel_data = &block.channel_data(channel)[placement.source_offset..];
        if channel_samples
            .try_reserve(new_frame_count.unwrap().wrapping_sub(cursor))
            .is_err()
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Unable to allocate sample storage",
            ));
        }
        channel_samples.resize(cursor.wrapping_add(placement.silent_frames), 0.0);
        channel_samples.extend_from_slice(channel_data);
    }
    Ok(())
}

fn push_decoded_block(
    converter: &mut dyn AudioConverter,
    target_specification: &mut Option<SampleSpecification>,
    output_sample_rate: Option<u32>,
    block: &AudioBlock,
) -> DecoderErrorOr<()> {
    if block.frame_count() == 0 {
        return Ok(());
    }

    let target_specification = *target_specification.get_or_insert_with(|| {
        SampleSpecification::new(
            output_sample_rate.unwrap_or(block.sample_specification().sample_rate()),
            *block.sample_specification().channel_map(),
        )
    });
    if let Err(error) = converter.set_output_sample_specification(target_specification) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Unable to configure sample conversion: {}", error.string_literal()),
        ));
    }
    if let Err(error) = converter.push_block(block) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Sample specification conversion failed: {}", error.string_literal()),
        ));
    }

    Ok(())
}

fn retrieve_next_converted_block(
    decoder: &mut dyn AudioDecoder,
    converter: &mut dyn AudioConverter,
    target_specification: &mut Option<SampleSpecification>,
    output_sample_rate: Option<u32>,
    block: &mut AudioBlock,
) -> DecoderErrorOr<()> {
    loop {
        let retrieve_result = converter.retrieve_block(block);
        let Err(retrieve_error) = retrieve_result else {
            return Ok(());
        };
        if retrieve_error.category() != DecoderErrorCategory::NeedsMoreInput {
            return Err(retrieve_error);
        }

        let block_result = decoder.write_next_block(block);
        if let Err(block_error) = block_result {
            if block_error.category() != DecoderErrorCategory::EndOfStream {
                return Err(block_error);
            }
            converter.signal_end_of_stream();
            continue;
        }

        push_decoded_block(converter, target_specification, output_sample_rate, block)?;
        block.clear();
    }
}

// Padding, an encoder's alignment or a generously sized buffer leaves bytes behind the last frame, so once a
// stream has produced samples, data that no longer parses ends the audio instead of discarding it.
fn is_trailing_data(data: &DecodedAudioData, error: &DecoderError) -> bool {
    error.category() == DecoderErrorCategory::Corrupted && data.sample_specification.is_valid()
}

// Demuxes and decodes the preferred audio track of the provided stream in its entirety, converting every decoded block
// to a single sample specification: the requested output sample rate (or the stream's native rate) combined with the
// stream's native channel map. Routing all blocks through the converter also makes streams whose sample specification
// changes mid-stream come out uniform.
pub fn decode_entire_audio_stream(
    stream: &Arc<dyn MediaStream>,
    output_sample_rate: Option<u32>,
    maximum_decoded_byte_count: usize,
) -> DecoderErrorOr<DecodedAudioData> {
    let demuxer = create_demuxer(stream)?;
    let mut track = demuxer.get_preferred_track_for_type(TrackType::Audio)?;
    if track.is_none() {
        // NB: Not all containers mark a default track; fall back to the first audio track in that case.
        let audio_tracks = demuxer.get_tracks_for_type(TrackType::Audio)?;
        if audio_tracks.is_empty() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Stream contains no audio track",
            ));
        }
        track = audio_tracks.into_iter().next();
    }
    let track = track.unwrap();
    let mut demuxer_track_reader = demuxer.create_context_for_track(&track)?;

    let mut decoder: Option<Box<dyn AudioDecoder>> = None;
    let mut converter = libmedia_rust::decoder_try_alloc!(FFmpegAudioConverter::try_create());

    let mut data = DecodedAudioData::default();
    let mut target_specification: Option<SampleSpecification> = None;

    let mut block = AudioBlock::default();
    let mut end_of_stream_reached = false;
    while !end_of_stream_reached {
        let sample_result = demuxer_track_reader.get_next_sample_for_track();
        match sample_result {
            Err(sample_error) => {
                if sample_error.category() != DecoderErrorCategory::EndOfStream
                    && !is_trailing_data(&data, &sample_error)
                {
                    return Err(sample_error);
                }
                let Some(decoder) = &mut decoder else {
                    break;
                };
                decoder.signal_end_of_stream();
            }
            Ok(sample) => {
                if decoder.is_none() {
                    let Some(codec_initialization_data) = sample.new_codec_configuration() else {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::Corrupted,
                            "Coded frame starting a decode sequence carries no codec configuration",
                        ));
                    };
                    decoder = Some(
                        create_audio_decoder(
                            &parsed_codec_for_coded_frame(&sample, track.parsed_codec()),
                            &track.audio_data().sample_specification,
                            codec_initialization_data,
                            AudioDecoderSelection::default(),
                        )?
                        .decoder,
                    );
                }
                // A frame the decoder cannot read costs only the audio it carried; the frames behind it still decode.
                if let Err(error) = decoder.as_mut().unwrap().receive_coded_data(&sample)
                    && error.category() != DecoderErrorCategory::Corrupted
                {
                    return Err(error);
                }
            }
        }

        loop {
            let block_result = retrieve_next_converted_block(
                &mut **decoder.as_mut().unwrap(),
                &mut converter,
                &mut target_specification,
                output_sample_rate,
                &mut block,
            );
            if let Err(block_error) = block_result {
                if block_error.category() == DecoderErrorCategory::NeedsMoreInput {
                    break;
                }
                if block_error.category() == DecoderErrorCategory::EndOfStream || is_trailing_data(&data, &block_error)
                {
                    end_of_stream_reached = true;
                    break;
                }
                return Err(block_error);
            }

            append_block_samples(&block, &mut data, maximum_decoded_byte_count)?;
        }
    }

    if !data.sample_specification.is_valid() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "Audio stream contains no samples",
        ));
    }

    Ok(data)
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
