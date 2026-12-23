/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Turns the RTP packets of a received video track into whole encoded frames, which the renderer decodes.

use std::collections::{BTreeMap, VecDeque};

use bytes::Bytes;
use webrtc::rtp::codecs::h264::H264Packet;
use webrtc::rtp::packet::Packet;
use webrtc::rtp::packetizer::Depacketizer;

use crate::vpx_payload_descriptors::{
    Vp9PayloadDescriptor, parse_vp8_payload_descriptor, parse_vp9_payload_descriptor,
};

/// How many packets may arrive after one that is missing before it is given up on. Retransmissions answer the
/// requests made for the missing packet in the meantime.
pub(crate) const MAX_LATE_PACKETS: u16 = 256;

/// The video codecs that are offered to peers, which are the ones whose frames can be put together here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Vp8,
    Vp9,
    H264,
}

impl VideoCodec {
    pub fn from_mime_type(mime_type: &str) -> Option<Self> {
        match mime_type.to_ascii_lowercase().as_str() {
            "video/vp8" => Some(Self::Vp8),
            "video/vp9" => Some(Self::Vp9),
            "video/h264" => Some(Self::H264),
            _ => None,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Vp8, Self::Vp9, Self::H264]
            .into_iter()
            .find(|codec| codec.name() == name)
    }

    /// The name that the renderer knows the codec by.
    pub fn name(self) -> &'static str {
        match self {
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
            Self::H264 => "H264",
        }
    }
}

// https://datatracker.ietf.org/doc/html/rfc6386#section-9.1
fn is_vp8_key_frame(frame: &[u8]) -> bool {
    frame.first().is_some_and(|first| first & 0x01 == 0)
}

// The sizes of a picture's layer frames, if its packets fit together into whole layer frames of rising spatial layers.
fn vp9_layer_frame_sizes(packets: &[(Vp9PayloadDescriptor, usize)]) -> Option<Vec<usize>> {
    let mut layer_frame_sizes = Vec::new();
    let mut previous_spatial_layer = None;
    let mut previous_packet_ended_layer_frame = true;
    for (descriptor, payload_size) in packets {
        if descriptor.begins_layer_frame != previous_packet_ended_layer_frame {
            return None;
        }
        if descriptor.begins_layer_frame {
            if let Some(spatial_layer) = descriptor.spatial_layer {
                if previous_spatial_layer.is_some_and(|previous| spatial_layer <= previous) {
                    return None;
                }
                previous_spatial_layer = Some(spatial_layer);
            }
            layer_frame_sizes.push(0);
        }
        *layer_frame_sizes.last_mut()? += payload_size;
        previous_packet_ended_layer_frame = descriptor.ends_layer_frame;
    }
    if !previous_packet_ended_layer_frame || layer_frame_sizes.contains(&0) {
        return None;
    }
    Some(layer_frame_sizes)
}

const VP9_SUPERFRAME_MARKER_MASK: u8 = 0xe0;
const VP9_SUPERFRAME_MARKER: u8 = 0xc0;
const VP9_MAX_FRAMES_IN_SUPERFRAME: usize = 8;

// VP9 Bitstream Specification, Annex B: the sizes of the frames before the superframe index that the data ends in.
fn vp9_superframe_frame_sizes(data: &[u8]) -> Option<Vec<usize>> {
    let marker = *data.last()?;
    if marker & VP9_SUPERFRAME_MARKER_MASK != VP9_SUPERFRAME_MARKER {
        return None;
    }
    let frame_count = usize::from(marker & 0x07) + 1;
    let bytes_per_size = usize::from((marker >> 3) & 0x03) + 1;
    let index_size = 2 + frame_count * bytes_per_size;
    let index = data.get(data.len().checked_sub(index_size)?..)?;
    if index[0] != marker {
        return None;
    }
    let frame_sizes: Vec<usize> = index[1..index_size - 1]
        .chunks_exact(bytes_per_size)
        .map(|size| {
            size.iter()
                .rev()
                .fold(0, |frame_size, &byte| (frame_size << 8) | usize::from(byte))
        })
        .collect();
    if frame_sizes.iter().sum::<usize>() != data.len() - index_size {
        return None;
    }
    Some(frame_sizes)
}

// A layer frame that is already a superframe has its frames listed in the new index instead.
fn with_vp9_superframe_index(picture: Bytes, layer_frame_sizes: &[usize]) -> Bytes {
    if layer_frame_sizes.len() < 2 {
        return picture;
    }
    let mut frames = Vec::with_capacity(picture.len() + 2 + VP9_MAX_FRAMES_IN_SUPERFRAME * 4);
    let mut frame_sizes = Vec::new();
    let mut offset = 0;
    for &layer_frame_size in layer_frame_sizes {
        let layer_frame = &picture[offset..offset + layer_frame_size];
        offset += layer_frame_size;
        let sizes_within_layer_frame =
            vp9_superframe_frame_sizes(layer_frame).unwrap_or_else(|| vec![layer_frame_size]);
        let size_without_index: usize = sizes_within_layer_frame.iter().sum();
        frames.extend_from_slice(&layer_frame[..size_without_index]);
        frame_sizes.extend(sizes_within_layer_frame);
    }
    if frame_sizes.len() > VP9_MAX_FRAMES_IN_SUPERFRAME {
        return picture;
    }
    let largest_frame_size = frame_sizes.iter().copied().max().unwrap_or(0);
    let Some(bytes_per_size) = (1..=4).find(|bytes| largest_frame_size >> (8 * bytes) == 0) else {
        return picture;
    };
    let marker = VP9_SUPERFRAME_MARKER | (((bytes_per_size - 1) as u8) << 3) | ((frame_sizes.len() - 1) as u8);
    frames.push(marker);
    for frame_size in frame_sizes {
        frames.extend_from_slice(&frame_size.to_le_bytes()[..bytes_per_size]);
    }
    frames.push(marker);
    Bytes::from(frames)
}

// ITU-T H.264, 7.4.1 NAL unit semantics, for NAL units in the byte stream format of Annex B.
fn is_h264_key_frame(frame: &[u8]) -> bool {
    const NAL_UNIT_TYPE_IDR_SLICE: u8 = 5;
    let mut index = 0;
    while index + 3 < frame.len() {
        if frame[index] == 0 && frame[index + 1] == 0 && frame[index + 2] == 1 {
            if frame[index + 3] & 0x1f == NAL_UNIT_TYPE_IDR_SLICE {
                return true;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    false
}

/// The most that the fragments of one H.264 NAL unit may add up to before they are given up on.
const MAX_H264_FRAGMENTED_UNIT_SIZE: usize = 8 * 1024 * 1024;

/// RFC 6184, 5.7.1: An STAP-A is its header byte followed by NAL units, each after its size in two bytes. Whether those
/// sizes add up, which the depacketizer reads without checking that the size is there to read.
fn is_well_formed_h264_aggregation(payload: &[u8]) -> bool {
    const STAP_A_NALU_TYPE: u8 = 24;
    if payload.first().is_none_or(|header| header & 0x1f != STAP_A_NALU_TYPE) {
        return true;
    }
    let mut offset = 1;
    while offset < payload.len() {
        let Some(size) = payload.get(offset..offset + 2) else {
            return false;
        };
        offset += 2 + usize::from(u16::from_be_bytes([size[0], size[1]]));
        if offset > payload.len() {
            return false;
        }
    }
    true
}

/// The H.264 depacketizer, which takes the fragments of a NAL unit until one says it is the last, whatever comes before
/// that. A fragment that starts another unit, or that takes one past the size it may have, starts it over.
#[derive(Default)]
struct H264Depacketizer {
    depacketizer: H264Packet,
    fragmented_unit_size: Option<usize>,
}

impl H264Depacketizer {
    fn depacketize(&mut self, packet: &Bytes) -> Result<Bytes, webrtc::rtp::Error> {
        const FU_A_NALU_TYPE: u8 = 28;
        const FU_A_HEADER_SIZE: usize = 2;
        const FU_START_BIT: u8 = 0x80;
        const FU_END_BIT: u8 = 0x40;
        if !is_well_formed_h264_aggregation(packet) {
            return Err(webrtc::rtp::Error::ErrShortPacket);
        }
        if packet.first().is_some_and(|header| header & 0x1f == FU_A_NALU_TYPE) && packet.len() >= FU_A_HEADER_SIZE {
            let fragment_header = packet[1];
            let is_start = fragment_header & FU_START_BIT != 0;
            if is_start && self.fragmented_unit_size.is_some() {
                self.depacketizer = H264Packet::default();
            }
            let size_so_far = if is_start {
                0
            } else {
                self.fragmented_unit_size.unwrap_or(0)
            };
            let size = size_so_far + packet.len() - FU_A_HEADER_SIZE;
            if size > MAX_H264_FRAGMENTED_UNIT_SIZE {
                self.depacketizer = H264Packet::default();
                self.fragmented_unit_size = None;
                return Err(webrtc::rtp::Error::ErrShortPacket);
            }
            self.fragmented_unit_size = (fragment_header & FU_END_BIT == 0).then_some(size);
        }
        self.depacketizer.depacketize(packet)
    }
}

struct ReceivedPacket {
    timestamp: u32,
    marker: bool,
    csrcs: Vec<u32>,
    payload: Bytes,
}

// Holds packets until they make up a whole picture: consecutive sequence numbers of one timestamp, ending at the
// marker bit or before a packet of another timestamp.
#[derive(Default)]
struct PacketBuffer {
    packets: BTreeMap<u64, ReceivedPacket>,
    // Every packet before this one has been let out or given up on.
    next_sequence_number: Option<u64>,
}

impl PacketBuffer {
    fn insert(&mut self, sequence_number: u64, packet: ReceivedPacket) {
        if self.next_sequence_number.is_some_and(|next| sequence_number < next) {
            return;
        }
        self.packets.entry(sequence_number).or_insert(packet);
    }

    fn first_sequence_number(&self) -> Option<u64> {
        self.next_sequence_number
            .or_else(|| self.packets.keys().next().copied())
    }

    fn pop_picture(&mut self) -> Option<Vec<ReceivedPacket>> {
        let first = self.first_sequence_number()?;
        let timestamp = self.packets.get(&first)?.timestamp;
        let mut end = first;
        loop {
            let packet = self.packets.get(&end)?;
            if packet.timestamp != timestamp {
                break;
            }
            end += 1;
            if packet.marker {
                break;
            }
        }
        self.next_sequence_number = Some(end);
        let later_packets = self.packets.split_off(&end);
        Some(
            std::mem::replace(&mut self.packets, later_packets)
                .into_values()
                .collect(),
        )
    }

    fn give_up_on_late_picture(&mut self) -> bool {
        let (Some(first), Some(&last)) = (self.first_sequence_number(), self.packets.keys().next_back()) else {
            return false;
        };
        if last - first < u64::from(MAX_LATE_PACKETS) {
            return false;
        }
        // The picture is missing a packet, so it ends at the first gap at the latest.
        let mut gap = first;
        while self.packets.contains_key(&gap) {
            gap += 1;
        }
        self.packets = self.packets.split_off(&gap);
        self.next_sequence_number = Some(self.packets.keys().next().copied().unwrap_or(gap));
        true
    }
}

enum PictureDepacketizer {
    Vp8,
    Vp9 {
        packets: Vec<(Vp9PayloadDescriptor, usize)>,
    },
    H264(H264Depacketizer),
}

impl PictureDepacketizer {
    fn new(codec: VideoCodec) -> Self {
        match codec {
            VideoCodec::Vp8 => Self::Vp8,
            VideoCodec::Vp9 => Self::Vp9 { packets: Vec::new() },
            VideoCodec::H264 => Self::H264(H264Depacketizer::default()),
        }
    }

    // RFC 7741, 4.2, RFC 9628, 4.2 and RFC 6184, 5.8: the payload, and whether it carries the first bytes of a frame.
    fn push(&mut self, packet: &Bytes) -> Option<(Bytes, bool)> {
        match self {
            Self::Vp8 => {
                let (descriptor, payload) = parse_vp8_payload_descriptor(packet).ok()?;
                Some((payload, descriptor.begins_frame))
            }
            Self::Vp9 { packets } => {
                let (descriptor, payload) = parse_vp9_payload_descriptor(packet).ok()?;
                packets.push((descriptor, payload.len()));
                Some((payload, descriptor.begins_layer_frame))
            }
            Self::H264(depacketizer) => {
                let begins_frame = depacketizer.depacketizer.is_partition_head(packet);
                Some((depacketizer.depacketize(packet).ok()?, begins_frame))
            }
        }
    }

    // Returns the frame, and whether it is a key frame.
    fn finish(self, mut data: Bytes) -> (Bytes, bool) {
        let is_key_frame = match self {
            Self::Vp8 => is_vp8_key_frame(&data),
            Self::Vp9 { packets } => {
                if let Some(layer_frame_sizes) = vp9_layer_frame_sizes(&packets) {
                    data = with_vp9_superframe_index(data, &layer_frame_sizes);
                }
                packets.first().is_some_and(|(descriptor, _)| {
                    !descriptor.is_inter_picture_predicted && !descriptor.is_inter_layer_predicted
                })
            }
            Self::H264(_) => is_h264_key_frame(&data),
        };
        (data, is_key_frame)
    }
}

pub struct Frame {
    pub data: Bytes,
    pub rtp_timestamp: u32,
    pub csrcs: Vec<u32>,
    pub is_key_frame: bool,
}

/// Puts frames together from the packets of one codec, and only lets out frames that can be decoded: after a frame
/// is lost, the ones that depend on it are held back until the next key frame.
pub struct FrameAssembler {
    codec: VideoCodec,
    buffer: PacketBuffer,
    waiting_for_key_frame: bool,
    padding: PaddingRemover,
}

/// Renumbers media packets to exclude padding used for bandwidth probing.
/// The packet buffer would take each padding packet's sequence number for a lost media packet.
#[derive(Default)]
struct PaddingRemover {
    /// Last sequence number, extended beyond 16 bits.
    last_sequence_number: Option<u64>,
    highest_media_sequence_number: Option<u64>,
    /// Recent padding sequence numbers in order; evicted entries are counted below.
    recent_padding: VecDeque<u64>,
    earlier_padding_count: u64,
    /// The highest padding sequence number evicted. Nothing at or below it can be placed among the padding anymore.
    last_evicted_padding: Option<u64>,
}

impl PaddingRemover {
    /// Leave room for packets that arrive from before the first sequence number seen.
    const FIRST_SEQUENCE_NUMBER_BASE: u64 = 1 << 32;

    fn extend(&mut self, sequence_number: u16) -> u64 {
        let extended = match self.last_sequence_number {
            None => Self::FIRST_SEQUENCE_NUMBER_BASE + u64::from(sequence_number),
            Some(last) => last.wrapping_add_signed(i64::from(sequence_number.wrapping_sub(last as u16) as i16)),
        };
        self.last_sequence_number = Some(extended);
        extended
    }

    fn note_padding(&mut self, sequence_number: u16) {
        let sequence_number = self.extend(sequence_number);
        // Later media has already been numbered, so late padding must remain a gap, like a lost packet.
        if self
            .highest_media_sequence_number
            .is_some_and(|highest| highest > sequence_number)
        {
            return;
        }
        // Padding this old has either been counted already or can no longer be.
        if self.is_older_than_history(sequence_number) {
            return;
        }
        match self.recent_padding.binary_search(&sequence_number) {
            Ok(_) => return,
            Err(index) => self.recent_padding.insert(index, sequence_number),
        }
        if self.recent_padding.len() > usize::from(MAX_LATE_PACKETS) * 4 {
            self.last_evicted_padding = self.recent_padding.pop_front();
            self.earlier_padding_count += 1;
        }
    }

    fn is_older_than_history(&self, sequence_number: u64) -> bool {
        self.last_evicted_padding
            .is_some_and(|evicted| sequence_number <= evicted)
    }

    /// The number a media packet would have had if no padding had been sent, or nothing for a packet so late that
    /// the padding around it has been forgotten. That is far later than the packet buffer would take it anyway.
    fn without_padding(&mut self, sequence_number: u16) -> Option<u64> {
        let sequence_number = self.extend(sequence_number);
        if self.is_older_than_history(sequence_number) {
            return None;
        }
        if self
            .highest_media_sequence_number
            .is_none_or(|highest| sequence_number > highest)
        {
            self.highest_media_sequence_number = Some(sequence_number);
        }
        let padding_before = self.earlier_padding_count
            + self
                .recent_padding
                .partition_point(|padding| *padding < sequence_number) as u64;
        Some(sequence_number.wrapping_sub(padding_before))
    }
}

impl FrameAssembler {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            buffer: PacketBuffer::default(),
            waiting_for_key_frame: true,
            padding: PaddingRemover::default(),
        }
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Whether the sender has to be asked for a key frame for any more frames to come out.
    pub fn is_waiting_for_key_frame(&self) -> bool {
        self.waiting_for_key_frame
    }

    /// For when a frame that was let out didn't reach the decoder.
    pub fn wait_for_key_frame(&mut self) {
        self.waiting_for_key_frame = true;
    }

    fn assemble(&self, packets: &[ReceivedPacket]) -> Option<Frame> {
        let first_packet = packets.first()?;
        let mut depacketizer = PictureDepacketizer::new(self.codec);
        let mut data = Vec::new();
        let mut csrcs: Vec<u32> = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            let (payload, begins_frame) = depacketizer.push(&packet.payload)?;
            if index == 0 && !begins_frame {
                return None;
            }
            data.extend_from_slice(&payload);
            for &source in &packet.csrcs {
                if !csrcs.contains(&source) {
                    csrcs.push(source);
                }
            }
        }
        if data.is_empty() {
            return None;
        }
        let (data, is_key_frame) = depacketizer.finish(Bytes::from(data));
        Some(Frame {
            data,
            rtp_timestamp: first_packet.timestamp,
            csrcs,
            is_key_frame,
        })
    }

    /// Takes a packet, and returns the frames it completed.
    pub fn push(&mut self, packet: Packet) -> Vec<Frame> {
        if packet.payload.is_empty() {
            self.padding.note_padding(packet.header.sequence_number);
            return Vec::new();
        }
        let Some(sequence_number) = self.padding.without_padding(packet.header.sequence_number) else {
            return Vec::new();
        };
        self.buffer.insert(
            sequence_number,
            ReceivedPacket {
                timestamp: packet.header.timestamp,
                marker: packet.header.marker,
                csrcs: packet.header.csrc,
                payload: packet.payload,
            },
        );

        let mut frames = Vec::new();
        loop {
            let frame = if let Some(packets) = self.buffer.pop_picture() {
                self.assemble(&packets)
            } else if self.buffer.give_up_on_late_picture() {
                None
            } else {
                break;
            };
            let Some(frame) = frame else {
                self.waiting_for_key_frame = true;
                continue;
            };
            if self.waiting_for_key_frame && !frame.is_key_frame {
                continue;
            }
            self.waiting_for_key_frame = false;
            frames.push(frame);
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_the_codecs_it_can_assemble() {
        assert_eq!(VideoCodec::from_mime_type("video/VP8"), Some(VideoCodec::Vp8));
        assert_eq!(VideoCodec::from_mime_type("video/vp9"), Some(VideoCodec::Vp9));
        assert_eq!(VideoCodec::from_mime_type("video/H264"), Some(VideoCodec::H264));
        assert_eq!(VideoCodec::from_mime_type("video/AV1"), None);
    }

    #[test]
    fn vp8_key_frames_have_a_clear_first_bit() {
        assert!(is_vp8_key_frame(&[0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a]));
        assert!(!is_vp8_key_frame(&[0x11, 0x02, 0x00]));
        assert!(!is_vp8_key_frame(&[]));
    }

    fn vp9_packet(sequence_number: u16, timestamp: u32, is_key_frame: bool, first_byte: u8) -> Packet {
        let mut packet = Packet::default();
        packet.header.sequence_number = sequence_number;
        packet.header.timestamp = timestamp;
        packet.header.marker = true;
        // A payload descriptor for a frame that fits in one packet, followed by the frame's bytes.
        let descriptor = 0x08 | 0x04 | if is_key_frame { 0x00 } else { 0x40 };
        packet.payload = Bytes::from(vec![descriptor, first_byte, 0xaa, 0xbb]);
        packet
    }

    /// A packet in flexible mode, as Chrome sends VP9: with a picture ID, layer indices, and for an inter frame its
    /// reference indices (RFC 9628, section 4.2).
    fn vp9_flexible_mode_packet(sequence_number: u16, timestamp: u32, picture_id: u8, references: u8) -> Packet {
        let is_key_frame = references == 0;
        let inter = if is_key_frame { 0x00 } else { 0x40 };
        let mut payload = vec![0x80 | inter | 0x20 | 0x10 | 0x08 | 0x04, picture_id & 0x7f, 0x10];
        for reference in 1..=references {
            let has_another = u8::from(reference < references);
            payload.push((reference << 1) | has_another);
        }
        payload.push(if is_key_frame { 0x82 } else { 0x86 });
        Packet {
            header: webrtc::rtp::header::Header {
                sequence_number,
                timestamp,
                marker: true,
                ..Default::default()
            },
            payload: Bytes::from(payload),
        }
    }

    #[test]
    fn vp9_inter_frames_in_flexible_mode_keep_coming_out() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let packets = (0..11u16)
            .map(|frame| vp9_flexible_mode_packet(frame, u32::from(frame) * 3000, frame as u8, u8::from(frame != 0)))
            .collect();
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 11);
        assert!(frames[0].is_key_frame);
        assert!(frames[1..].iter().all(|frame| !frame.is_key_frame));
    }

    #[test]
    fn vp9_frames_with_up_to_three_references_come_out_whole() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let packets = (0..8u16)
            .map(|frame| {
                let references = if frame == 0 { 0 } else { (frame % 3) as u8 + 1 };
                vp9_flexible_mode_packet(frame, u32::from(frame) * 3000, frame as u8, references)
            })
            .collect();
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 8);
        // The descriptor is gone, and the frame's own bytes are left.
        assert!(frames.iter().all(|frame| frame.data.len() == 1));
    }

    #[test]
    fn vp8_frames_begin_with_the_start_of_the_first_partition() {
        let partition_packet = |sequence_number: u16, timestamp: u32, descriptor: u8, frame: &[u8], marker: bool| {
            let mut packet = Packet::default();
            packet.header.sequence_number = sequence_number;
            packet.header.timestamp = timestamp;
            packet.header.marker = marker;
            packet.payload = Bytes::from([&[descriptor][..], frame].concat());
            packet
        };
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let frames = push_all(
            &mut assembler,
            vec![
                partition_packet(1, 3000, 0x11, &[0x10, 0x02, 0x00], true),
                partition_packet(2, 6000, 0x10, &[0x10], false),
                partition_packet(3, 6000, 0x11, &[0x02], true),
            ],
        );
        assert_eq!(frame_data(&frames), [&[0x10, 0x02][..]]);
        assert!(frames[0].is_key_frame);
    }

    #[test]
    fn vp9_key_frames_are_found_whatever_the_frames_contain() {
        // Encrypted payload bytes need not match the frame type. Use bytes that suggest the opposite type.
        const LOOKS_LIKE_A_KEY_FRAME: u8 = 0b1000_0010;
        const LOOKS_LIKE_A_DELTA_FRAME: u8 = 0b1000_0110;
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let frames = push_all(
            &mut assembler,
            vec![
                vp9_packet(1, 3000, false, LOOKS_LIKE_A_KEY_FRAME),
                vp9_packet(2, 6000, true, LOOKS_LIKE_A_DELTA_FRAME),
                vp9_packet(3, 9000, false, LOOKS_LIKE_A_KEY_FRAME),
                vp9_packet(4, 12000, false, LOOKS_LIKE_A_KEY_FRAME),
            ],
        );
        assert!(!frames.is_empty());
        assert!(frames[0].is_key_frame);
        assert_eq!(frames[0].rtp_timestamp, 6000);
        assert!(frames[1..].iter().all(|frame| !frame.is_key_frame));
    }

    #[test]
    fn vp9_pictures_that_begin_partway_into_a_frame_are_dropped() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut middle_of_frame = vp9_packet(2, 6000, true, 0x82);
        middle_of_frame.payload = Bytes::from_static(&[0x04, 0x82]);
        let frames = push_all(&mut assembler, vec![vp9_packet(1, 3000, true, 0x82), middle_of_frame]);
        assert_eq!(frames.len(), 1);
        assert!(assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn vp9_key_frames_are_found_when_their_packets_arrive_out_of_order() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let frames = push_all(
            &mut assembler,
            vec![
                vp9_packet(1, 3000, false, 0),
                vp9_packet(3, 9000, true, 0),
                vp9_packet(2, 6000, false, 0),
                vp9_packet(4, 12000, false, 0),
                vp9_packet(5, 15000, false, 0),
            ],
        );
        assert!(!frames.is_empty());
        assert!(frames[0].is_key_frame);
        assert_eq!(frames[0].rtp_timestamp, 9000);
        assert!(frames[1..].iter().all(|frame| !frame.is_key_frame));
    }

    struct Vp9LayerPacket {
        sequence_number: u16,
        timestamp: u32,
        spatial_layer: u8,
        begins_layer_frame: bool,
        ends_layer_frame: bool,
        is_inter_picture_predicted: bool,
        is_inter_layer_predicted: bool,
        payload: Vec<u8>,
    }

    impl Vp9LayerPacket {
        // A packet in flexible mode, with a picture ID, layer indices and, for inter-picture prediction, one reference.
        fn into_packet(self, marker: bool) -> Packet {
            let mut packet = Packet::default();
            packet.header.sequence_number = self.sequence_number;
            packet.header.timestamp = self.timestamp;
            packet.header.marker = marker;
            let mut first_byte = 0x80 | 0x20 | 0x10;
            if self.is_inter_picture_predicted {
                first_byte |= 0x40;
            }
            if self.begins_layer_frame {
                first_byte |= 0x08;
            }
            if self.ends_layer_frame {
                first_byte |= 0x04;
            }
            let mut payload = vec![
                first_byte,
                0x00,
                (self.spatial_layer << 1) | u8::from(self.is_inter_layer_predicted),
            ];
            if self.is_inter_picture_predicted {
                payload.push(0x02);
            }
            payload.extend_from_slice(&self.payload);
            packet.payload = Bytes::from(payload);
            packet
        }
    }

    // The packets of one picture of a stream with a spatial layer per entry, each layer frame split across as many
    // packets as it has payloads. Layer frames above the first predict from the one below.
    fn vp9_picture_packets(
        first_sequence_number: u16,
        timestamp: u32,
        is_key_picture: bool,
        layer_frames: &[Vec<Vec<u8>>],
    ) -> Vec<Packet> {
        let mut packets = Vec::new();
        let mut sequence_number = first_sequence_number;
        for (spatial_layer, payloads) in layer_frames.iter().enumerate() {
            for (index, payload) in payloads.iter().enumerate() {
                packets.push(Vp9LayerPacket {
                    sequence_number,
                    timestamp,
                    spatial_layer: spatial_layer as u8,
                    begins_layer_frame: index == 0,
                    ends_layer_frame: index == payloads.len() - 1,
                    is_inter_picture_predicted: !is_key_picture,
                    is_inter_layer_predicted: is_key_picture && spatial_layer > 0,
                    payload: payload.clone(),
                });
                sequence_number = sequence_number.wrapping_add(1);
            }
        }
        let packet_count = packets.len();
        packets
            .into_iter()
            .enumerate()
            .map(|(index, packet)| packet.into_packet(index == packet_count - 1))
            .collect()
    }

    fn superframe(frames: &[&[u8]]) -> Vec<u8> {
        let marker = 0xc0 | (frames.len() as u8 - 1);
        let mut superframe = frames.concat();
        superframe.push(marker);
        superframe.extend(frames.iter().map(|frame| frame.len() as u8));
        superframe.push(marker);
        superframe
    }

    fn three_layer_frames() -> Vec<Vec<Vec<u8>>> {
        vec![
            vec![vec![0x82, 0x01]],
            vec![vec![0x86, 0x02, 0x03], vec![0x04]],
            vec![vec![0x86, 0x05], vec![0x06, 0x07], vec![0x08]],
        ]
    }

    #[test]
    fn a_single_vp9_layer_frame_gets_no_superframe_index() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let packets = vp9_picture_packets(1, 3000, true, &[vec![vec![0x82, 0x01], vec![0x02]]]);
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_key_frame);
        assert_eq!(frames[0].data.as_ref(), [0x82, 0x01, 0x02]);
    }

    #[test]
    fn vp9_pictures_of_several_spatial_layers_get_a_superframe_index() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut packets = vp9_picture_packets(1, 3000, true, &three_layer_frames()[..2]);
        packets.extend(vp9_picture_packets(4, 6000, false, &three_layer_frames()));
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 2);

        assert!(frames[0].is_key_frame);
        assert_eq!(
            frames[0].data.as_ref(),
            superframe(&[&[0x82, 0x01], &[0x86, 0x02, 0x03, 0x04]])
        );
        assert!(!frames[1].is_key_frame);
        assert_eq!(
            frames[1].data.as_ref(),
            superframe(&[
                &[0x82, 0x01],
                &[0x86, 0x02, 0x03, 0x04],
                &[0x86, 0x05, 0x06, 0x07, 0x08]
            ])
        );
    }

    #[test]
    fn vp9_superframe_indices_are_built_from_packets_that_arrive_out_of_order() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut packets = vp9_picture_packets(1, 3000, true, &three_layer_frames());
        packets.swap(0, 2);
        packets.swap(3, 4);
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_key_frame);
        assert_eq!(
            frames[0].data.as_ref(),
            superframe(&[
                &[0x82, 0x01],
                &[0x86, 0x02, 0x03, 0x04],
                &[0x86, 0x05, 0x06, 0x07, 0x08]
            ])
        );
    }

    #[test]
    fn vp9_pictures_missing_packets_are_dropped() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut packets = vp9_picture_packets(1, 3000, true, &three_layer_frames());
        packets.extend(vp9_picture_packets(7, 6000, false, &three_layer_frames()));
        // The middle of the second picture's top layer frame is lost.
        packets.remove(10);
        for (sequence_number, picture) in (13..).zip(3..300u32) {
            packets.extend(vp9_picture_packets(
                sequence_number,
                picture * 3000,
                false,
                &[vec![vec![0x86]]],
            ));
        }
        let frames = push_all(&mut assembler, packets);
        // Only the first picture comes out, since the ones after the loss wait for a key picture.
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].data.as_ref(),
            superframe(&[
                &[0x82, 0x01],
                &[0x86, 0x02, 0x03, 0x04],
                &[0x86, 0x05, 0x06, 0x07, 0x08]
            ])
        );
        assert!(assembler.is_waiting_for_key_frame());
    }

    fn vp9_packet_description(
        spatial_layer: u8,
        begins_layer_frame: bool,
        ends_layer_frame: bool,
        payload_size: usize,
    ) -> (Vp9PayloadDescriptor, usize) {
        let descriptor = Vp9PayloadDescriptor {
            is_inter_picture_predicted: false,
            begins_layer_frame,
            ends_layer_frame,
            spatial_layer: Some(spatial_layer),
            is_inter_layer_predicted: spatial_layer > 0,
        };
        (descriptor, payload_size)
    }

    #[test]
    fn vp9_pictures_whose_packets_do_not_fit_together_have_no_layer_frame_sizes() {
        let whole = [
            vp9_packet_description(0, true, true, 2),
            vp9_packet_description(1, true, false, 3),
            vp9_packet_description(1, false, true, 1),
        ];
        assert_eq!(vp9_layer_frame_sizes(&whole), Some(vec![2, 4]));
        // A picture that begins partway into a layer frame.
        assert_eq!(vp9_layer_frame_sizes(&whole[2..]), None);
        // A layer frame that never ends.
        assert_eq!(vp9_layer_frame_sizes(&whole[..2]), None);
        // A layer frame that begins without the one before it having ended.
        let mut unended = whole;
        unended[0].0.ends_layer_frame = false;
        assert_eq!(vp9_layer_frame_sizes(&unended), None);
        // Spatial layers that do not go up.
        let mut repeated_layer = whole;
        repeated_layer[1].0.spatial_layer = Some(0);
        assert_eq!(vp9_layer_frame_sizes(&repeated_layer), None);
        // A layer frame without any bytes.
        let mut empty_layer_frame = whole;
        empty_layer_frame[0].1 = 0;
        assert_eq!(vp9_layer_frame_sizes(&empty_layer_frame), None);
    }

    #[test]
    fn vp9_pictures_from_senders_that_mark_each_layer_frame_come_out_a_layer_frame_at_a_time() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut packets = vp9_picture_packets(1, 3000, true, &three_layer_frames()[..2]);
        packets[0].header.marker = true;
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frame_data(&frames), [&[0x82, 0x01][..], &[0x86, 0x02, 0x03, 0x04]]);
        assert!(frames.iter().all(|frame| frame.rtp_timestamp == 3000));
        assert!(frames[0].is_key_frame);
        assert!(!frames[1].is_key_frame);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn vp9_layer_frames_that_are_superframes_have_their_frames_listed_in_the_new_index() {
        let hidden_and_shown = superframe(&[&[0x86, 0x01], &[0x86, 0x02, 0x03]]);
        let (first_half, second_half) = hidden_and_shown.split_at(4);
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let packets = vp9_picture_packets(
            1,
            3000,
            true,
            &[vec![vec![0x82, 0x04]], vec![first_half.to_vec(), second_half.to_vec()]],
        );
        let frames = push_all(&mut assembler, packets);
        assert_eq!(
            frame_data(&frames),
            [superframe(&[&[0x82, 0x04], &[0x86, 0x01], &[0x86, 0x02, 0x03]])]
        );
        assert_eq!(vp9_superframe_frame_sizes(&frames[0].data), Some(vec![2, 2, 3]));

        // A picture of one layer frame is left as it is, index or not.
        let unchanged = with_vp9_superframe_index(Bytes::from(hidden_and_shown.clone()), &[hidden_and_shown.len()]);
        assert_eq!(unchanged.as_ref(), hidden_and_shown);
    }

    #[test]
    fn vp9_superframe_indices_take_as_many_bytes_per_size_as_the_largest_frame_needs() {
        let large_frame = vec![0x86; 0x1_0203];
        let picture = [&[0x82][..], &large_frame].concat();
        let indexed = with_vp9_superframe_index(Bytes::from(picture), &[1, large_frame.len()]);
        let index = &indexed[indexed.len() - 8..];
        assert_eq!(index, [0xd1, 0x01, 0x00, 0x00, 0x03, 0x02, 0x01, 0xd1]);
        assert_eq!(vp9_superframe_frame_sizes(&indexed), Some(vec![1, large_frame.len()]));
    }

    #[test]
    fn h264_key_frames_contain_an_idr_slice() {
        let parameter_sets_and_idr = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 1, 0x65, 0x88];
        assert!(is_h264_key_frame(&parameter_sets_and_idr));
        let non_idr = [0, 0, 0, 1, 0x41, 0x9a, 0x02];
        assert!(!is_h264_key_frame(&non_idr));
        assert!(!is_h264_key_frame(&[0, 0, 1]));
    }

    #[test]
    fn h264_aggregations_whose_sizes_do_not_add_up_are_refused() {
        assert!(is_well_formed_h264_aggregation(&[0x78, 0, 2, 0x65, 0x88]));
        assert!(!is_well_formed_h264_aggregation(&[0x78, 0, 0, 0]));
        assert!(!is_well_formed_h264_aggregation(&[0x78, 0, 5, 0x65]));
        // Anything but an aggregation is the depacketizer's to judge.
        assert!(is_well_formed_h264_aggregation(&[0x65, 0x88]));

        assert!(
            H264Depacketizer::default()
                .depacketize(&Bytes::from_static(&[0x78, 0, 0, 0]))
                .is_err()
        );
    }

    #[test]
    #[should_panic]
    fn the_depacketizer_reads_past_the_end_of_a_malformed_aggregation() {
        // It looks for a size after the empty unit, which is why the aggregations are checked before it sees them.
        H264Packet::default()
            .depacketize(&Bytes::from_static(&[0x78, 0, 0, 0]))
            .ok();
    }

    #[test]
    fn h264_fragments_that_never_end_are_bounded() {
        let mut depacketizer = H264Depacketizer::default();
        // A fragment that starts a unit, again and again, never ending one.
        let fragment = Bytes::from(vec![0x7c, 0x85, 0xaa, 0xbb]);
        for _ in 0..1000 {
            let _ = depacketizer.depacketize(&fragment);
        }
        assert_eq!(depacketizer.fragmented_unit_size, Some(2));
        // A fragment that goes on with one, as long as it may be.
        let mut middle = vec![0xaa; 64 * 1024];
        middle[0] = 0x7c;
        middle[1] = 0x05;
        let middle = Bytes::from(middle);
        let mut refused = false;
        for _ in 0..(MAX_H264_FRAGMENTED_UNIT_SIZE / (64 * 1024) + 2) {
            refused |= depacketizer.depacketize(&middle).is_err();
        }
        assert!(refused);
        assert!(depacketizer.fragmented_unit_size.unwrap_or(0) <= MAX_H264_FRAGMENTED_UNIT_SIZE);
    }

    fn padding_packet(sequence_number: u16, timestamp: u32) -> Packet {
        let mut packet = Packet::default();
        packet.header.sequence_number = sequence_number;
        packet.header.timestamp = timestamp;
        packet
    }

    #[test]
    fn padding_between_frames_is_not_taken_for_lost_media() {
        // A forwarding unit probing for bandwidth pads after every frame, with timestamps of the padding's own.
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let mut packets = Vec::new();
        let mut sequence_number = 65_500u16;
        for frame in 0..40u32 {
            packets.push(vp9_packet(sequence_number, frame * 3000, frame == 0, 0));
            packets.push(padding_packet(sequence_number.wrapping_add(1), frame * 3000 + 1000));
            packets.push(padding_packet(sequence_number.wrapping_add(2), frame * 3000 + 2000));
            sequence_number = sequence_number.wrapping_add(3);
        }
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 40);
        assert!(frames[0].is_key_frame);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn padding_that_arrives_out_of_order_is_still_left_out() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp9);
        let frames = push_all(
            &mut assembler,
            vec![
                vp9_packet(1, 3000, true, 0),
                padding_packet(3, 4000),
                padding_packet(2, 4000),
                padding_packet(3, 4000),
                vp9_packet(4, 6000, false, 0),
                vp9_packet(5, 9000, false, 0),
            ],
        );
        assert_eq!(frames.len(), 3);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn padding_and_media_older_than_the_remembered_padding_are_passed_over() {
        let history = u16::try_from(usize::from(MAX_LATE_PACKETS) * 4).unwrap();
        let base = PaddingRemover::FIRST_SEQUENCE_NUMBER_BASE;
        let mut padding = PaddingRemover::default();
        assert_eq!(padding.without_padding(100), Some(base + 100));
        // One more than is remembered, so the padding at 102 is forgotten and only counted.
        for sequence_number in 102..=102 + history {
            padding.note_padding(sequence_number);
        }

        // A repeat of the forgotten padding is not counted again.
        padding.note_padding(102);
        // Media from before the forgotten padding can't be numbered, since the padding ahead of it can't be told
        // from the padding behind it.
        assert_eq!(padding.without_padding(101), None);
        // The media at 101 never came as far as this can tell, so its number is left for it.
        assert_eq!(padding.without_padding(103 + history), Some(base + 102));
    }

    fn vp8_packet(sequence_number: u16, timestamp: u32, start: bool, marker: bool, first_byte: u8) -> Packet {
        let mut packet = Packet::default();
        packet.header.sequence_number = sequence_number;
        packet.header.timestamp = timestamp;
        packet.header.marker = marker;
        // A payload descriptor with only the start-of-partition bit, followed by the frame's bytes.
        packet.payload = Bytes::from(vec![if start { 0x10 } else { 0x00 }, first_byte, 0xaa, 0xbb]);
        packet
    }

    fn push_all(assembler: &mut FrameAssembler, packets: Vec<Packet>) -> Vec<Frame> {
        packets.into_iter().flat_map(|packet| assembler.push(packet)).collect()
    }

    #[test]
    fn frame_contributors_come_from_all_packets_of_that_frame() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let mut first = vp8_packet(1, 3000, true, false, 0);
        first.header.csrc = vec![7, 9];
        let mut last = vp8_packet(2, 3000, false, true, 0);
        last.header.csrc = vec![9, 11];
        let mut next = vp8_packet(3, 6000, true, true, 1);
        next.header.csrc = vec![13];
        let frames = push_all(
            &mut assembler,
            vec![first, last, next, vp8_packet(4, 9000, true, true, 1)],
        );
        assert_eq!(frames[0].csrcs, vec![7, 9, 11]);
        assert_eq!(frames[1].csrcs, vec![13]);
    }

    #[test]
    fn frames_before_the_first_key_frame_are_held_back() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let frames = push_all(
            &mut assembler,
            vec![
                vp8_packet(1, 3000, true, true, 0x01),
                vp8_packet(2, 6000, true, true, 0x00),
                vp8_packet(3, 9000, true, true, 0x01),
                vp8_packet(4, 12000, true, true, 0x01),
            ],
        );
        assert!(!frames.is_empty());
        assert!(frames[0].is_key_frame);
        assert_eq!(frames[0].rtp_timestamp, 6000);
        assert!(frames[1..].iter().all(|frame| !frame.is_key_frame));
        assert!(!assembler.is_waiting_for_key_frame());
    }

    fn frame_data(frames: &[Frame]) -> Vec<&[u8]> {
        frames.iter().map(|frame| frame.data.as_ref()).collect()
    }

    #[test]
    fn packets_of_a_frame_are_put_back_in_order() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let frames = push_all(
            &mut assembler,
            vec![
                vp8_packet(1, 3000, true, false, 0x00),
                vp8_packet(3, 3000, false, true, 0x03),
                vp8_packet(2, 3000, false, false, 0x02),
            ],
        );
        assert_eq!(
            frame_data(&frames),
            [[0x00, 0xaa, 0xbb, 0x02, 0xaa, 0xbb, 0x03, 0xaa, 0xbb]]
        );
    }

    #[test]
    fn frames_after_a_missing_packet_wait_for_its_retransmission() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let mut packets = vec![
            vp8_packet(1, 3000, true, true, 0x00),
            vp8_packet(2, 6000, true, false, 0x01),
        ];
        packets.extend((4..100).map(|sequence_number| {
            vp8_packet(
                sequence_number,
                6000 + u32::from(sequence_number) * 3000,
                true,
                true,
                0x01,
            )
        }));
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 1);

        let frames = assembler.push(vp8_packet(3, 6000, false, true, 0x01));
        assert_eq!(frames.len(), 97);
        assert_eq!(frames[0].data.len(), 6);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn a_frame_missing_a_packet_is_given_up_on_after_too_many_later_packets() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let mut packets = vec![
            vp8_packet(1, 3000, true, true, 0x00),
            vp8_packet(2, 6000, true, false, 0x01),
        ];
        // The packet at 3, which ends the frame at 2, is lost.
        let late_packets = u32::from(MAX_LATE_PACKETS);
        packets.extend(
            (4..4 + late_packets)
                .map(|sequence_number| vp8_packet(sequence_number as u16, sequence_number * 3000, true, true, 0x01)),
        );
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 1);
        assert!(assembler.is_waiting_for_key_frame());

        let sequence_number = 4 + late_packets;
        let frames = assembler.push(vp8_packet(
            sequence_number as u16,
            sequence_number * 3000,
            true,
            true,
            0x00,
        ));
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_key_frame);
    }

    #[test]
    fn the_frame_after_one_given_up_on_keeps_its_first_packet() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        // The frame at 1 is missing its packet at 2. The key frame after it begins at 4.
        let mut packets = vec![
            vp8_packet(1, 3000, true, false, 0x01),
            vp8_packet(3, 3000, false, true, 0x03),
            vp8_packet(4, 6000, true, false, 0x00),
            vp8_packet(5, 6000, false, true, 0x05),
        ];
        // A packet far ahead of the rest makes the buffer give up on more than one packet at once.
        let delta_frame =
            |sequence_number: u16| vp8_packet(sequence_number, u32::from(sequence_number) * 3000, true, true, 0x01);
        packets.extend((6..=256).map(delta_frame));
        packets.push(delta_frame(262));
        packets.extend((257..262).map(delta_frame));
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frames.len(), 258);
        assert_eq!(frames[0].data.as_ref(), [0x00, 0xaa, 0xbb, 0x05, 0xaa, 0xbb]);
        assert!(frames[0].is_key_frame);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn a_frame_that_fails_to_depacketize_waits_for_a_key_frame() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let mut too_short = vp8_packet(2, 6000, true, true, 0x01);
        too_short.payload.truncate(1);
        let frames = push_all(
            &mut assembler,
            vec![
                vp8_packet(1, 3000, true, true, 0x00),
                too_short,
                vp8_packet(3, 9000, true, true, 0x01),
                vp8_packet(4, 12000, true, true, 0x01),
            ],
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].rtp_timestamp, 3000);
        assert!(assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn repeated_packets_are_ignored() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let frames = push_all(
            &mut assembler,
            vec![
                vp8_packet(1, 3000, true, false, 0x00),
                vp8_packet(1, 3000, true, false, 0x00),
                vp8_packet(2, 3000, false, true, 0x02),
                vp8_packet(2, 3000, false, true, 0x02),
                vp8_packet(1, 3000, true, false, 0x00),
                vp8_packet(3, 6000, true, true, 0x01),
            ],
        );
        assert_eq!(
            frame_data(&frames),
            [&[0x00, 0xaa, 0xbb, 0x02, 0xaa, 0xbb][..], &[0x01, 0xaa, 0xbb]]
        );
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn frames_are_put_together_across_sequence_number_wraparound() {
        let mut assembler = FrameAssembler::new(VideoCodec::Vp8);
        let frames = push_all(
            &mut assembler,
            vec![
                vp8_packet(65_534, 3000, true, false, 0x00),
                vp8_packet(0, 3000, false, true, 0x02),
                vp8_packet(65_535, 3000, false, false, 0x01),
                vp8_packet(1, 6000, true, true, 0x01),
            ],
        );
        assert_eq!(
            frame_data(&frames),
            [
                &[0x00, 0xaa, 0xbb, 0x01, 0xaa, 0xbb, 0x02, 0xaa, 0xbb][..],
                &[0x01, 0xaa, 0xbb]
            ]
        );
    }

    #[test]
    fn h264_units_fragmented_across_packets_are_joined() {
        let mut assembler = FrameAssembler::new(VideoCodec::H264);
        let fragments: [&[u8]; 3] = [&[0x7c, 0x85, 0x88, 0x01], &[0x7c, 0x05, 0x02], &[0x7c, 0x45, 0x03]];
        let packets = fragments
            .iter()
            .zip(1..)
            .map(|(fragment, sequence_number)| {
                let mut packet = Packet::default();
                packet.header.sequence_number = sequence_number;
                packet.header.timestamp = 3000;
                packet.header.marker = sequence_number == 3;
                packet.payload = Bytes::copy_from_slice(fragment);
                packet
            })
            .collect();
        let frames = push_all(&mut assembler, packets);
        assert_eq!(frame_data(&frames), [[0, 0, 0, 1, 0x65, 0x88, 0x01, 0x02, 0x03]]);
        assert!(frames[0].is_key_frame);
    }
}
