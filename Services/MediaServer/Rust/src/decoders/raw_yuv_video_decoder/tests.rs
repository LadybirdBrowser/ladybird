/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::raw_yuv::tests::format_of_size;
use libmedia_rust::color::coding_independent_code_points::MatrixCoefficients;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::Size;
use std::sync::atomic::{AtomicUsize, Ordering};

// Planes filled with the given values, laid out as the format's frames are.
pub(crate) fn planes_of(format: &RawYUVFormat, luma: u8, chroma: u8) -> Box<[u8]> {
    let layout = frame_plane_layout(format.size, format.bit_depth, format.subsampling, false).unwrap();
    let mut data = vec![0u8; layout.total_byte_count];
    data[..layout.y_size].fill(luma);
    data[layout.u_offset..layout.u_offset + layout.u_size].fill(chroma);
    data[layout.v_offset..layout.v_offset + layout.v_size].fill(chroma);
    data.into_boxed_slice()
}

pub(crate) struct Planes {
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

pub(crate) fn planes_of_frame(frame: &VideoFrame) -> Planes {
    let layout = frame.plane_layout_in_buffer().unwrap();
    let bytes = frame.pixel_buffer().unwrap().map_read_only().unwrap().to_vec();
    Planes {
        y: bytes[..layout.y_size].to_vec(),
        u: bytes[layout.u_offset..layout.u_offset + layout.u_size].to_vec(),
        v: bytes[layout.v_offset..layout.v_offset + layout.v_size].to_vec(),
    }
}

fn black_frame() -> CodedFrame {
    CodedFrame::new(
        CodecID::RawYUV,
        Duration::zero(),
        Duration::zero(),
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        Box::default(),
        None,
    )
}

#[test]
fn raw_yuv_frames_decode_to_their_planes() {
    let format = format_of_size(64, 36);
    let mut decoder = RawYUVVideoDecoder::create(CodecID::RawYUV, &format.to_configuration()).unwrap();

    let coded_frame = CodedFrame::new(
        CodecID::RawYUV,
        Duration::from_milliseconds(500),
        Duration::from_milliseconds(500),
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        planes_of(&format, 200, 50),
        None,
    );
    decoder.receive_coded_data(&coded_frame, DecodeIntent::Output).unwrap();
    assert!(decoder.has_any_decode_in_progress());

    let frame = decoder.take_next_output(&ColorMetadata::default(), None).unwrap();
    assert_eq!(frame.timestamp(), Duration::from_milliseconds(500));
    assert_eq!(frame.size(), Size::<u32>::new(64, 36));
    assert_eq!(frame.cicp().matrix_coefficients(), MatrixCoefficients::BT709);

    let planes = planes_of_frame(&frame);
    assert!(planes.y.iter().all(|&value| value == 200));
    assert!(planes.u.iter().all(|&value| value == 50));
    assert!(planes.v.iter().all(|&value| value == 50));

    let none_left = decoder.take_next_output(&ColorMetadata::default(), None);
    assert!(none_left.is_err());
    assert_eq!(
        none_left.err().unwrap().category(),
        DecoderErrorCategory::NeedsMoreInput
    );
}

#[test]
fn a_raw_yuv_frame_without_data_is_black() {
    let format = format_of_size(64, 36);
    let mut decoder = RawYUVVideoDecoder::create(CodecID::RawYUV, &format.to_configuration()).unwrap();

    let coded_frame = black_frame();
    decoder.receive_coded_data(&coded_frame, DecodeIntent::Output).unwrap();

    let planes = planes_of_frame(&decoder.take_next_output(&ColorMetadata::default(), None).unwrap());
    // Studio range puts black at 16, and chroma that adds no colour at 128.
    assert!(planes.y.iter().all(|&value| value == 16));
    assert!(planes.u.iter().all(|&value| value == 128));
    assert!(planes.v.iter().all(|&value| value == 128));
}

#[test]
fn raw_yuv_frames_follow_a_new_configuration() {
    let mut decoder = RawYUVVideoDecoder::create(CodecID::RawYUV, &format_of_size(64, 36).to_configuration()).unwrap();

    let larger = format_of_size(128, 72);
    let coded_frame = CodedFrame::new(
        CodecID::RawYUV,
        Duration::zero(),
        Duration::zero(),
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        planes_of(&larger, 200, 50),
        Some(larger.to_configuration()),
    );
    decoder.receive_coded_data(&coded_frame, DecodeIntent::Output).unwrap();
    assert_eq!(
        decoder
            .take_next_output(&ColorMetadata::default(), None)
            .unwrap()
            .size(),
        Size::<u32>::new(128, 72)
    );

    // Data that doesn't fill the planes of the configuration is refused.
    let truncated = CodedFrame::new(
        CodecID::RawYUV,
        Duration::zero(),
        Duration::zero(),
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        vec![0u8; 16].into_boxed_slice(),
        None,
    );
    assert!(decoder.receive_coded_data(&truncated, DecodeIntent::Output).is_err());
}

#[test]
fn a_raw_yuv_decoder_hands_out_no_more_frames_than_a_frame_pool_has_slots() {
    let format = format_of_size(64, 36);
    let mut decoder = RawYUVVideoDecoder::create(CodecID::RawYUV, &format.to_configuration()).unwrap();
    let storage_freed_count = Arc::new(AtomicUsize::new(0));
    let counted_storage_freed_count = storage_freed_count.clone();
    decoder.set_storage_freed_callback(Some(Box::new(move || {
        counted_storage_freed_count.fetch_add(1, Ordering::SeqCst);
    })));

    for _ in 0..=VideoFramePool::MAX_SLOT_COUNT {
        decoder
            .receive_coded_data(&black_frame(), DecodeIntent::Output)
            .unwrap();
    }
    let mut held_frames = Vec::new();
    for _ in 0..VideoFramePool::MAX_SLOT_COUNT {
        held_frames.push(decoder.take_next_output(&ColorMetadata::default(), None).unwrap());
    }
    let result = decoder.take_next_output(&ColorMetadata::default(), None);
    assert_eq!(result.err().unwrap().category(), DecoderErrorCategory::TryAgain);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 0);

    held_frames.remove(0);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);
    assert!(decoder.take_next_output(&ColorMetadata::default(), None).is_ok());
}

#[cfg(not(cpp_media_libraries))]
#[test]
fn a_frame_pool_allocation_failure_with_no_slot_held_is_out_of_memory() {
    let frame_pool = VideoFramePool::create().unwrap();
    frame_pool.fail_allocations();
    let mut decoder = RawYUVVideoDecoder::new(format_of_size(64, 36), frame_pool);
    decoder
        .receive_coded_data(&black_frame(), DecodeIntent::Output)
        .unwrap();
    let result = decoder.take_next_output(&ColorMetadata::default(), None);
    assert_eq!(result.err().unwrap().category(), DecoderErrorCategory::Memory);
}

#[test]
fn slots_past_the_byte_budget_are_refused_once_the_minimum_are_held() {
    let frame_pool = VideoFramePool::create_with_byte_budget(1024).unwrap();
    let mut held_slots = Vec::new();
    for _ in 0..VideoFramePool::MIN_SLOT_COUNT {
        held_slots.push(frame_pool.try_acquire(1024).unwrap().into_storage());
    }
    assert!(frame_pool.try_acquire(1024).is_none());
    held_slots.pop();
    assert!(frame_pool.try_acquire(1024).is_some());
}
