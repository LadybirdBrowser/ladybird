/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use crate::ffmpeg::ffmpeg_decoder_shim::{FFmpegLibrary, load_system_library};
use crate::ffmpeg::ffmpeg_video_decoder::tests::demux_preferred_track;
use crate::tests::skip_unless_decoders_are_required;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codecs::aac;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::track_type::TrackType;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigurationPlacement {
    Decoder,
    FirstFrame,
}

fn decode_aac_lc_with_configuration(
    library: FFmpegLibrary,
    configuration: &[u8],
    placement: ConfigurationPlacement,
) -> Vec<f32> {
    let mut demuxed = demux_preferred_track("./aac_lc_in_matroska.mka", TrackType::Audio);

    let mut decoder_configuration: &[u8] = &[];
    if placement == ConfigurationPlacement::Decoder {
        decoder_configuration = configuration;
    }
    let mut decoder = FFmpegAudioDecoder::try_create_with_library(
        library,
        CodecID::AAC,
        &demuxed.track.audio_data().sample_specification,
        decoder_configuration,
    )
    .unwrap();

    let mut samples = Vec::new();
    let mut drain = |decoder: &mut FFmpegAudioDecoder| {
        let mut block = Box::<AudioBlock>::default();
        loop {
            if let Err(error) = decoder.write_next_block(&mut block) {
                return error;
            }
            for frame in 0..block.frame_count() {
                for channel in 0..usize::from(block.channel_count()) {
                    samples.push(block.channel_data(channel)[frame]);
                }
            }
        }
    };

    let mut is_first_frame = true;
    loop {
        let sample = match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => sample,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        // Rebuild each frame so that only the configuration under test reaches the decoder.
        let mut frame = CodedFrame::new(
            sample.codec_id(),
            sample.presentation_timestamp(),
            sample.decode_timestamp(),
            sample.duration(),
            sample.flags(),
            sample.data().into(),
            None,
        );
        if placement == ConfigurationPlacement::FirstFrame && is_first_frame {
            frame.set_new_codec_configuration(configuration.into());
        }
        is_first_frame = false;
        decoder.receive_coded_data(&frame).unwrap();
        assert_eq!(drain(&mut decoder).category(), DecoderErrorCategory::NeedsMoreInput);
    }
    decoder.signal_end_of_stream();
    assert_eq!(drain(&mut decoder).category(), DecoderErrorCategory::EndOfStream);
    samples
}

// hls.js 0.12.4 declares SBR at the core's own rate over AAC-LC, which FFmpeg decodes into a distorted core.
#[test]
fn aac_with_spectral_band_replication_at_the_core_sample_rate_decodes_as_its_core() {
    load_bundled_ffmpeg().unwrap();
    load_system_library();
    let Some(library) = FFmpegLibrary::system().filter(|library| library.has_decoder(CodecID::AAC)) else {
        skip_unless_decoders_are_required("No system FFmpeg decodes AAC");
        return;
    };

    // AAC-LC at 48000 Hz, stereo.
    let low_complexity = [0x11, 0x90];
    // The same core under hierarchical SBR signaling at 48000 Hz.
    let hierarchical = [0x29, 0x91, 0x88, 0x00];
    let backward_compatible = aac::create_configuration_record(
        aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        48000,
        2,
        Some(48000),
        &aac::GeneralAudioSpecificConfig::default(),
    )
    .unwrap();

    let expected = decode_aac_lc_with_configuration(library, &low_complexity, ConfigurationPlacement::Decoder);
    assert!(!expected.is_empty());
    for placement in [ConfigurationPlacement::Decoder, ConfigurationPlacement::FirstFrame] {
        assert_eq!(
            decode_aac_lc_with_configuration(library, &hierarchical, placement),
            expected
        );
        assert_eq!(
            decode_aac_lc_with_configuration(library, &backward_compatible, placement),
            expected
        );
    }
}
