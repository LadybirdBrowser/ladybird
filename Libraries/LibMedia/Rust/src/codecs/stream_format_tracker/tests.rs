/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codecs::h264::tests::{AVC_640X360_SEQUENCE_PARAMETER_SET, AVC_1918X1080_SEQUENCE_PARAMETER_SET};
use crate::codecs::h265::tests::{
    HEVC_CROPPED_SEQUENCE_PARAMETER_SET, HEVC_PICTURE_PARAMETER_SET, HEVC_SEQUENCE_PARAMETER_SET,
    HEVC_VIDEO_PARAMETER_SET, hevc_configuration_record_from,
};
use crate::codecs::vp9::tests::{InterFrameSize, inter_frame, keyframe_of_size, superframe};
use crate::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::MediaStream;
use crate::test_support::read_test_file;
use crate::track_type::TrackType;
use std::sync::Arc;

// The pictures are the size given by the SPS that the slices' PPS refers to, not by whichever SPS came first.
#[test]
fn h264_picture_size_is_that_of_the_sequence_parameter_set_its_slices_use() {
    // pic_parameter_set_id 0 and seq_parameter_set_id 0, and an IDR slice of the first macroblock of an I slice with
    // pic_parameter_set_id 0.
    let picture_parameter_set: [u8; 4] = [0x68, 0xce, 0x38, 0x80];
    let idr_slice: [u8; 4] = [0x65, 0x88, 0x84, 0x00];
    let start_code: [u8; 4] = [0x00, 0x00, 0x00, 0x01];
    let mut keyframe: Vec<u8> = Vec::new();
    // Both sets are SPS 0, so the second one replaces the first.
    for nal_unit in [
        &AVC_640X360_SEQUENCE_PARAMETER_SET[..],
        &AVC_1918X1080_SEQUENCE_PARAMETER_SET[..],
        &picture_parameter_set[..],
        &idr_slice[..],
    ] {
        keyframe.extend_from_slice(&start_code);
        keyframe.extend_from_slice(nal_unit);
    }
    assert_eq!(h264::picture_parameter_set_id_of_slice(&idr_slice), Some(0));

    let mut tracker = StreamFormatTracker::create(&ParsedCodec::new(CodecID::H264), &[]).unwrap();
    assert_eq!(tracker.picture_size(), None);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(1918, 1080)));
}

// The pictures are the size, within its conformance window, of the SPS that the slices' PPS refers to.
#[test]
fn h265_picture_size_is_that_of_the_sequence_parameter_set_its_slices_use() {
    // An IDR slice segment that starts a picture, with slice_pic_parameter_set_id 0.
    let idr_slice: [u8; 3] = [0x26, 0x01, 0xa0];
    assert_eq!(h265::picture_parameter_set_id_of_slice(&idr_slice), Some(0));

    let frame_of = |nal_units: &[&[u8]]| {
        let mut frame: Vec<u8> = Vec::new();
        for nal_unit in nal_units {
            frame.extend_from_slice(&[0, 0, 0, nal_unit.len() as u8]);
            frame.extend_from_slice(nal_unit);
        }
        frame
    };

    let configuration = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    let mut tracker = StreamFormatTracker::create(&ParsedCodec::new(CodecID::H265), &configuration).unwrap();
    assert_eq!(tracker.picture_size(), None);
    let keyframe = frame_of(&[&idr_slice]);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(640, 360)));

    // The cropped set is also SPS 0, so it replaces the first.
    let cropped_keyframe = frame_of(&[&HEVC_CROPPED_SEQUENCE_PARAMETER_SET, &idr_slice]);
    assert!(tracker.apply_frame_data(&cropped_keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(632, 356)));
}

#[test]
fn vp8_picture_size_is_that_of_the_last_keyframe() {
    // A keyframe's tag, start code, and 14-bit width and height of 320 by 240.
    let keyframe: [u8; 10] = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    // An interframe's tag has its lowest bit set, and has no size.
    let interframe: [u8; 10] = [0x11, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

    let mut tracker = StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP8), &[]).unwrap();
    assert_eq!(tracker.picture_size(), None);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(320, 240)));
    assert!(!tracker.apply_frame_data(&interframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(320, 240)));

    // VP8 has the record of VP9, with its profile and the 8-bit 4:2:0 format that VP8 always has.
    let record = tracker.configuration_record().unwrap();
    let parameters = vp9::parse_configuration_record(&record).unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.bit_depth, 8);
    assert_eq!(parameters.color_parameters.subsampling, Subsampling::yuv420());
}

fn vp9_frame_scales_references(tracker: &StreamFormatTracker) -> bool {
    let StreamFormatTrackerImplementation::VP9(tracker) = tracker.implementation() else {
        panic!("Expected a VP9 tracker");
    };
    tracker.frame_scales_references()
}

#[test]
fn vp9_reference_frame_sizes_are_tracked_once_asked_for() {
    // The upper layer of a spatial SVC key picture predicts from the base layer, which is half its size.
    let key_picture = superframe(&[
        keyframe_of_size(320, 180),
        inter_frame([0, 0, 0], 0b010, InterFrameSize::Explicit(640, 360)),
    ]);

    let mut tracked = StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP9), &[]).unwrap();
    tracked.track_reference_frame_sizes();
    tracked.apply_frame_data(&key_picture).unwrap();
    assert!(vp9_frame_scales_references(&tracked));
    tracked
        .apply_frame_data(&inter_frame([1, 1, 1], 0b010, InterFrameSize::OfFirstReference))
        .unwrap();
    assert!(!vp9_frame_scales_references(&tracked));
    assert_eq!(tracked.picture_size(), Some(IntSize::new(320, 180)));
}

#[test]
#[should_panic]
fn vp9_reference_frame_scaling_is_not_known_unless_asked_for() {
    let mut untracked = StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP9), &[]).unwrap();
    untracked.apply_frame_data(&keyframe_of_size(320, 180)).unwrap();
    vp9_frame_scales_references(&untracked);
}

#[test]
fn vp9_reference_frame_sizes_are_unknown_after_they_are_forgotten() {
    let mut tracker = StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP9), &[]).unwrap();
    tracker.track_reference_frame_sizes();
    tracker.apply_frame_data(&keyframe_of_size(640, 360)).unwrap();
    tracker
        .apply_frame_data(&inter_frame([0, 0, 0], 0b001, InterFrameSize::Explicit(1280, 720)))
        .unwrap();
    assert!(vp9_frame_scales_references(&tracker));

    // A frame that predicts from slots no frame has refreshed since is left to the decoder.
    tracker.forget_reference_frame_sizes();
    assert!(!vp9_frame_scales_references(&tracker));
    tracker
        .apply_frame_data(&inter_frame([0, 1, 1], 0b001, InterFrameSize::Explicit(1280, 720)))
        .unwrap();
    assert!(!vp9_frame_scales_references(&tracker));
}

#[derive(Debug, PartialEq)]
struct FramesThatScaleReferences {
    frame_count: usize,
    scaling_frame_indices: Vec<usize>,
}

fn vp9_frames_that_scale_references_in(path: &str) -> FramesThatScaleReferences {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = MatroskaDemuxer::from_stream(&stream).unwrap();
    let video_track = demuxer.get_tracks_for_type(TrackType::Video).unwrap().remove(0);
    let mut context = demuxer.create_context_for_track(&video_track).unwrap();

    let mut tracker = StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP9), &[]).unwrap();
    tracker.track_reference_frame_sizes();
    let mut frames_that_scale_references = Vec::new();
    let mut frame_count = 0;
    while let Ok(sample) = context.get_next_sample_for_track() {
        tracker.apply_coded_frame(&sample).unwrap();
        if vp9_frame_scales_references(&tracker) {
            frames_that_scale_references.push(frame_count);
        }
        frame_count += 1;
    }
    FramesThatScaleReferences {
        frame_count,
        scaling_frame_indices: frames_that_scale_references,
    }
}

#[test]
fn vp9_inter_frames_from_a_resize_on_scale_references() {
    // Every inter frame from the resized one on still predicts from the keyframe as well.
    assert_eq!(
        vp9_frames_that_scale_references_in("./vp9_inter_frame_resize.webm"),
        FramesThatScaleReferences {
            frame_count: 4,
            scaling_frame_indices: vec![1, 2, 3],
        }
    );
}

#[test]
fn vp9_pictures_of_spatial_svc_scale_references() {
    // Three spatial layers from libvpx, predicting between layers on key pictures alone. The base layer's frames
    // between key pictures still name the top layer's slot as a reference, so they too may predict from another size.
    assert_eq!(
        vp9_frames_that_scale_references_in("./vp9_spatial_svc.webm"),
        FramesThatScaleReferences {
            frame_count: 12,
            scaling_frame_indices: (0..12).collect(),
        }
    );
}
