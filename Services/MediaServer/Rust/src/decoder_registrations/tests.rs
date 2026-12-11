/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::decoder_registrations::audio_decoders;
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::track_type::TrackType;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;

// FFmpeg's audio decoder comes after the platform's, where there is one.
#[cfg(any(target_os = "macos", windows))]
const FFMPEG_AUDIO_DECODER_INDEX: usize = 1;
#[cfg(not(any(target_os = "macos", windows)))]
const FFMPEG_AUDIO_DECODER_INDEX: usize = 0;

#[test]
fn ffmpeg_decoder_capabilities() {
    load_bundled_ffmpeg().unwrap();

    let ffmpeg_capabilities = |codec: &ParsedCodec| -> Option<DecoderCapabilities> {
        if track_type_from_codec_id(codec.codec_id()) == TrackType::Audio {
            return audio_decoders()[FFMPEG_AUDIO_DECODER_INDEX].capabilities(&CodecQuery::new(codec));
        }
        ffmpeg_video_decoders()[0].capabilities(&CodecQuery::new(codec))
    };

    for codec_id in [
        CodecID::VP8,
        CodecID::VP9,
        CodecID::MP3,
        CodecID::AV1,
        CodecID::Theora,
        CodecID::Vorbis,
        CodecID::Opus,
        CodecID::FLAC,
        CodecID::U8,
        CodecID::S16LE,
        CodecID::S24LE,
        CodecID::S32LE,
        CodecID::F32LE,
        CodecID::ALaw,
        CodecID::MuLaw,
    ] {
        let capabilities = ffmpeg_capabilities(&ParsedCodec::new(codec_id));
        assert!(capabilities.is_some());
        assert!(capabilities.unwrap().smooth);
        assert_eq!(
            capabilities.unwrap().power_efficient,
            track_type_from_codec_id(codec_id) == TrackType::Audio
        );
    }

    for codec_id in [CodecID::H264, CodecID::H265, CodecID::AAC] {
        assert!(ffmpeg_capabilities(&ParsedCodec::new(codec_id)).is_none());
    }
}

#[cfg(target_os = "macos")]
mod audiotoolbox {
    use super::*;
    use crate::decoder_registrations::install_media_server_decoders;
    use crate::decoders::registry::create_audio_decoder;
    use crate::decoders::registry::tests::lock_installed_decoders_for_test;
    use libaudio_rust::channel_map::ChannelMap;
    use libaudio_rust::sample_specification::SampleSpecification;
    use libmedia_rust::codec_parameters::parse_codec_parameters_string;
    use libmedia_rust::decoder_selection::AudioDecoderSelection;

    #[test]
    fn audiotoolbox_decoder_capabilities() {
        let audiotoolbox_capabilities = |codec: &ParsedCodec| audio_decoders()[0].capabilities(&CodecQuery::new(codec));
        for codec_string in [
            "mp4a.40.2",
            "mp4a.40.5",
            "mp4a.40.23",
            "mp4a.40.29",
            "mp4a.40.39",
            "mp4a.67",
        ] {
            let codec = parse_codec_parameters_string(codec_string);
            assert!(codec.is_some());
            let capabilities = audiotoolbox_capabilities(&codec.unwrap());
            assert!(capabilities.is_some());
            assert!(capabilities.unwrap().smooth);
            assert!(capabilities.unwrap().power_efficient);
        }

        let aac_main = parse_codec_parameters_string("mp4a.40.1");
        assert!(aac_main.is_some());
        assert!(audiotoolbox_capabilities(&aac_main.unwrap()).is_none());

        assert!(audiotoolbox_capabilities(&ParsedCodec::new(CodecID::Vorbis)).is_none());
    }

    #[test]
    fn aac_selects_the_audiotoolbox_decoder_first() {
        load_bundled_ffmpeg().unwrap();
        let _guard = lock_installed_decoders_for_test();
        install_media_server_decoders();

        let created = create_audio_decoder(
            &ParsedCodec::new(CodecID::AAC),
            &SampleSpecification::new(48_000, ChannelMap::stereo()),
            &[],
            AudioDecoderSelection::default(),
        )
        .unwrap();
        assert_eq!(created.selection, AudioDecoderSelection::new(0, 0));
        assert_eq!(created.decoder.name(), "AudioToolbox");
    }
}
