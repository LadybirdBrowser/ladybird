/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::test_support::read_test_file;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// Lets a test see that something it handed over was dropped.
pub struct SetsFlagWhenDropped(pub Arc<AtomicBool>);

impl Drop for SetsFlagWhenDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn read_ebml_number(data: &[u8], position: &mut usize, keep_length_marker: bool) -> Option<u64> {
    let first = data[*position];
    let length = first.leading_zeros() as usize + 1;
    let mut value = u64::from(first);
    if !keep_length_marker {
        value &= (1u64 << (8 - length)) - 1;
    }
    for &byte in &data[*position + 1..*position + length] {
        value = (value << 8) | u64::from(byte);
    }
    *position += length;
    let is_unknown_size = !keep_length_marker && value == (1u64 << (7 * length)) - 1;
    (!is_unknown_size).then_some(value)
}

#[derive(Default)]
struct MatroskaVideoFrames {
    cluster_timestamp: i64,
    track_number: u64,
    video_track_number: Option<u64>,
    frames: Vec<CodedFrame>,
}

impl MatroskaVideoFrames {
    // Collects the frames of the video track of a file that has no lacing and the default timestamp scale.
    fn collect(&mut self, data: &[u8]) {
        const SEGMENT: u64 = 0x1853_8067;
        const TRACKS: u64 = 0x1654_AE6B;
        const TRACK_ENTRY: u64 = 0xAE;
        const TRACK_NUMBER: u64 = 0xD7;
        const TRACK_TYPE: u64 = 0x83;
        const CLUSTER: u64 = 0x1F43_B675;
        const CLUSTER_TIMESTAMP: u64 = 0xE7;
        const BLOCK_GROUP: u64 = 0xA0;
        const BLOCK: u64 = 0xA1;
        const SIMPLE_BLOCK: u64 = 0xA3;

        const VIDEO_TRACK_TYPE: u64 = 1;

        let mut position = 0;
        while position < data.len() {
            let id = read_ebml_number(data, &mut position, true).unwrap();
            let size = read_ebml_number(data, &mut position, false).map_or(data.len() - position, |size| size as usize);
            let element = &data[position..position + size];
            position += size;
            let unsigned_integer = || element.iter().fold(0, |value, &byte| (value << 8) | u64::from(byte));
            match id {
                SEGMENT | TRACKS | TRACK_ENTRY | CLUSTER | BLOCK_GROUP => self.collect(element),
                TRACK_NUMBER => self.track_number = unsigned_integer(),
                TRACK_TYPE if unsigned_integer() == VIDEO_TRACK_TYPE => {
                    self.video_track_number = Some(self.track_number);
                }
                CLUSTER_TIMESTAMP => self.cluster_timestamp = unsigned_integer() as i64,
                BLOCK | SIMPLE_BLOCK => {
                    let mut header_size = 0;
                    let track_number = read_ebml_number(element, &mut header_size, false);
                    if track_number != self.video_track_number {
                        continue;
                    }
                    let relative_timestamp = i16::from_be_bytes([element[header_size], element[header_size + 1]]);
                    let timestamp = Duration::from_milliseconds(self.cluster_timestamp + i64::from(relative_timestamp));
                    let mut flags = FrameFlags::None;
                    if id == SIMPLE_BLOCK && element[header_size + 2] & 0x80 != 0 {
                        flags = FrameFlags::Keyframe;
                    }
                    self.frames.push(CodedFrame::new(
                        CodecID::VP9,
                        timestamp,
                        timestamp,
                        Duration::zero(),
                        flags,
                        element[header_size + 3..].into(),
                        None,
                    ));
                }
                _ => {}
            }
        }
    }
}

pub fn read_vp9_frames(path: &str) -> Vec<CodedFrame> {
    let mut video_frames = MatroskaVideoFrames::default();
    video_frames.collect(&read_test_file(path));
    video_frames.frames
}
