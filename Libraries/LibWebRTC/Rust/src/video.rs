/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Turns the RTP packets of a received video track into whole encoded frames, which the renderer decodes.

use std::collections::VecDeque;

use bytes::Bytes;
use webrtc::media::io::sample_builder::SampleBuilder;
use webrtc::rtp::codecs::h264::H264Packet;
use webrtc::rtp::codecs::vp8::Vp8Packet;
use webrtc::rtp::packet::Packet;
use webrtc::rtp::packetizer::Depacketizer;

/// Every video codec is carried over RTP with this clock rate.
const VIDEO_CLOCK_RATE: u32 = 90_000;

/// How many packets may arrive after one that is missing before it is given up on. Retransmissions answer the
/// requests made for the missing packet in the meantime.
const MAX_LATE_PACKETS: u16 = 256;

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

// https://datatracker.ietf.org/doc/html/rfc9628#section-4.2
/// What the payload descriptor of a VP9 packet says about the frame the packet belongs to, if the packet is the
/// one that begins the frame: whether the frame is free of inter-picture prediction.
///
/// A VP8 or an H.264 frame says in its own first bytes whether it is a key frame, and end-to-end encryption leaves
/// those bytes readable for that reason. A VP9 frame is encrypted whole, so its packets have to say.
fn vp9_packet_begins_key_frame(payload: &[u8]) -> Option<bool> {
    const INTER_PICTURE_PREDICTED: u8 = 0x40;
    const BEGINNING_OF_FRAME: u8 = 0x08;
    let descriptor = *payload.first()?;
    (descriptor & BEGINNING_OF_FRAME != 0).then_some(descriptor & INTER_PICTURE_PREDICTED == 0)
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

// https://datatracker.ietf.org/doc/html/rfc9628#section-4.2
/// How long the payload descriptor at the start of a VP9 packet is, if the packet holds all of it.
fn vp9_payload_descriptor_length(packet: &[u8]) -> Option<usize> {
    let descriptor = *packet.first()?;
    let has_picture_id = descriptor & 0x80 != 0;
    let is_inter_picture_predicted = descriptor & 0x40 != 0;
    let has_layer_indices = descriptor & 0x20 != 0;
    // F "MUST also be set to zero and ignored by receivers" if I is.
    let is_flexible_mode = has_picture_id && descriptor & 0x10 != 0;
    let has_scalability_structure = descriptor & 0x02 != 0;
    let mut length = 1;
    if has_picture_id {
        // M: whether the picture ID is 15 bits rather than 7.
        length += if *packet.get(length)? & 0x80 != 0 { 2 } else { 1 };
    }
    if has_layer_indices {
        // TL0PICIDX follows the layer indices in non-flexible mode.
        length += if is_flexible_mode { 1 } else { 2 };
    }
    if is_flexible_mode && is_inter_picture_predicted {
        // "P,F: | P_DIFF |N| up to 3 times", where N says whether another follows.
        const MAXIMUM_REFERENCES: usize = 3;
        for reference in 1..=MAXIMUM_REFERENCES {
            let has_another = *packet.get(length)? & 0x01 != 0;
            length += 1;
            if !has_another {
                break;
            }
            if reference == MAXIMUM_REFERENCES {
                return None;
            }
        }
    }
    if has_scalability_structure {
        // https://datatracker.ietf.org/doc/html/rfc9628#section-4.2.1
        let structure = *packet.get(length)?;
        length += 1;
        let spatial_layers = usize::from(structure >> 5) + 1;
        if structure & 0x10 != 0 {
            // Each spatial layer's width and height, two octets each.
            length += 4 * spatial_layers;
        }
        if structure & 0x08 != 0 {
            let pictures = *packet.get(length)?;
            length += 1;
            for _ in 0..pictures {
                // T, U, and R, the number of P_DIFF octets that follow.
                let references = usize::from((*packet.get(length)? >> 2) & 0x03);
                length += 1 + references;
            }
        }
    }
    (length <= packet.len()).then_some(length)
}

/// The VP9 depacketizer, which takes off each packet's payload descriptor.
///
/// NB: webrtc-rs's refuses a packet with three reference indices, which RFC 9628 allows, and keeps the reference
///     indices of each packet it reads, so that it goes on to refuse every inter frame of flexible mode.
#[derive(Default)]
struct Vp9Depacketizer;

impl Depacketizer for Vp9Depacketizer {
    fn depacketize(&mut self, packet: &Bytes) -> Result<Bytes, webrtc::rtp::Error> {
        let length = vp9_payload_descriptor_length(packet).ok_or(webrtc::rtp::Error::ErrShortPacket)?;
        Ok(packet.slice(length..))
    }

    // B: the start of a frame.
    fn is_partition_head(&self, payload: &Bytes) -> bool {
        payload.first().is_some_and(|descriptor| descriptor & 0x08 != 0)
    }

    fn is_partition_tail(&self, marker: bool, _: &Bytes) -> bool {
        marker
    }
}

enum AnyDepacketizer {
    Vp8(Vp8Packet),
    Vp9(Vp9Depacketizer),
    H264(H264Depacketizer),
}

impl Depacketizer for AnyDepacketizer {
    fn depacketize(&mut self, packet: &Bytes) -> Result<Bytes, webrtc::rtp::Error> {
        match self {
            Self::Vp8(depacketizer) => depacketizer.depacketize(packet),
            Self::Vp9(depacketizer) => depacketizer.depacketize(packet),
            Self::H264(depacketizer) => depacketizer.depacketize(packet),
        }
    }

    fn is_partition_head(&self, payload: &Bytes) -> bool {
        match self {
            Self::Vp8(depacketizer) => depacketizer.is_partition_head(payload),
            Self::Vp9(depacketizer) => depacketizer.is_partition_head(payload),
            Self::H264(depacketizer) => depacketizer.depacketizer.is_partition_head(payload),
        }
    }

    fn is_partition_tail(&self, marker: bool, payload: &Bytes) -> bool {
        match self {
            Self::Vp8(depacketizer) => depacketizer.is_partition_tail(marker, payload),
            Self::Vp9(depacketizer) => depacketizer.is_partition_tail(marker, payload),
            Self::H264(depacketizer) => depacketizer.depacketizer.is_partition_tail(marker, payload),
        }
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
    builder: SampleBuilder<AnyDepacketizer>,
    waiting_for_key_frame: bool,
    /// The RTP timestamps of the VP9 frames whose packets are with the builder, and whether each is a key frame.
    vp9_frames: VecDeque<(u32, bool)>,
    contributing_sources: VecDeque<(u32, Vec<u32>)>,
    padding: PaddingRemover,
}

/// Renumbers media packets to exclude padding used for bandwidth probing.
/// The sample builder mistakes padding for lost media unless it shares the preceding frame's timestamp.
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
    /// the padding around it has been forgotten. That is far later than the sample builder would take it anyway.
    fn without_padding(&mut self, sequence_number: u16) -> Option<u16> {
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
        Some(sequence_number.wrapping_sub(padding_before) as u16)
    }
}

impl FrameAssembler {
    pub fn new(codec: VideoCodec) -> Self {
        let depacketizer = match codec {
            VideoCodec::Vp8 => AnyDepacketizer::Vp8(Vp8Packet::default()),
            VideoCodec::Vp9 => AnyDepacketizer::Vp9(Vp9Depacketizer),
            VideoCodec::H264 => AnyDepacketizer::H264(H264Depacketizer::default()),
        };
        Self {
            codec,
            builder: SampleBuilder::new(MAX_LATE_PACKETS, depacketizer, VIDEO_CLOCK_RATE),
            waiting_for_key_frame: true,
            vp9_frames: VecDeque::new(),
            contributing_sources: VecDeque::new(),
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

    fn is_key_frame(&mut self, frame: &[u8], rtp_timestamp: u32) -> bool {
        match self.codec {
            VideoCodec::Vp8 => is_vp8_key_frame(frame),
            VideoCodec::H264 => is_h264_key_frame(frame),
            VideoCodec::Vp9 => {
                // Frames come out in sequence order, so the ones noted with an earlier timestamp are gone for good. The
                // packets may have arrived in another order, so the ones after this frame are kept for when they come out.
                let is_key_frame = self
                    .vp9_frames
                    .iter()
                    .find(|(noted_timestamp, _)| *noted_timestamp == rtp_timestamp)
                    .is_some_and(|(_, is_key_frame)| *is_key_frame);
                self.vp9_frames
                    .retain(|(noted_timestamp, _)| (noted_timestamp.wrapping_sub(rtp_timestamp) as i32) > 0);
                is_key_frame
            }
        }
    }

    /// Takes a packet, and returns the frames it completed.
    pub fn push(&mut self, mut packet: Packet) -> Vec<Frame> {
        if packet.payload.is_empty() {
            self.padding.note_padding(packet.header.sequence_number);
            return Vec::new();
        }
        let Some(sequence_number) = self.padding.without_padding(packet.header.sequence_number) else {
            return Vec::new();
        };
        packet.header.sequence_number = sequence_number;

        if self.codec == VideoCodec::Vp9
            && let Some(is_key_frame) = vp9_packet_begins_key_frame(&packet.payload)
            && !self
                .vp9_frames
                .iter()
                .any(|(timestamp, _)| *timestamp == packet.header.timestamp)
        {
            if self.vp9_frames.len() >= usize::from(MAX_LATE_PACKETS) {
                self.vp9_frames.pop_front();
            }
            self.vp9_frames.push_back((packet.header.timestamp, is_key_frame));
        }

        if !packet.header.csrc.is_empty() {
            let timestamp = packet.header.timestamp;
            if let Some((_, sources)) = self.contributing_sources.iter_mut().find(|(ts, _)| *ts == timestamp) {
                for source in packet.header.csrc.iter().copied() {
                    if !sources.contains(&source) && sources.len() < usize::from(MAX_LATE_PACKETS) * 15 {
                        sources.push(source);
                    }
                }
            } else {
                if self.contributing_sources.len() >= usize::from(MAX_LATE_PACKETS) {
                    self.contributing_sources.pop_front();
                }
                self.contributing_sources
                    .push_back((timestamp, packet.header.csrc.clone()));
            }
        }
        self.builder.push(packet);
        let mut frames = Vec::new();
        while let Some((sample, rtp_timestamp)) = self.builder.pop_with_timestamp() {
            if sample.data.is_empty() {
                continue;
            }
            let is_key_frame = self.is_key_frame(&sample.data, rtp_timestamp);
            if sample.prev_dropped_packets > 0 {
                self.waiting_for_key_frame = true;
            }
            if self.waiting_for_key_frame && !is_key_frame {
                continue;
            }
            self.waiting_for_key_frame = false;
            let csrcs = self
                .contributing_sources
                .iter()
                .position(|(ts, _)| *ts == rtp_timestamp)
                .and_then(|index| self.contributing_sources.remove(index))
                .map_or_else(Vec::new, |(_, sources)| sources);
            frames.push(Frame {
                csrcs,
                data: sample.data,
                rtp_timestamp,
                is_key_frame,
            });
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

    #[test]
    fn vp9_key_frames_are_read_from_the_payload_descriptor() {
        // The beginning of a frame that isn't predicted from another picture.
        assert_eq!(vp9_packet_begins_key_frame(&[0b0000_1000]), Some(true));
        // The beginning of a frame that is.
        assert_eq!(vp9_packet_begins_key_frame(&[0b0100_1000]), Some(false));
        // A packet from the middle of a frame.
        assert_eq!(vp9_packet_begins_key_frame(&[0b0000_0000]), None);
        assert_eq!(vp9_packet_begins_key_frame(&[]), None);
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
        // The last frame stays in the builder until a later packet shows it is complete.
        assert!(frames.len() >= 10, "only {} frames came out", frames.len());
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
        assert_eq!(frames.len(), 7);
        // The descriptor is gone, and the frame's own bytes are left.
        assert!(frames.iter().all(|frame| frame.data.len() == 1));
    }

    #[test]
    fn vp9_payload_descriptors_are_measured() {
        // Non-flexible mode, with a 15-bit picture ID, layer indices and TL0PICIDX.
        assert_eq!(
            vp9_payload_descriptor_length(&[0xa8, 0x81, 0x02, 0x00, 0x07, 0xff]),
            Some(5)
        );
        // A scalability structure for two spatial layers with their resolutions, and a picture group of two whose
        // second picture has a reference.
        let structure = [0x0a, 0x38, 1, 0x40, 0, 0xb4, 2, 0x80, 1, 0x68, 2, 0x00, 0x24, 1, 0xaa];
        assert_eq!(vp9_payload_descriptor_length(&structure), Some(structure.len() - 1));
        // F means nothing without I, so this has layer indices and a TL0PICIDX, and no reference indices.
        assert_eq!(vp9_payload_descriptor_length(&[0x78, 0x00, 0x07, 0xff]), Some(3));
        // Four reference indices is one more than there may be.
        assert_eq!(
            vp9_payload_descriptor_length(&[0xd0, 0x01, 0x03, 0x05, 0x07, 0x08, 0xaa]),
            None
        );
        // A descriptor that is cut short.
        assert_eq!(vp9_payload_descriptor_length(&[0xd0, 0x01, 0x03]), None);
        assert_eq!(vp9_payload_descriptor_length(&[0x8a, 0x80]), None);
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

        // The depacketizer reads past the end of this one, where it looks for a size after the empty unit.
        let malformed = Bytes::from_static(&[0x78, 0, 0, 0]);
        assert!(std::panic::catch_unwind(|| H264Packet::default().depacketize(&malformed)).is_err());
        assert!(H264Depacketizer::default().depacketize(&malformed).is_err());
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
        // The last frame waits for the packet after it.
        assert_eq!(frames.len(), 39);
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
        assert_eq!(frames.len(), 2);
        assert!(!assembler.is_waiting_for_key_frame());
    }

    #[test]
    fn padding_and_media_older_than_the_remembered_padding_are_passed_over() {
        let history = u16::try_from(usize::from(MAX_LATE_PACKETS) * 4).unwrap();
        let mut padding = PaddingRemover::default();
        assert_eq!(padding.without_padding(100), Some(100));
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
        assert_eq!(padding.without_padding(103 + history), Some(102));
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
}
