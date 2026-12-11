/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod ogg_demuxer {
    use crate::tests::*;
    use ak::time::Duration;
    use libmedia_rust::containers::ogg::ogg_demuxer::OggDemuxer;
    use libmedia_rust::decoder_error::DecoderErrorOr;
    use libmedia_rust::demuxer::Demuxer;
    use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
    use libmedia_rust::media_stream::MediaStream;
    use libmedia_rust::track_type::TrackType;
    use std::sync::Arc;

    // sine_opus_1005ms.ogg: 48 kHz mono Opus, 48240 samples after a pre-skip of 312, packets of 960 samples.
    const OPUS_SAMPLE_COUNT: i64 = 48240;
    // theora_vorbis_10fps.ogg: 64x48 Theora at 10 fps with a keyframe every 10 frames, beside 8 kHz mono Vorbis, 3 s.
    const THEORA_FRAME_COUNT: usize = 30;

    fn read_fixture(path: &str) -> Vec<u8> {
        read_test_file(path)
    }

    fn demuxer_for(data: &[u8]) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(data);
        OggDemuxer::from_stream(&stream)
    }

    fn spin_until_or_deadline(event_loop: &ManuallyPumpedEventLoop, condition: impl FnMut() -> bool) -> bool {
        event_loop.pump_until(condition, Duration::from_seconds(5))
    }

    #[test]
    fn demuxer_feeds_decoders_to_the_end() {
        let _installed_decoders = streams::install_audio_decoders_for_test();
        streams::decode_audio(
            "Ogg/sine_opus_1005ms.ogg",
            48000,
            1,
            OPUS_SAMPLE_COUNT as usize,
            None,
            None,
        );
        streams::decode_audio("buffered-ranges/tone_flac.ogg", 44100, 1, 1_323_000, None, None);
    }

    #[test]
    fn theora_frames_decode_to_the_end() {
        use crate::decoders::registry::install_video_decoders;
        use crate::decoders::registry::tests::lock_installed_decoders_for_test;
        use crate::producers::decoded_video_producer::DecodedVideoProducer;
        use libmedia_rust::pipeline_status::PipelineStatus;
        use libmedia_rust::producers::video_producer::VideoProducer;
        use libmedia_rust::video_decoder_registry::VideoDecoderSet;
        use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
        use libmediadecoders_rust::ffi::load_bundled_ffmpeg;

        let _installed_decoders = lock_installed_decoders_for_test();
        load_bundled_ffmpeg().unwrap();
        install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);

        let event_loop = ManuallyPumpedEventLoop::create();
        let demuxer = demuxer_for(&read_fixture("Ogg/theora_vorbis_10fps.ogg")).unwrap();
        let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap();
        let producer = DecodedVideoProducer::try_create(
            event_loop.handle(),
            &demuxer,
            track.as_ref().unwrap(),
            DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
        )
        .unwrap();
        producer.set_error_handler(Some(Box::new(|error| {
            panic!("Decoding failed: {}", error.description());
        })));
        producer.start();

        let mut timestamps: Vec<Duration> = Vec::new();
        assert!(spin_until_or_deadline(&event_loop, || {
            loop {
                let output = producer.peek();
                if output.status == PipelineStatus::HaveData {
                    timestamps.push(output.frame.unwrap().timestamp());
                    producer.consume();
                    continue;
                }
                return output.status == PipelineStatus::EndOfStream;
            }
        }));
        assert_eq!(timestamps.len(), THEORA_FRAME_COUNT);
        for (i, timestamp) in timestamps.iter().enumerate() {
            assert_eq!(*timestamp, Duration::from_milliseconds(i as i64 * 100));
        }
    }
}

mod flac_demuxer {
    use crate::tests::*;

    // tone.flac: 48 kHz stereo, 84 frames of 4608 samples with a last frame of 1536, no seek table.
    const TONE_SAMPLE_RATE: u32 = 48000;
    const TONE_SAMPLE_COUNT: u64 = 384000;

    // tone_8000_mono_seekpoints.flac: 8 kHz mono, frames of 4096 samples, a seek point every second.
    const SEEKPOINTS_SAMPLE_RATE: u32 = 8000;

    #[test]
    fn demuxer_feeds_a_decoder_to_the_end() {
        let _installed_decoders = streams::install_audio_decoders_for_test();
        streams::decode_audio(
            "buffered-ranges/tone.flac",
            TONE_SAMPLE_RATE,
            2,
            TONE_SAMPLE_COUNT as usize,
            None,
            None,
        );
        streams::decode_audio(
            "FLAC/tone_8000_mono_seekpoints.flac",
            SEEKPOINTS_SAMPLE_RATE,
            1,
            40000,
            None,
            None,
        );
    }
}
