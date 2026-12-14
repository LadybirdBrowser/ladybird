/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoder_registrations::ffmpeg_video_decoders;
use crate::tests::{SetsFlagWhenDropped, read_vp9_frames};
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::color::coding_independent_code_points::{ColorPrimaries, MatrixCoefficients};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::{CodecQuery, DecoderCapabilities};
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::frame_plane_layout;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn decode_all_output(decoder: &mut dyn VideoDecoder, frames: &mut Vec<Arc<VideoFrame>>) {
    loop {
        match decoder.take_next_output(&ColorMetadata::default(), None) {
            Ok(frame) => frames.push(frame),
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
                return;
            }
        }
    }
}

#[test]
fn the_ffmpeg_video_decoders_decode_vp9_into_frames_that_hold_their_pool_slots() {
    load_bundled_ffmpeg().unwrap();

    let vp9 = ParsedCodec::new(CodecID::VP9);
    let registrations = ffmpeg_video_decoders();
    assert!(!registrations.is_empty());
    assert_eq!(
        registrations[0].capabilities(&CodecQuery::new(&vp9)),
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: false
        })
    );
    assert_eq!(
        registrations[0].capabilities(&CodecQuery::new(&ParsedCodec::new(CodecID::Opus))),
        None
    );

    let mut decoder = registrations[0].create(CodecID::VP9, &[]).unwrap();
    assert!(!decoder.name().is_empty());
    assert!(!decoder.has_any_decode_in_progress());

    let freed_storage_count = Arc::new(AtomicUsize::new(0));
    let callback_was_destroyed = Arc::new(AtomicBool::new(false));
    decoder.set_storage_freed_callback(Some(Box::new({
        let freed_storage_count = freed_storage_count.clone();
        let sets_flag_when_dropped = SetsFlagWhenDropped(callback_was_destroyed.clone());
        move || {
            let _ = &sets_flag_when_dropped;
            freed_storage_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    decoder.set_decode_completed_callback(None);

    let coded_frames = read_vp9_frames("./vp9_in_webm.webm");
    assert_eq!(coded_frames.len(), 25);

    let mut frames = Vec::new();
    let mut last_timestamp = Duration::min();
    for coded_frame in &coded_frames[..4] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
        decode_all_output(decoder.as_mut(), &mut frames);
    }
    assert_eq!(frames.len(), 4);
    for (frame, coded_frame) in frames.iter().zip(&coded_frames) {
        assert_eq!(frame.timestamp(), coded_frame.presentation_timestamp());
        assert!(last_timestamp <= frame.timestamp());
        last_timestamp = frame.timestamp();
        assert_eq!(frame.size(), Size::new(854, 480));
        assert_eq!(frame.bit_depth(), 8);
        assert_eq!(frame.subsampling(), Subsampling::yuv420());
        assert_eq!(frame.alpha_type(), None);
        assert!(frame.attached_alpha().is_none());
        assert_eq!(frame.storage().sender_id(), 0);

        let layout = frame.plane_layout_in_buffer().unwrap();
        assert_eq!(
            layout,
            frame_plane_layout(Size::new(854, 480), 8, Subsampling::yuv420(), false).unwrap()
        );
        let buffer = frame.pixel_buffer().unwrap();
        assert_eq!(buffer.size(), layout.total_byte_count as u64);
        let mapping = buffer.map_read_only().unwrap();
        let mut luma = vec![0u8; layout.y_size];
        mapping.copy_to(0, &mut luma).unwrap();
        assert!(luma.iter().any(|&sample| sample != luma[0]));
    }

    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 0);
    frames.pop();
    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 1);

    decoder.flush();
    decoder
        .receive_coded_data(&coded_frames[0], DecodeIntent::Output)
        .unwrap();
    decoder.signal_end_of_stream();
    let error = decoder
        .receive_coded_data(&coded_frames[1], DecodeIntent::Output)
        .unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert!(!error.description().is_empty());

    // The frames keep the pool and its callback alive after the decoder is gone.
    drop(decoder);
    assert!(!callback_was_destroyed.load(Ordering::SeqCst));
    let dropping_thread = std::thread::spawn(move || drop(frames));
    dropping_thread.join().unwrap();
    assert_eq!(freed_storage_count.load(Ordering::SeqCst), 4);
    assert!(callback_was_destroyed.load(Ordering::SeqCst));
}

#[test]
fn a_frame_pool_lends_slots_that_frames_made_in_rust_hold() {
    let pool = VideoFramePool::create().unwrap();
    let freed_slot_count = Arc::new(AtomicUsize::new(0));
    pool.set_slot_freed_callback(Some(Box::new({
        let freed_slot_count = freed_slot_count.clone();
        move || {
            freed_slot_count.fetch_add(1, Ordering::SeqCst);
        }
    })));

    let layout = frame_plane_layout(Size::new(4, 4), 8, Subsampling::yuv420(), false).unwrap();
    let mut slot = pool.try_acquire(layout.total_byte_count).unwrap();
    assert_eq!(slot.size(), layout.total_byte_count);
    assert!(!slot.as_mut_ptr().is_null());
    let luma: Vec<u8> = (1..=16).collect();
    slot.copy_from(0, &luma);
    slot.copy_from(layout.u_offset, &[100; 4]);
    slot.copy_from(layout.v_offset, &[200; 4]);

    let frame = Arc::new(VideoFrame::new(
        Duration::zero(),
        Duration::from_milliseconds(40),
        Size::new(4, 4),
        8,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        slot.storage().clone(),
        None,
    ));
    drop(slot);
    let buffer = frame.pixel_buffer().unwrap();
    assert_eq!(buffer.size(), layout.total_byte_count as u64);
    let mapping = buffer.map_read_only().unwrap();
    let mut pixels = vec![0u8; layout.total_byte_count];
    mapping.copy_to(0, &mut pixels).unwrap();
    assert_eq!(pixels[..16], luma);
    assert_eq!(pixels[layout.u_offset..layout.u_offset + 4], [100; 4]);
    assert_eq!(pixels[layout.v_offset..layout.v_offset + 4], [200; 4]);

    // The pool hands out at most eight slots, and a slot is free again once the last frame holding it is dropped.
    let slots: Vec<AcquiredSlot> = (0..7)
        .map(|_| pool.try_acquire(layout.total_byte_count).unwrap())
        .collect();
    assert!(pool.try_acquire(layout.total_byte_count).is_none());
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 0);
    drop(mapping);
    drop(frame);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 1);

    // The slot is lent again with the buffer it had, which the frame that held it did not close.
    let reused_slot = pool.try_acquire(layout.total_byte_count).unwrap();
    let mapping = reused_slot.storage().pixel_buffer().unwrap().map_read_only().unwrap();
    mapping.copy_to(0, &mut pixels).unwrap();
    assert_eq!(pixels[..16], luma);
    drop(reused_slot);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 2);

    pool.shed_storage();
    drop(pool);
    drop(slots);
    assert_eq!(freed_slot_count.load(Ordering::SeqCst), 9);
}

#[test]
fn the_ffmpeg_video_decoders_take_av1_with_reserved_color_code_points() {
    load_bundled_ffmpeg().unwrap();

    // A configuration record whose sequence header has reserved color primaries and matrix coefficients.
    let record: [u8; 17] = [
        0x81, 0x08, 0x0c, 0x00, 0x0a, 0x0b, 0x0a, 0x3f, 0xc1, 0xdf, 0xc1, 0x0d, 0xfb, 0x20, 0x62, 0x00, 0x60,
    ];
    let codec = libmedia_rust::codec_parameters::parse_configuration_record(CodecID::AV1, &record).unwrap();
    let cicp = codec.av1_parameters().unwrap().optional_fields.cicp;
    assert_eq!(cicp.color_primaries(), ColorPrimaries::Reserved);
    assert_eq!(cicp.matrix_coefficients(), MatrixCoefficients::Reserved);

    let registrations = ffmpeg_video_decoders();
    assert!(registrations[0].capabilities(&CodecQuery::new(&codec)).is_some());
    assert!(registrations[0].create(CodecID::AV1, &record).is_ok());
}
