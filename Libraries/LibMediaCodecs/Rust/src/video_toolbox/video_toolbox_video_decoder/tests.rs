/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::ffmpeg::ffmpeg_video_decoder::tests::{DemuxedTrack, annex_b_frames_of, demux_preferred_track};
use crate::tests::{
    HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS, ScenePeakChecker, assert_approximate,
    assert_approximate_with_error, skip_unless_decoders_are_required,
};
use libmedia_rust::codec_parameters::{parse_codec_parameters_string, parsed_codec_for_coded_frame};
use libmedia_rust::codecs::vp9::ColorParameters;
use libmedia_rust::demuxer::{DemuxerSeekOptions, DemuxerSeekResult};
use libmedia_rust::track_type::TrackType;
use std::collections::HashSet;

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLock(surface: IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(surface: IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
}

struct Decoding {
    decoder: Box<dyn VideoDecoder>,
    demuxed: DemuxedTrack,
}

impl Decoding {
    fn next_frame(&mut self) -> DecoderErrorOr<Arc<VideoFrame>> {
        loop {
            let frame_result = self
                .decoder
                .take_next_output(&self.demuxed.track.video_data().color_metadata, None);
            if !frame_result
                .as_ref()
                .is_err_and(|error| error.category() == DecoderErrorCategory::NeedsMoreInput)
            {
                return frame_result;
            }

            let Ok(sample) = self.demuxed.reader.get_next_sample_for_track() else {
                self.decoder.signal_end_of_stream();
                continue;
            };
            self.decoder.receive_coded_data(&sample, DecodeIntent::Output)?;
        }
    }

    fn next_sample(&mut self) -> CodedFrame {
        self.demuxed.next_sample()
    }

    fn color_metadata(&self) -> ColorMetadata {
        self.demuxed.track.video_data().color_metadata
    }
}

fn open_decoding(path: &str, codec_id: CodecID) -> Decoding {
    let demuxed = demux_preferred_track(path, TrackType::Video);
    let decoder = VideoToolboxVideoDecoder::try_create(codec_id, &[]).unwrap();
    Decoding { decoder, demuxed }
}

// A Mac without a decoder for this codec has nothing to test.
fn decoding_is_unavailable(error: &DecoderError) -> bool {
    error.category() == DecoderErrorCategory::NotImplemented
}

// Decodes every frame, handing each to the callback, and returns how many there were, or None if this Mac has no
// decoder for the stream.
fn for_each_frame(decoding: &mut Decoding, mut callback: impl FnMut(&VideoFrame)) -> Option<usize> {
    let mut frame_count = 0;
    loop {
        let frame = match decoding.next_frame() {
            Ok(frame) => frame,
            Err(error) => {
                if decoding_is_unavailable(&error) {
                    return None;
                }
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        callback(&frame);
        frame_count += 1;
    }
    Some(frame_count)
}

fn coded_frame_with_data(sample: &CodedFrame, data: Vec<u8>, new_codec_configuration: Option<Box<[u8]>>) -> CodedFrame {
    CodedFrame::new(
        sample.codec_id(),
        sample.presentation_timestamp(),
        sample.decode_timestamp(),
        sample.duration(),
        sample.flags(),
        data.into_boxed_slice(),
        new_codec_configuration,
    )
}

#[test]
fn decodes_vp9_onto_surfaces() {
    let mut decoding = open_decoding("./vp9_in_webm.webm", CodecID::VP9);

    let mut last_timestamp = Duration::min();
    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        assert!(frame.surface().is_some());
        // The pixels live on the surface, so there are no planes in the slot's buffer to view.
        assert!(frame.pixel_buffer().is_none());
        assert_eq!(frame.size(), Size::new(854, 480));
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
    }) else {
        return;
    };

    assert_eq!(frame_count, 25);
}

#[test]
fn a_format_change_mid_stream_rebuilds_the_session() {
    // A stream that changes format has to tear the session down, or its later frames are decoded against a
    // description that no longer matches them.
    let mut decoding = open_decoding("./vp9_resize.webm", CodecID::VP9);

    let mut sizes: Vec<Size<u32>> = Vec::new();
    if for_each_frame(&mut decoding, |frame| {
        let size = frame.size();
        if sizes.last() != Some(&size) {
            sizes.push(size);
        }
    })
    .is_none()
    {
        return;
    }

    assert_eq!(sizes.len(), 2);
    if sizes.len() == 2 {
        assert_eq!(sizes[0], Size::new(320, 240));
        assert_eq!(sizes[1], Size::new(640, 480));
    }
}

#[test]
fn an_inter_frame_size_change_needs_another_decoder() {
    let mut decoding = open_decoding("./vp9_inter_frame_resize.webm", CodecID::VP9);

    let keyframe = decoding.next_sample();
    if let Err(error) = decoding.decoder.receive_coded_data(&keyframe, DecodeIntent::Output) {
        assert!(decoding_is_unavailable(&error));
        skip_unless_decoders_are_required("No VP9 decoder available");
        return;
    }
    let resized_inter_frame = decoding.next_sample();
    let result = decoding
        .decoder
        .receive_coded_data(&resized_inter_frame, DecodeIntent::Output);
    assert_eq!(
        result.map_err(|error| error.category()),
        Err(DecoderErrorCategory::NotImplemented)
    );

    decoding.decoder.signal_end_of_stream();
    let frame = decoding
        .decoder
        .take_next_output(&decoding.color_metadata(), None)
        .unwrap();
    assert_eq!(frame.size(), Size::new(1280, 720));
}

#[test]
fn a_spatial_svc_key_picture_needs_another_decoder() {
    // The key picture's upper layers predict from the smaller layers below them.
    let mut decoding = open_decoding("./vp9_spatial_svc.webm", CodecID::VP9);
    let key_picture = decoding.next_sample();
    let result = decoding.decoder.receive_coded_data(&key_picture, DecodeIntent::Output);
    assert_eq!(
        result.map_err(|error| error.category()),
        Err(DecoderErrorCategory::NotImplemented)
    );
}

#[test]
fn surfaces_are_not_reused_while_their_frames_are_held() {
    let mut decoding = open_decoding("./vp9_in_webm.webm", CodecID::VP9);

    // The media engine recycles surfaces as soon as they fall out of use, and holding a frame is what has to keep
    // one in use. Were that claim missing, these frames would be a handful of surfaces overwriting one another.
    let mut held_frames = Vec::new();
    let mut held_surface_ids = HashSet::new();
    while held_frames.len() < VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT as usize {
        let frame_result = decoding.next_frame();
        if frame_result.as_ref().is_err_and(decoding_is_unavailable) {
            return;
        }
        let frame = frame_result.unwrap();
        let surface = frame.surface();
        assert!(surface.is_some());
        assert!(!held_surface_ids.contains(&surface.unwrap().id()));
        held_surface_ids.insert(surface.unwrap().id());
        held_frames.push(frame);
    }
}

#[test]
fn storage_runs_out_while_every_frame_is_held() {
    let mut decoding = open_decoding("./vp9_in_webm.webm", CodecID::VP9);

    let mut held_frames = Vec::new();
    while held_frames.len() < VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT as usize {
        let frame_result = decoding.next_frame();
        if frame_result.as_ref().is_err_and(decoding_is_unavailable) {
            return;
        }
        held_frames.push(frame_result.unwrap());
    }

    let exhausted_result = decoding.next_frame();
    assert!(exhausted_result.is_err());
    assert_eq!(
        exhausted_result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::TryAgain)
    );

    // Letting the first frame go makes room for another.
    held_frames.remove(0);
    assert!(decoding.next_frame().is_ok());
}

#[test]
fn only_the_profiles_the_hardware_covers_are_claimed() {
    let vp9_codec = |profile: u8, bit_depth: u8, subsampling: Subsampling| {
        ParsedCodec::from_vp9(vp9::Parameters {
            profile,
            level: Some(10),
            bit_depth,
            color_parameters: ColorParameters {
                subsampling,
                cicp: CodingIndependentCodePoints::default(),
            },
        })
    };

    // Without a hardware decoder at all there is nothing to distinguish, so this says nothing either way.
    if VideoToolboxVideoDecoder::capabilities(&ParsedCodec::new(CodecID::VP9)).is_none() {
        skip_unless_decoders_are_required("No hardware VP9 decoder available");
        return;
    }

    assert!(VideoToolboxVideoDecoder::capabilities(&vp9_codec(0, 8, Subsampling::yuv420())).is_some());
    assert!(VideoToolboxVideoDecoder::capabilities(&vp9_codec(2, 10, Subsampling::yuv420())).is_some());

    // 4:2:2 and 4:4:4 have no hardware behind them, and no Apple decoder reaches 12 bits.
    assert!(VideoToolboxVideoDecoder::capabilities(&vp9_codec(1, 8, Subsampling::yuv422())).is_none());
    assert!(VideoToolboxVideoDecoder::capabilities(&vp9_codec(3, 10, Subsampling::yuv444())).is_none());
    assert!(VideoToolboxVideoDecoder::capabilities(&vp9_codec(2, 12, Subsampling::yuv420())).is_none());
}

#[test]
fn a_codec_string_without_a_profile_is_answered_for_main() {
    let h264_main = parse_codec_parameters_string("avc1.4D401E");
    let h265_main = parse_codec_parameters_string("hvc1.1.6.L93.B0");
    assert!(h264_main.is_some());
    assert!(h265_main.is_some());

    assert_eq!(
        VideoToolboxVideoDecoder::capabilities(&ParsedCodec::new(CodecID::H264)).is_some(),
        VideoToolboxVideoDecoder::capabilities(&h264_main.unwrap()).is_some()
    );
    assert_eq!(
        VideoToolboxVideoDecoder::capabilities(&ParsedCodec::new(CodecID::H265)).is_some(),
        VideoToolboxVideoDecoder::capabilities(&h265_main.unwrap()).is_some()
    );
}

#[test]
fn what_the_hardware_decodes_is_claimed_power_efficient() {
    let Some(capabilities) = VideoToolboxVideoDecoder::capabilities(&ParsedCodec::new(CodecID::VP9)) else {
        skip_unless_decoders_are_required("No hardware VP9 decoder available");
        return;
    };

    // Hardware is the only thing this decoder is ever chosen for, so anything it claims it claims as power efficient.
    assert!(capabilities.power_efficient);
}

#[test]
fn decodes_av1_onto_surfaces() {
    let mut decoding = open_decoding("./av1_in_webm.webm", CodecID::AV1);

    let mut last_timestamp = Duration::min();
    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        assert!(frame.surface().is_some());
        assert_eq!(frame.size(), Size::new(854, 480));
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
    }) else {
        return;
    };

    assert_eq!(frame_count, 25);
}

#[test]
fn only_the_av1_profiles_the_hardware_covers_are_claimed() {
    let av1_codec = |profile: u8, bit_depth: u8, subsampling: Subsampling| {
        ParsedCodec::from_av1(av1::Parameters {
            profile,
            level: 8,
            tier: av1::Tier::Main,
            bit_depth,
            optional_fields: av1::OptionalFields {
                monochrome: false,
                subsampling,
                chroma_sample_position: 0,
                cicp: CodingIndependentCodePoints::default(),
            },
        })
    };

    if VideoToolboxVideoDecoder::capabilities(&av1_codec(0, 8, Subsampling::yuv420())).is_none() {
        skip_unless_decoders_are_required("No hardware AV1 decoder available");
        return;
    }

    assert!(VideoToolboxVideoDecoder::capabilities(&av1_codec(2, 10, Subsampling::yuv420())).is_some());

    // Only the profile that subsamples both axes has hardware behind it.
    assert!(VideoToolboxVideoDecoder::capabilities(&av1_codec(1, 8, Subsampling::new(false, false))).is_none());
}

// Taking output as it becomes available, the way playback does, is the only shape that can catch a frame handed
// over before an earlier one has arrived. This clip codes its frames out of display order.
#[test]
fn decodes_h264_onto_surfaces_in_display_order() {
    let mut decoding = open_decoding("./avc.mp4", CodecID::H264);

    let mut last_timestamp = Duration::min();
    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        assert!(frame.surface().is_some());
        assert_eq!(frame.size(), Size::new(854, 480));
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
    }) else {
        return;
    };

    assert_eq!(frame_count, 50);
}

#[test]
fn decodes_h265_onto_surfaces_in_display_order() {
    let mut decoding = open_decoding("./hevc_10bit.mp4", CodecID::H265);

    let mut last_timestamp = Duration::min();
    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        assert!(frame.surface().is_some());
        assert_eq!(frame.size(), Size::new(560, 320));
        assert_eq!(frame.bit_depth(), 10);
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
    }) else {
        return;
    };

    assert_eq!(frame_count, 30);
}

// Returns how many frames came out, or None if this Mac has no decoder for the stream.
fn check_annex_b_decoding(path: &str, codec_id: CodecID, expected_size: Size<u32>) -> Option<usize> {
    let mut decoding = open_decoding(path, codec_id);
    let frames = annex_b_frames_of(&mut decoding.demuxed);
    let codec = parsed_codec_for_coded_frame(&frames[0], &ParsedCodec::new(codec_id));
    assert!(codec.has_parameters());
    if VideoToolboxVideoDecoder::capabilities(&codec).is_none() {
        skip_unless_decoders_are_required(format_args!("No hardware {codec_id} decoder available"));
        return None;
    }

    let mut decoder = VideoToolboxVideoDecoder::try_create(codec_id, &[]).unwrap();
    let mut frames = frames.into_iter();
    let mut frame_count = 0;
    let mut last_timestamp = Duration::min();
    loop {
        let error = match decoder.take_next_output(&decoding.color_metadata(), None) {
            Ok(frame) => {
                assert!(frame.surface().is_some());
                assert_eq!(frame.size(), expected_size);
                assert!(last_timestamp <= frame.timestamp());
                last_timestamp = frame.timestamp();
                frame_count += 1;
                continue;
            }
            Err(error) => error,
        };
        if error.category() == DecoderErrorCategory::EndOfStream {
            break;
        }
        assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
        let Some(frame) = frames.next() else {
            decoder.signal_end_of_stream();
            continue;
        };
        decoder.receive_coded_data(&frame, DecodeIntent::Output).unwrap();
    }
    Some(frame_count)
}

#[test]
fn decodes_h264_without_a_configuration_record() {
    let Some(frame_count) = check_annex_b_decoding("./avc.mp4", CodecID::H264, Size::new(854, 480)) else {
        return;
    };
    assert_eq!(frame_count, 50);
}

#[test]
fn decodes_h265_without_a_configuration_record() {
    let Some(frame_count) = check_annex_b_decoding("./hevc_10bit.mp4", CodecID::H265, Size::new(560, 320)) else {
        return;
    };
    assert_eq!(frame_count, 30);
}

// This clip's second keyframe is a CRA picture whose three RASL pictures follow it in decoding order and
// precede it in display order.
#[test]
fn open_gop_leading_pictures_are_kept_while_decoding_runs_through_them() {
    let mut decoding = open_decoding("./hevc_open_gop.mp4", CodecID::H265);

    let mut last_timestamp = Duration::min();
    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        assert_eq!(frame.size(), Size::new(128, 128));
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
    }) else {
        return;
    };

    // Decoding never restarted, so the pictures the leading pictures reference were all decoded.
    assert_eq!(frame_count, 24);
}

#[test]
fn decoding_restarted_at_an_open_gop_drops_its_leading_pictures() {
    let mut decoding = open_decoding("./hevc_open_gop.mp4", CodecID::H265);

    let first_frame = decoding.next_frame();
    if first_frame.as_ref().is_err_and(decoding_is_unavailable) {
        skip_unless_decoders_are_required("No H.265 decoder available");
        return;
    }
    first_frame.unwrap();

    // A seek leaves the decoder without the pictures that precede the random access point it resumes at.
    let seek_target = Duration::from_milliseconds(1000);
    assert_eq!(
        decoding
            .demuxed
            .reader
            .seek_to_most_recent_keyframe(seek_target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    decoding.decoder.flush();

    let mut last_timestamp = Duration::min();
    let mut frame_count = 0;
    loop {
        let frame = match decoding.next_frame() {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        // The leading pictures display before the random access point, so none of them can reach the output.
        assert!(seek_target <= frame.timestamp());
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
        frame_count += 1;
    }

    // The random access point and the eleven trailing pictures after it, without its three leading pictures.
    assert_eq!(frame_count, 12);
}

#[test]
fn h264_parameter_sets_can_arrive_separately_and_outlive_their_frames() {
    for sequence_in_band in [false, true] {
        let mut decoding = open_decoding("./avc.mp4", CodecID::H264);
        let sample = decoding.next_sample();
        let configuration = sample.new_codec_configuration().unwrap();
        let sets = h264::parse_parameter_sets_from_configuration_record(configuration).unwrap();
        assert_eq!(sets.nal_unit_length_size, 4);

        let initial_sequence = &sets.sequence;
        let initial_picture = &sets.picture;
        let mut initial_configuration = configuration[..5].to_vec();
        initial_configuration.push(
            0xe0 | if sequence_in_band {
                0
            } else {
                initial_sequence.len() as u8
            },
        );
        let append_sets = |output: &mut Vec<u8>, parameter_sets: &[&[u8]]| {
            for nal_unit in parameter_sets {
                output.push((nal_unit.len() >> 8) as u8);
                output.push(nal_unit.len() as u8);
                output.extend_from_slice(nal_unit);
            }
        };
        if !sequence_in_band {
            append_sets(&mut initial_configuration, initial_sequence);
        }
        initial_configuration.push(if sequence_in_band {
            initial_picture.len() as u8
        } else {
            0
        });
        if sequence_in_band {
            append_sets(&mut initial_configuration, initial_picture);
        }
        decoding.decoder = VideoToolboxVideoDecoder::try_create(CodecID::H264, &initial_configuration).unwrap();

        {
            let mut data = Vec::new();
            let in_band_sets = if sequence_in_band {
                initial_sequence
            } else {
                initial_picture
            };
            for nal_unit in in_band_sets {
                data.extend_from_slice(&(nal_unit.len() as u32).to_be_bytes());
                data.extend_from_slice(nal_unit);
            }
            data.extend_from_slice(sample.data());
            let frame = coded_frame_with_data(&sample, data, None);
            let result = decoding.decoder.receive_coded_data(&frame, DecodeIntent::Output);
            if result.as_ref().is_err_and(decoding_is_unavailable) {
                skip_unless_decoders_are_required("No H.264 decoder available");
                return;
            }
            assert!(result.is_ok());
        }

        // The in-band frame's storage is gone; subsequent frames have no parameter-set updates.
        let mut last_timestamp = Duration::min();
        let frame_count = for_each_frame(&mut decoding, |frame| {
            assert!(last_timestamp <= frame.timestamp());
            last_timestamp = frame.timestamp();
        });
        assert_eq!(frame_count, Some(50));
    }
}

#[test]
fn a_vp9_stream_starting_without_a_keyframe_is_corrupted() {
    let mut decoding = open_decoding("./vp9_in_webm.webm", CodecID::VP9);
    decoding.next_sample();
    let inter_frame = decoding.next_sample();

    let result = decoding.decoder.receive_coded_data(&inter_frame, DecodeIntent::Output);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn an_h264_stream_without_parameter_sets_is_corrupted() {
    let mut decoding = open_decoding("./avc.mp4", CodecID::H264);
    let sample = decoding.next_sample();
    let frame_without_configuration = coded_frame_with_data(&sample, sample.data().to_vec(), None);

    let result = decoding
        .decoder
        .receive_coded_data(&frame_without_configuration, DecodeIntent::Output);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}

fn later_copy_of(sample: &CodedFrame, offset: Duration) -> CodedFrame {
    CodedFrame::new(
        sample.codec_id(),
        sample.presentation_timestamp() + offset,
        sample.decode_timestamp() + offset,
        sample.duration(),
        sample.flags(),
        Box::from(sample.data()),
        None,
    )
}

fn garbled_copy_of(sample: &CodedFrame) -> CodedFrame {
    let mut data = sample.data().to_vec();
    for byte in data.iter_mut().skip(16) {
        *byte = byte.wrapping_mul(31).wrapping_add(7);
    }
    coded_frame_with_data(sample, data, None)
}

fn take_timestamp(decoder: &mut dyn VideoDecoder) -> Result<Duration, DecoderErrorCategory> {
    decoder
        .take_next_output(&ColorMetadata::default(), None)
        .map(|frame| frame.timestamp())
        .map_err(|error| error.category())
}

fn drain(decoder: &mut dyn VideoDecoder) -> Vec<Result<Duration, DecoderErrorCategory>> {
    decoder.signal_end_of_stream();
    let mut outputs = Vec::new();
    loop {
        let output = take_timestamp(decoder);
        if output == Err(DecoderErrorCategory::EndOfStream) {
            break;
        }
        outputs.push(output);
    }
    outputs
}

fn wait_for_decodes_while_locked<'a>(
    decoder: &'a VideoToolboxVideoDecoder,
    mut state: MutexGuard<'a, OutputState>,
) -> MutexGuard<'a, OutputState> {
    while decoder.shared.frames_in_flight.load(Ordering::Relaxed) > 0 {
        state = decoder.shared.output_arrived.wait(state).unwrap();
    }
    state
}

#[test]
fn frames_decoded_after_failed_frames_still_come_out() {
    let mut demuxed = demux_preferred_track("./vp9_in_webm.webm", TrackType::Video);
    let samples: Vec<CodedFrame> = (0..4).map(|_| demuxed.next_sample()).collect();
    let mut decoder = VideoToolboxVideoDecoder::try_create_decoder(CodecID::VP9, &[]).unwrap();

    let first_result = decoder.receive_coded_data(&samples[0], DecodeIntent::Output);
    if first_result.as_ref().is_err_and(decoding_is_unavailable) {
        skip_unless_decoders_are_required("No VP9 decoder available");
        return;
    }
    first_result.unwrap();
    // A frame refused as it is given would otherwise come out ahead of the keyframe still decoding.
    drop(wait_for_decodes_while_locked(&decoder, decoder.lock_outputs()));
    for _ in 0..2 {
        decoder
            .receive_coded_data(&garbled_copy_of(&samples[3]), DecodeIntent::Output)
            .unwrap();
    }
    let offset = Duration::from_seconds(10);
    for sample in &samples {
        decoder
            .receive_coded_data(&later_copy_of(sample, offset), DecodeIntent::Output)
            .unwrap();
    }

    let mut expected_outputs = vec![
        Ok(samples[0].presentation_timestamp()),
        Err(DecoderErrorCategory::Corrupted),
        Err(DecoderErrorCategory::Corrupted),
    ];
    for sample in &samples {
        expected_outputs.push(Ok(sample.presentation_timestamp() + offset));
    }
    assert_eq!(drain(&mut decoder), expected_outputs);
    assert_eq!(take_timestamp(&mut decoder), Err(DecoderErrorCategory::EndOfStream));
}

#[test]
fn failures_come_out_between_the_frames_decoded_around_them() {
    let mut demuxed = demux_preferred_track("./vp9_in_webm.webm", TrackType::Video);
    let samples: Vec<CodedFrame> = (0..4).map(|_| demuxed.next_sample()).collect();
    let mut decoder = VideoToolboxVideoDecoder::try_create_decoder(CodecID::VP9, &[]).unwrap();

    let first_result = decoder.receive_coded_data(&samples[0], DecodeIntent::Output);
    if first_result.as_ref().is_err_and(decoding_is_unavailable) {
        skip_unless_decoders_are_required("No VP9 decoder available");
        return;
    }
    first_result.unwrap();
    let offsets = [Duration::from_seconds(10), Duration::from_seconds(20)];
    for offset in offsets {
        // A frame refused as it is given would otherwise come out ahead of the keyframe still decoding.
        drop(wait_for_decodes_while_locked(&decoder, decoder.lock_outputs()));
        decoder
            .receive_coded_data(&garbled_copy_of(&samples[3]), DecodeIntent::Output)
            .unwrap();
        decoder
            .receive_coded_data(&later_copy_of(&samples[0], offset), DecodeIntent::Output)
            .unwrap();
    }

    let keyframe_timestamp = samples[0].presentation_timestamp();
    assert_eq!(
        drain(&mut decoder),
        vec![
            Ok(keyframe_timestamp),
            Err(DecoderErrorCategory::Corrupted),
            Ok(keyframe_timestamp + offsets[0]),
            Err(DecoderErrorCategory::Corrupted),
            Ok(keyframe_timestamp + offsets[1]),
        ]
    );
}

#[test]
fn a_failure_comes_out_after_pullable_frames_and_before_frames_held_back_for_reordering() {
    // The stream reorders its frames, so a frame stays held back until enough frames have been decoded after it.
    let mut demuxed = demux_preferred_track("./avc.mp4", TrackType::Video);
    let samples: Vec<CodedFrame> = (0..4).map(|_| demuxed.next_sample()).collect();
    let mut decoder = VideoToolboxVideoDecoder::try_create_decoder(CodecID::H264, &[]).unwrap();
    let first_result = decoder.receive_coded_data(&samples[0], DecodeIntent::Output);
    if first_result.as_ref().is_err_and(decoding_is_unavailable) {
        skip_unless_decoders_are_required("No H.264 decoder available");
        return;
    }
    first_result.unwrap();
    for sample in &samples[1..3] {
        decoder.receive_coded_data(sample, DecodeIntent::Output).unwrap();
    }
    {
        // Only the keyframe is outside the reorder window.
        let state = wait_for_decodes_while_locked(&decoder, decoder.lock_outputs());
        assert_eq!(state.ready_outputs.len(), 1);
        assert_eq!(state.frames_held_for_reordering.len(), 2);
    }
    decoder
        .receive_coded_data(&garbled_copy_of(&samples[3]), DecodeIntent::Output)
        .unwrap();
    {
        let state = wait_for_decodes_while_locked(&decoder, decoder.lock_outputs());
        assert_eq!(state.ready_outputs.len(), 2);
        assert!(state.ready_outputs.get(1).unwrap().is_err());
        assert_eq!(state.frames_held_for_reordering.len(), 2);
    }

    assert_eq!(take_timestamp(&mut decoder), Ok(samples[0].presentation_timestamp()));
    assert_eq!(take_timestamp(&mut decoder), Err(DecoderErrorCategory::Corrupted));
    assert_eq!(take_timestamp(&mut decoder), Err(DecoderErrorCategory::NeedsMoreInput));
    let mut held_back_timestamps = vec![samples[1].presentation_timestamp(), samples[2].presentation_timestamp()];
    held_back_timestamps.sort();
    assert_eq!(
        drain(&mut decoder),
        held_back_timestamps.into_iter().map(Ok).collect::<Vec<_>>()
    );
}

#[test]
fn a_lost_session_is_replaced_at_the_next_keyframe() {
    let mut demuxed = demux_preferred_track("./vp9_in_webm.webm", TrackType::Video);
    let keyframe = demuxed.next_sample();
    let inter_frame = demuxed.next_sample();
    let mut decoder = VideoToolboxVideoDecoder::try_create_decoder(CodecID::VP9, &[]).unwrap();
    let first_result = decoder.receive_coded_data(&keyframe, DecodeIntent::Output);
    if first_result.as_ref().is_err_and(decoding_is_unavailable) {
        skip_unless_decoders_are_required("No VP9 decoder available");
        return;
    }
    first_result.unwrap();
    assert_eq!(drain(&mut decoder).len(), 1);
    decoder.flush();

    decoder.lock_outputs().session_was_lost = true;
    decoder
        .receive_coded_data(&later_copy_of(&inter_frame, Duration::zero()), DecodeIntent::Output)
        .unwrap();
    assert!(decoder.session.is_none());
    assert_eq!(take_timestamp(&mut decoder), Err(DecoderErrorCategory::Corrupted));

    let offset = Duration::from_seconds(10);
    decoder
        .receive_coded_data(&later_copy_of(&keyframe, offset), DecodeIntent::Output)
        .unwrap();
    decoder
        .receive_coded_data(&later_copy_of(&inter_frame, offset), DecodeIntent::Output)
        .unwrap();
    let outputs = drain(&mut decoder);
    assert_eq!(outputs.len(), 2);
    assert!(outputs.iter().all(Result::is_ok));
}

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    let mut decoding = open_decoding("./vp9_in_webm.webm", CodecID::VP9);
    let first_frame = decoding.next_sample();
    let second_frame = decoding.next_sample();

    let first_result = decoding.decoder.receive_coded_data(&first_frame, DecodeIntent::Output);
    if first_result.as_ref().is_err_and(decoding_is_unavailable) {
        return;
    }
    assert!(first_result.is_ok());
    decoding.decoder.signal_end_of_stream();

    let result = decoding.decoder.receive_coded_data(&second_frame, DecodeIntent::Output);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::EndOfStream);

    decoding.decoder.flush();
    assert!(
        decoding
            .decoder
            .receive_coded_data(&first_frame, DecodeIntent::Output)
            .is_ok()
    );
}

// The file's mastering display and content light levels are only in its SEI, not in its sample entry.
#[test]
fn h265_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    let mut decoding = open_decoding("./hevc_hdr_metadata_in_sei.mp4", CodecID::H265);
    assert!(decoding.color_metadata().mastering_display_color_volume.is_none());

    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        let color_metadata = frame.color_metadata();
        assert!(color_metadata.mastering_display_color_volume.is_some());
        if let Some(volume) = color_metadata.mastering_display_color_volume {
            assert_approximate(volume.maximum_luminance, 1000.0);
            assert_approximate(volume.red.x, 0.68);
        }
        assert!(color_metadata.content_light_level_information.is_some());
        if let Some(information) = color_metadata.content_light_level_information {
            assert_eq!(information.maximum_content_light_level, 1000);
            assert_eq!(information.maximum_frame_average_light_level, 400);
        }
    }) else {
        return;
    };
    assert_eq!(frame_count, 6);
}

// The file's mastering display and content light levels are only in metadata OBUs, not in its Matroska Colour element.
#[test]
fn av1_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    let mut decoding = open_decoding("./av1_hdr_metadata_in_webm.webm", CodecID::AV1);
    let frame_result = decoding.next_frame();
    if frame_result.as_ref().is_err_and(decoding_is_unavailable) {
        return;
    }
    let frame = frame_result.unwrap();
    let color_metadata = frame.color_metadata();

    assert!(color_metadata.content_light_level_information.is_some());
    if let Some(information) = color_metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1005);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }
    assert!(color_metadata.mastering_display_color_volume.is_some());
    if let Some(volume) = color_metadata.mastering_display_color_volume {
        assert_approximate(volume.maximum_luminance, 1000.0);
        assert_approximate_with_error(volume.red.x, 0.708, 1.0 / f64::from(1 << 16));
    }
}

#[test]
fn h265_frames_carry_their_own_hdr10_plus_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS);
    let mut decoding = open_decoding("./hevc_hdr10_plus_in_sei.mkv", CodecID::H265);

    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        let color_metadata = frame.color_metadata();
        scene_peaks.check(frame.timestamp(), color_metadata.maximum_scene_luminance);
        assert!(color_metadata.content_light_level_information.is_some());
    }) else {
        return;
    };
    assert_eq!(frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn h265_frames_carry_their_own_dolby_vision_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS);
    let mut decoding = open_decoding("./hevc_dolby_vision_rpus.mkv", CodecID::H265);

    let Some(frame_count) = for_each_frame(&mut decoding, |frame| {
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
    }) else {
        return;
    };
    assert_eq!(frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn a_four_two_two_stream_keeps_its_chroma_rows() {
    let mut decoding = open_decoding("./h264_422.mp4", CodecID::H264);

    let frame_result = decoding.next_frame();
    let frame = match frame_result {
        Ok(frame) => frame,
        Err(error) => {
            assert!(decoding_is_unavailable(&error));
            return;
        }
    };
    assert!(frame.surface().is_some());
    assert_eq!(frame.subsampling(), Subsampling::yuv422());
    assert_eq!(frame.size(), Size::new(64, 64));
}

// Reads the RGBA of a pixel of a frame on an 8-bit surface whose chroma is subsampled on both axes, as the matrix the
// frame describes converts it.
fn read_back_pixel(frame: &VideoFrame, x: usize, y: usize) -> [f64; 4] {
    let io_surface = frame.surface().unwrap().io_surface();
    let surface = io_surface.core_foundation_pointer();
    // SAFETY: The borrowed `frame` holds the surface, which is only read between the lock and the unlock.
    unsafe {
        IOSurfaceLock(surface, 1, std::ptr::null_mut());
        let sample_at = |plane: usize, offset: usize| -> u8 {
            let base = io_surface.data_of_plane(plane).cast::<u8>();
            *base.add(offset)
        };
        let luma = f64::from(sample_at(0, y * io_surface.bytes_per_row_of_plane(0) + x));
        let chroma_offset = (y / 2) * io_surface.bytes_per_row_of_plane(1) + (x / 2) * 2;
        let cb = f64::from(sample_at(1, chroma_offset));
        let cr = f64::from(sample_at(1, chroma_offset + 1));
        let alpha = f64::from(sample_at(2, y * io_surface.bytes_per_row_of_plane(2) + x));
        IOSurfaceUnlock(surface, 1, std::ptr::null_mut());

        let (red_from_cr, green_from_cb, green_from_cr, blue_from_cb) = match frame.cicp().matrix_coefficients() {
            MatrixCoefficients::BT709 => (1.5748, 0.187324, 0.468124, 1.8556),
            _ => (1.402, 0.344136, 0.714136, 1.772),
        };
        let luma = (luma - 16.0) * 255.0 / 219.0;
        let cb = (cb - 128.0) * 255.0 / 224.0;
        let cr = (cr - 128.0) * 255.0 / 224.0;
        [
            luma + red_from_cr * cr,
            luma - green_from_cb * cb - green_from_cr * cr,
            luma + blue_from_cb * cb,
            (alpha - 16.0) * 255.0 / 219.0,
        ]
    }
}

#[test]
fn an_alpha_layer_is_decoded_into_a_plane_of_the_surface() {
    let mut decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4", CodecID::H265);

    let frame = match decoding.next_frame() {
        Ok(frame) => frame,
        Err(error) => {
            assert!(decoding_is_unavailable(&error));
            return;
        }
    };
    assert!(frame.surface().is_some());
    if let Some(surface) = frame.surface() {
        assert!(surface.has_alpha());
    }
    assert_eq!(frame.alpha_type(), Some(AlphaType::Premultiplied));

    // The clip is the colour (200, 100, 50) under alpha that rises with each column, already multiplied by it.
    let pixel = read_back_pixel(&frame, 128, 32);
    assert!((pixel[0] - 100.0).abs() <= 6.0, "{pixel:?}");
    assert!((pixel[1] - 50.0).abs() <= 6.0, "{pixel:?}");
    assert!((pixel[2] - 25.0).abs() <= 6.0, "{pixel:?}");
    assert!((pixel[3] - 128.0).abs() <= 6.0, "{pixel:?}");
}

// The configuration says how the alpha relates to the colour, and the frames after a seek do not say it again.
#[test]
fn frames_decoded_after_a_flush_keep_the_alpha_type_of_the_configuration() {
    let mut decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4", CodecID::H265);

    let first_sample = decoding.next_sample();
    let receive_result = decoding.decoder.receive_coded_data(&first_sample, DecodeIntent::Output);
    if let Err(error) = receive_result {
        assert!(decoding_is_unavailable(&error));
        return;
    }
    decoding.decoder.flush();

    // The frame goes in again as a seek back to it would send it, without the configuration it first came with.
    let resubmitted_sample = coded_frame_with_data(&first_sample, first_sample.data().to_vec(), None);
    decoding
        .decoder
        .receive_coded_data(&resubmitted_sample, DecodeIntent::Output)
        .unwrap();
    decoding.decoder.signal_end_of_stream();
    let frame = decoding
        .decoder
        .take_next_output(&decoding.color_metadata(), None)
        .unwrap();
    assert_eq!(frame.alpha_type(), Some(AlphaType::Premultiplied));
}

#[test]
fn a_stream_that_ends_with_frames_decoded_only_for_reference_has_nothing_left_to_take() {
    // The stream reorders its frames, so the frame is still held back for those that could precede it when the end comes.
    let mut decoding = open_decoding("./avc.mp4", CodecID::H264);

    let first_sample = decoding.next_sample();
    let receive_result = decoding
        .decoder
        .receive_coded_data(&first_sample, DecodeIntent::Reference);
    if let Err(error) = receive_result {
        assert!(decoding_is_unavailable(&error));
        return;
    }
    decoding.decoder.signal_end_of_stream();
    assert!(!decoding.decoder.has_any_decode_in_progress());
}

#[test]
fn what_a_frame_decoded_only_for_reference_says_of_alpha_holds_for_the_frames_after_it() {
    let mut decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4", CodecID::H265);

    // The configuration says the colour is multiplied by the alpha, and a message put before the first frame's other
    // NAL units says that it is not.
    #[rustfmt::skip]
    let straight_alpha_sei: [u8; 13] = [0x00, 0x00, 0x00, 0x09, 0x4e, 0x01, 0xa5, 0x04, 0x00, 0x00, 0x7f, 0x90, 0x80];
    let first_sample = decoding.next_sample();
    let mut data = straight_alpha_sei.to_vec();
    data.extend_from_slice(first_sample.data());
    let first_sample_with_message = coded_frame_with_data(
        &first_sample,
        data,
        Some(first_sample.new_codec_configuration().unwrap().into()),
    );

    let receive_result = decoding
        .decoder
        .receive_coded_data(&first_sample_with_message, DecodeIntent::Reference);
    if let Err(error) = receive_result {
        assert!(decoding_is_unavailable(&error));
        return;
    }
    let second_sample = decoding.next_sample();
    decoding
        .decoder
        .receive_coded_data(&second_sample, DecodeIntent::Output)
        .unwrap();
    decoding.decoder.signal_end_of_stream();

    let frame = decoding
        .decoder
        .take_next_output(&decoding.color_metadata(), None)
        .unwrap();
    assert_eq!(frame.timestamp(), second_sample.presentation_timestamp());
    assert_eq!(frame.alpha_type(), Some(AlphaType::Unpremultiplied));
}
