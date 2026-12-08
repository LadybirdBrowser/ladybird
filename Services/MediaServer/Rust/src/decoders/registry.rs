/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_decoder_registry::{AudioDecoderRegistration, CreatedAudioDecoder};
use libmedia_rust::codec_id::track_type_from_codec_id;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::{CodecQuery, DecoderCapabilities};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::decoder_selection::{
    AudioDecoderSelection, MAXIMUM_DECODER_COUNT_IN_SET, MAXIMUM_DECODER_SET_COUNT, VideoDecoderSelection,
};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::VideoDecoder;
use libmedia_rust::video_decoder_registry::{
    CreatedVideoDecoder, DecoderSearch, VideoDecoderInSet, VideoDecoderSet, VideoStreamTraits,
    create_video_decoder_in_set, video_decoder_set_capabilities,
};
use std::sync::{Arc, Mutex};

static INSTALLED_VIDEO_DECODER_SETS: Mutex<Option<Arc<Vec<VideoDecoderSet>>>> = Mutex::new(None);

fn installed_video_decoder_sets() -> Arc<Vec<VideoDecoderSet>> {
    INSTALLED_VIDEO_DECODER_SETS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .clone()
}

// Each process installs the sets of video decoders it uses, in priority order, before it decodes anything.
pub fn install_video_decoders(sets: Vec<VideoDecoderSet>) {
    assert!(sets.len() <= MAXIMUM_DECODER_SET_COUNT as usize);
    for set in &sets {
        if let VideoDecoderSet::Registrations(registrations) = set {
            assert!(registrations.len() <= MAXIMUM_DECODER_COUNT_IN_SET as usize);
        }
    }
    *INSTALLED_VIDEO_DECODER_SETS.lock().unwrap() = Some(Arc::new(sets));
}

pub fn video_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let codec_query = CodecQuery::new(codec);
    for set in installed_video_decoder_sets().iter() {
        let capabilities = match set {
            VideoDecoderSet::Registrations(registrations) => {
                video_decoder_set_capabilities(registrations, &codec_query)
            }
            VideoDecoderSet::Delegated(delegated) => (delegated.capabilities)(codec),
            VideoDecoderSet::Wrapping(_) => None,
        };
        if capabilities.is_some() {
            return capabilities;
        }
    }
    None
}

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
pub fn create_video_decoder(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    after: VideoDecoderSelection,
    traits: &VideoStreamTraits,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    if !after.has_value() {
        return create_video_decoder_starting_at(codec, codec_initialization_data, 0, 0, traits);
    }
    create_video_decoder_starting_at(
        codec,
        codec_initialization_data,
        after.set_index(),
        after.decoder_index().wrapping_add(1),
        traits,
    )
}

// Creates the first decoder that can decode the codec, from the given index of the given set onward.
pub fn create_video_decoder_starting_at(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    mut set_index: i32,
    mut first_decoder_index: u32,
    traits: &VideoStreamTraits,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("{} is not a video codec", codec.codec_id()),
        ));
    }

    let sets = installed_video_decoder_sets();
    let codec_query = CodecQuery::new(codec);
    assert!(set_index >= 0);
    while set_index < sets.len() as i32 {
        let decoder_or_error = match &sets[set_index as usize] {
            VideoDecoderSet::Registrations(registrations) => create_video_decoder_in_set(
                registrations,
                &codec_query,
                codec_initialization_data,
                first_decoder_index,
                DecoderSearch::FromIndexOnward,
            ),
            VideoDecoderSet::Delegated(delegated) => (delegated.create)(
                codec,
                codec_initialization_data,
                first_decoder_index,
                DecoderSearch::FromIndexOnward,
            ),
            VideoDecoderSet::Wrapping(wrapping) => (wrapping.create)(
                codec,
                codec_initialization_data,
                traits,
                first_decoder_index,
                set_index.wrapping_add(1),
            ),
        };
        if let Err(error) = &decoder_or_error
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            set_index = set_index.wrapping_add(1);
            first_decoder_index = 0;
            continue;
        }
        let decoder = decoder_or_error?;
        // A wrapping set's index holds a whole selection.
        assert!(
            decoder.index < MAXIMUM_DECODER_COUNT_IN_SET
                || matches!(sets[set_index as usize], VideoDecoderSet::Wrapping(_))
        );
        return Ok(CreatedVideoDecoder {
            decoder: decoder.decoder,
            selection: VideoDecoderSelection::new(set_index, decoder.index),
        });
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("Could not find a video decoder for codec {}", codec.codec_id()),
    ))
}

// Creates the decoder that a selection names, which must not be a decoder of a wrapping set.
pub fn create_video_decoder_at(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    selection: VideoDecoderSelection,
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    let sets = installed_video_decoder_sets();
    assert!(selection.has_value());
    assert!(selection.set_index() < sets.len() as i32);
    let decoder: VideoDecoderInSet = match &sets[selection.set_index() as usize] {
        VideoDecoderSet::Registrations(registrations) => create_video_decoder_in_set(
            registrations,
            &CodecQuery::new(codec),
            codec_initialization_data,
            selection.decoder_index(),
            DecoderSearch::OnlyAtIndex,
        ),
        VideoDecoderSet::Delegated(delegated) => (delegated.create)(
            codec,
            codec_initialization_data,
            selection.decoder_index(),
            DecoderSearch::OnlyAtIndex,
        ),
        VideoDecoderSet::Wrapping(_) => unreachable!(),
    }?;
    assert!(decoder.index == selection.decoder_index());
    Ok(decoder.decoder)
}

static INSTALLED_AUDIO_DECODER_SETS: Mutex<Option<Arc<Vec<&'static [AudioDecoderRegistration]>>>> = Mutex::new(None);

fn installed_audio_decoder_sets() -> Arc<Vec<&'static [AudioDecoderRegistration]>> {
    INSTALLED_AUDIO_DECODER_SETS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .clone()
}

// Each process installs the sets of audio decoders it hosts, in priority order, before it decodes anything.
pub fn install_audio_decoders(sets: Vec<&'static [AudioDecoderRegistration]>) {
    assert!(sets.len() <= MAXIMUM_DECODER_SET_COUNT as usize);
    for set in &sets {
        assert!(set.len() <= MAXIMUM_DECODER_COUNT_IN_SET as usize);
    }
    *INSTALLED_AUDIO_DECODER_SETS.lock().unwrap() = Some(Arc::new(sets));
}

pub fn audio_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let codec_query = CodecQuery::new(codec);
    for set in installed_audio_decoder_sets().iter() {
        for registration in *set {
            let capabilities = registration.capabilities(&codec_query);
            if capabilities.is_some() {
                return capabilities;
            }
        }
    }
    None
}

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
pub fn create_audio_decoder(
    codec: &ParsedCodec,
    sample_specification: &SampleSpecification,
    codec_initialization_data: &[u8],
    after: AudioDecoderSelection,
) -> DecoderErrorOr<CreatedAudioDecoder> {
    if track_type_from_codec_id(codec.codec_id()) != TrackType::Audio {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("{} is not an audio codec", codec.codec_id()),
        ));
    }

    let sets = installed_audio_decoder_sets();
    let codec_query = CodecQuery::new(codec);
    let mut set_index: i32 = 0;
    let mut first_decoder_index: u32 = 0;
    if after.has_value() {
        set_index = after.set_index();
        first_decoder_index = after.decoder_index().wrapping_add(1);
    }

    while set_index < sets.len() as i32 {
        let set = sets[set_index as usize];
        let mut decoder_index = first_decoder_index;
        while (decoder_index as usize) < set.len() {
            let registration = &set[decoder_index as usize];
            if registration.capabilities(&codec_query).is_none() {
                decoder_index = decoder_index.wrapping_add(1);
                continue;
            }
            let decoder_or_error =
                registration.create(codec.codec_id(), sample_specification, codec_initialization_data);
            if let Err(error) = &decoder_or_error
                && error.category() == DecoderErrorCategory::NotImplemented
            {
                decoder_index = decoder_index.wrapping_add(1);
                continue;
            }
            return Ok(CreatedAudioDecoder {
                decoder: decoder_or_error?,
                selection: AudioDecoderSelection::new(set_index, decoder_index),
            });
        }
        set_index = set_index.wrapping_add(1);
        first_decoder_index = 0;
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("Could not find an audio decoder for codec {}", codec.codec_id()),
    ))
}

// Asks the installed decoders for the codec's track type.
pub fn decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    match track_type_from_codec_id(codec.codec_id()) {
        TrackType::Audio => audio_decoder_capabilities(codec),
        TrackType::Video => video_decoder_capabilities(codec),
        TrackType::Subtitles | TrackType::Unknown => None,
    }
}

#[cfg(test)]
pub(crate) mod tests;
