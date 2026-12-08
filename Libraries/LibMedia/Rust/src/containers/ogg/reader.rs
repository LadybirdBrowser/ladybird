/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::flac;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::media_stream::{MediaStreamCursor, SharedCursor};
use crate::track::{self, AudioData, Track, VideoData};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libaudio_rust::sample_specification::SampleSpecification;
use std::borrow::BorrowMut;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

pub const NO_GRANULE_POSITION: i64 = -1;
pub const PAGE_HEADER_SIZE: usize = 27;
pub const MAXIMUM_SEGMENT_COUNT: usize = 255;
pub const MAXIMUM_SEGMENT_SIZE: usize = 255;
pub const MAXIMUM_PAGE_SIZE: usize =
    PAGE_HEADER_SIZE + MAXIMUM_SEGMENT_COUNT + MAXIMUM_SEGMENT_COUNT * MAXIMUM_SEGMENT_SIZE;
// Far beyond any real stream's length, and low enough that times and durations derived from it cannot overflow.
pub const MAXIMUM_GRANULE_POSITION: i64 = 1i64 << 62;

const CAPTURE_PATTERN: &[u8] = b"OggS";
const SCAN_CHUNK_SIZE: usize = 4 * KIB;
// A packet may span any number of pages, so a stream that never ends one must not grow it without bound. No frame of
// the codecs we read comes near this.
const MAXIMUM_PACKET_SIZE: usize = 32 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageHeader {
    pub position: usize,
    pub byte_size: usize,
    pub flags: u8,
    pub granule_position: i64,
    pub serial_number: u32,
    pub sequence_number: u32,
}

impl Default for PageHeader {
    fn default() -> Self {
        Self {
            position: 0,
            byte_size: 0,
            flags: 0,
            granule_position: NO_GRANULE_POSITION,
            serial_number: 0,
            sequence_number: 0,
        }
    }
}

impl PageHeader {
    pub fn end_position(&self) -> usize {
        self.position.wrapping_add(self.byte_size)
    }

    pub fn continues_packet(&self) -> bool {
        (self.flags & 0x01) != 0
    }

    pub fn begins_stream(&self) -> bool {
        (self.flags & 0x02) != 0
    }

    pub fn ends_stream(&self) -> bool {
        (self.flags & 0x04) != 0
    }

    // A granule position marks the end of the last packet that completes on the page.
    pub fn has_granule_position(&self) -> bool {
        self.granule_position >= 0 && self.granule_position <= MAXIMUM_GRANULE_POSITION
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PacketFragment<'a> {
    pub bytes: &'a [u8],
    pub starts_packet: bool,
    pub ends_packet: bool,
}

pub struct PacketFragmentIterator<'a> {
    segment_sizes: &'a [u8],
    payload: &'a [u8],
    starts_packet: bool,
}

impl<'a> PacketFragmentIterator<'a> {
    pub fn new(segment_sizes: &'a [u8], payload: &'a [u8], continues_packet: bool) -> Self {
        Self {
            segment_sizes,
            payload,
            starts_packet: !continues_packet,
        }
    }
}

impl<'a> Iterator for PacketFragmentIterator<'a> {
    type Item = PacketFragment<'a>;

    fn next(&mut self) -> Option<PacketFragment<'a>> {
        if self.segment_sizes.is_empty() {
            return None;
        }
        let mut byte_count: usize = 0;
        let mut segment_count: usize = 0;
        let mut ends_packet = false;
        for &segment_size in self.segment_sizes {
            byte_count = byte_count.wrapping_add(usize::from(segment_size));
            segment_count = segment_count.wrapping_add(1);
            if usize::from(segment_size) < MAXIMUM_SEGMENT_SIZE {
                ends_packet = true;
                break;
            }
        }
        let fragment = PacketFragment {
            bytes: &self.payload[..byte_count],
            starts_packet: self.starts_packet,
            ends_packet,
        };
        self.segment_sizes = &self.segment_sizes[segment_count..];
        self.payload = &self.payload[byte_count..];
        self.starts_packet = true;
        Some(fragment)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub header: PageHeader,
    pub segment_sizes: Box<[u8]>,
    pub payload: Box<[u8]>,
}

impl Page {
    pub fn packet_fragments(&self) -> PacketFragmentIterator<'_> {
        PacketFragmentIterator::new(&self.segment_sizes, &self.payload, self.header.continues_packet())
    }

    pub fn first_complete_packet(&self) -> Option<&[u8]> {
        let fragment = self.packet_fragments().next();
        if let Some(fragment) = fragment
            && fragment.starts_packet
            && fragment.ends_packet
        {
            return Some(fragment.bytes);
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageReadFailure {
    Incomplete,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageHeaderReadResult {
    PageHeader(PageHeader),
    PageReadFailure(PageReadFailure),
}

fn copy_bytes(bytes: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    let mut copy = Vec::new();
    decoder_try_alloc!(copy.try_reserve_exact(bytes.len()));
    copy.extend_from_slice(bytes);
    Ok(copy.into_boxed_slice())
}

fn create_zeroed(size: usize) -> DecoderErrorOr<Box<[u8]>> {
    let mut data = Vec::new();
    decoder_try_alloc!(data.try_reserve_exact(size));
    data.resize(size, 0);
    Ok(data.into_boxed_slice())
}

fn load_little_endian_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..][..2].try_into().unwrap())
}

fn load_little_endian_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..][..4].try_into().unwrap())
}

fn load_little_endian_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..][..8].try_into().unwrap())
}

fn load_big_endian_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(bytes[offset..][..2].try_into().unwrap())
}

fn load_big_endian_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..][..4].try_into().unwrap())
}

fn verify_page_crc(header: &[u8], segment_sizes: &[u8], payload: &[u8]) -> bool {
    const CHECKSUM_OFFSET: usize = 22;
    const LOOKUP_TABLE: [u32; 256] = {
        let mut result = [0u32; 256];
        let mut i = 0;
        while i < result.len() {
            let mut value = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                value = (value << 1) ^ (if (value & 0x80000000) != 0 { 0x04C11DB7 } else { 0 });
                bit += 1;
            }
            result[i] = value;
            i += 1;
        }
        result
    };

    let mut crc: u32 = 0;
    let mut add = |byte: u8| {
        crc = (crc << 8) ^ LOOKUP_TABLE[(((crc >> 24) & 0xFF) ^ u32::from(byte)) as usize];
    };
    for (i, &byte) in header.iter().enumerate() {
        add(if (CHECKSUM_OFFSET..CHECKSUM_OFFSET + 4).contains(&i) {
            0
        } else {
            byte
        });
    }
    for &byte in segment_sizes {
        add(byte);
    }
    for &byte in payload {
        add(byte);
    }

    let expected_crc = u32::from(header[CHECKSUM_OFFSET])
        | (u32::from(header[CHECKSUM_OFFSET + 1]) << 8)
        | (u32::from(header[CHECKSUM_OFFSET + 2]) << 16)
        | (u32::from(header[CHECKSUM_OFFSET + 3]) << 24);
    crc == expected_crc
}

fn try_read_exactly_at(cursor: &mut dyn MediaStreamCursor, position: usize, bytes: &mut [u8]) -> DecoderErrorOr<bool> {
    if bytes.is_empty() {
        return Ok(true);
    }
    cursor.seek_to_position(position)?;
    let read_count = cursor.read_into(bytes);
    match read_count {
        Err(error) => {
            if error.category() == DecoderErrorCategory::EndOfStream {
                return Ok(false);
            }
            Err(error)
        }
        Ok(read_count) => Ok(read_count == bytes.len()),
    }
}

pub struct PageIterator<Cursor = Box<dyn MediaStreamCursor>> {
    cursor: Cursor,
    position: usize,
}

impl<Cursor: BorrowMut<dyn MediaStreamCursor>> PageIterator<Cursor> {
    pub fn new(cursor: Cursor, position: usize) -> Self {
        Self { cursor, position }
    }

    // A copy that reads through the same cursor and keeps a separate position.
    pub fn copy(&mut self) -> PageIterator<SharedCursor<'_>> {
        PageIterator {
            cursor: self.cursor.borrow_mut(),
            position: self.position,
        }
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    pub fn cursor(&mut self) -> &mut dyn MediaStreamCursor {
        self.cursor.borrow_mut()
    }

    fn read_header_at(
        &mut self,
        position: usize,
        segment_sizes: Option<&mut Box<[u8]>>,
    ) -> DecoderErrorOr<PageHeaderReadResult> {
        let mut header = [0u8; PAGE_HEADER_SIZE];
        if !try_read_exactly_at(self.cursor(), position, &mut header)? {
            return Ok(PageHeaderReadResult::PageReadFailure(PageReadFailure::Incomplete));
        }
        if !header.starts_with(CAPTURE_PATTERN) || header[4] != 0 {
            return Ok(PageHeaderReadResult::PageReadFailure(PageReadFailure::Invalid));
        }

        let segment_count = header[26];
        let mut segment_table = [0u8; 255];
        let segments = &mut segment_table[..usize::from(segment_count)];
        if !try_read_exactly_at(self.cursor(), position.wrapping_add(PAGE_HEADER_SIZE), segments)? {
            return Ok(PageHeaderReadResult::PageReadFailure(PageReadFailure::Incomplete));
        }

        let mut payload_size: usize = 0;
        for &size in segments.iter() {
            payload_size = payload_size.wrapping_add(usize::from(size));
        }

        if let Some(segment_sizes) = segment_sizes {
            *segment_sizes = copy_bytes(segments)?;
        }

        Ok(PageHeaderReadResult::PageHeader(PageHeader {
            position,
            byte_size: PAGE_HEADER_SIZE
                .wrapping_add(usize::from(segment_count))
                .wrapping_add(payload_size),
            flags: header[5],
            granule_position: load_little_endian_u64(&header, 6) as i64,
            serial_number: load_little_endian_u32(&header, 14),
            sequence_number: load_little_endian_u32(&header, 18),
        }))
    }

    pub fn read_page_at(&mut self, position: usize) -> DecoderErrorOr<Option<Page>> {
        let mut segment_sizes: Box<[u8]> = Box::default();
        let result = self.read_header_at(position, Some(&mut segment_sizes))?;
        let PageHeaderReadResult::PageHeader(header) = result else {
            return Ok(None);
        };

        let mut header_bytes = [0u8; PAGE_HEADER_SIZE];
        if !try_read_exactly_at(self.cursor(), position, &mut header_bytes)? {
            return Ok(None);
        }
        let payload_position = position
            .wrapping_add(PAGE_HEADER_SIZE)
            .wrapping_add(segment_sizes.len());
        let mut payload = create_zeroed(header.end_position().wrapping_sub(payload_position))?;
        if !try_read_exactly_at(self.cursor(), payload_position, &mut payload)? {
            return Ok(None);
        }
        if !verify_page_crc(&header_bytes, &segment_sizes, &payload) {
            return Ok(None);
        }

        Ok(Some(Page {
            header,
            segment_sizes,
            payload,
        }))
    }

    pub fn resync_forward(&mut self, bound: usize) -> DecoderErrorOr<bool> {
        const CAPTURE_PATTERN_OVERLAP: usize = CAPTURE_PATTERN.len() - 1;
        let mut chunk = [0u8; SCAN_CHUNK_SIZE + CAPTURE_PATTERN_OVERLAP];
        let mut chunk_start = self.position;
        while chunk_start < bound {
            let mut chunk_size = chunk.len();
            if bound.wrapping_sub(chunk_start) < chunk_size.wrapping_sub(CAPTURE_PATTERN_OVERLAP) {
                chunk_size = bound.wrapping_sub(chunk_start).wrapping_add(CAPTURE_PATTERN_OVERLAP);
            }
            self.cursor().seek_to_position(chunk_start)?;
            let read_count = self.cursor().read_into(&mut chunk[..chunk_size]);
            let read_count = match read_count {
                Err(error) => {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        return Ok(false);
                    }
                    return Err(error);
                }
                Ok(read_count) => read_count,
            };
            if read_count < CAPTURE_PATTERN.len() {
                return Ok(false);
            }
            let bytes = &chunk[..read_count];
            for i in 0..bytes.len() {
                if i.wrapping_add(CAPTURE_PATTERN.len()) > bytes.len() || chunk_start.wrapping_add(i) >= bound {
                    break;
                }
                if !bytes[i..].starts_with(CAPTURE_PATTERN) {
                    continue;
                }
                if self.read_page_at(chunk_start.wrapping_add(i))?.is_none() {
                    continue;
                }
                self.position = chunk_start.wrapping_add(i);
                return Ok(true);
            }
            chunk_start = chunk_start.wrapping_add(bytes.len().wrapping_sub(CAPTURE_PATTERN_OVERLAP));
        }
        Ok(false)
    }

    pub fn find_last_page_before(&mut self, bound: usize, lower_bound: usize) -> DecoderErrorOr<Option<PageHeader>> {
        const CAPTURE_PATTERN_OVERLAP: usize = CAPTURE_PATTERN.len() - 1;
        let mut chunk = [0u8; SCAN_CHUNK_SIZE + CAPTURE_PATTERN_OVERLAP];
        let mut chunk_end = bound;
        while chunk_end > lower_bound {
            let chunk_start = lower_bound.max(if chunk_end > SCAN_CHUNK_SIZE {
                chunk_end.wrapping_sub(SCAN_CHUNK_SIZE)
            } else {
                0
            });
            let chunk_size = chunk_end
                .wrapping_add(CAPTURE_PATTERN_OVERLAP)
                .min(bound)
                .wrapping_sub(chunk_start);
            self.cursor().seek_to_position(chunk_start)?;
            let read_count = match self.cursor().read_into(&mut chunk[..chunk_size]) {
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }
                    0
                }
                Ok(read_count) => read_count,
            };
            let bytes = &chunk[..read_count];
            for i in (0..bytes.len()).rev() {
                if chunk_start.wrapping_add(i) >= chunk_end || !bytes[i..].starts_with(CAPTURE_PATTERN) {
                    continue;
                }
                let page = self.read_page_at(chunk_start.wrapping_add(i))?;
                if let Some(page) = page
                    && page.header.end_position() <= bound
                {
                    return Ok(Some(page.header));
                }
            }
            chunk_end = chunk_start;
        }
        Ok(None)
    }

    // Resynchronizes after invalid pages. Interrupted reads leave the page available for retry.
    pub fn read_next_page(&mut self) -> DecoderErrorOr<Page> {
        loop {
            if let Some(page) = self.read_page_at(self.position)? {
                self.position = page.header.end_position();
                return Ok(page);
            }
            let mut resync_iterator = self.copy();
            resync_iterator.position = resync_iterator.position.wrapping_add(1);
            if !resync_iterator.resync_forward(usize::MAX)? {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "No page follows",
                ));
            }
            self.position = resync_iterator.position;
        }
    }

    // Header-only reads do not validate the payload or CRC.
    pub fn read_next_page_header(&mut self) -> DecoderErrorOr<PageHeaderReadResult> {
        let result = self.read_header_at(self.position, None)?;
        if let PageHeaderReadResult::PageHeader(header) = &result {
            self.position = header.end_position();
        }
        Ok(result)
    }
}

#[derive(Debug, Default)]
pub struct PacketAssembler {
    partial_packet: Option<Vec<u8>>,
    expected_sequence_number: Option<u32>,
}

impl PacketAssembler {
    pub fn reset(&mut self) {
        self.partial_packet = None;
        self.expected_sequence_number = None;
    }

    // The packets that complete on the page. A packet continued from a page that was not given is dropped.
    pub fn take_completed_packets(&mut self, page: &Page) -> DecoderErrorOr<Vec<Box<[u8]>>> {
        if self.expected_sequence_number != Some(page.header.sequence_number) || !page.header.continues_packet() {
            self.partial_packet = None;
        }
        self.expected_sequence_number = Some(page.header.sequence_number.wrapping_add(1));

        let mut packets = Vec::new();
        for fragment in page.packet_fragments() {
            if fragment.starts_packet {
                self.partial_packet = Some(Vec::new());
            }
            let Some(partial_packet) = &mut self.partial_packet else {
                continue;
            };
            if partial_packet.len().wrapping_add(fragment.bytes.len()) > MAXIMUM_PACKET_SIZE {
                self.reset();
                return Err(DecoderError::corrupted("Packet is too large"));
            }
            decoder_try_alloc!(partial_packet.try_reserve(fragment.bytes.len()));
            partial_packet.extend_from_slice(fragment.bytes);
            if fragment.ends_packet {
                let packet = copy_bytes(partial_packet)?;
                decoder_try_alloc!(packets.try_reserve(1));
                packets.push(packet);
                self.partial_packet = None;
            }
        }
        Ok(packets)
    }
}

fn vorbis_channel_map(channel_count: u8) -> ChannelMap {
    match channel_count {
        1 => ChannelMap::mono(),
        2 => ChannelMap::stereo(),
        3 => ChannelMap::new([Channel::FrontLeft, Channel::FrontCenter, Channel::FrontRight]),
        4 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::BackLeft,
            Channel::BackRight,
        ]),
        5 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontCenter,
            Channel::FrontRight,
            Channel::BackLeft,
            Channel::BackRight,
        ]),
        6 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontCenter,
            Channel::FrontRight,
            Channel::BackLeft,
            Channel::BackRight,
            Channel::LowFrequency,
        ]),
        7 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontCenter,
            Channel::FrontRight,
            Channel::SideLeft,
            Channel::SideRight,
            Channel::BackCenter,
            Channel::LowFrequency,
        ]),
        8 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontCenter,
            Channel::FrontRight,
            Channel::SideLeft,
            Channel::SideRight,
            Channel::BackLeft,
            Channel::BackRight,
            Channel::LowFrequency,
        ]),
        _ => ChannelMap::invalid(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamIdentification {
    pub codec_id: CodecID,
    pub r#type: TrackType,
    // Including the identification packet. Zero when the headers last until the first packet that is not one.
    pub header_packet_count: u32,

    pub sample_rate: u32,
    pub channel_count: u8,
    pub opus_pre_skip: u16,

    pub pixel_width: u32,
    pub pixel_height: u32,
    pub frame_rate_numerator: u32,
    pub frame_rate_denominator: u32,
    pub theora_keyframe_granule_shift: u8,
    pub theora_granule_counts_frames_from_one: bool,
}

impl Default for StreamIdentification {
    fn default() -> Self {
        Self {
            codec_id: CodecID::Unknown,
            r#type: TrackType::Audio,
            header_packet_count: 0,
            sample_rate: 0,
            channel_count: 0,
            opus_pre_skip: 0,
            pixel_width: 0,
            pixel_height: 0,
            frame_rate_numerator: 0,
            frame_rate_denominator: 0,
            theora_keyframe_granule_shift: 0,
            theora_granule_counts_frames_from_one: false,
        }
    }
}

impl StreamIdentification {
    pub fn create_track(&self, identifier: usize) -> Track {
        let mut track = Track::new(
            self.r#type,
            identifier,
            track::Kind::Main,
            Default::default(),
            Default::default(),
        );
        track.set_parsed_codec(ParsedCodec::new(self.codec_id));
        if self.r#type == TrackType::Video {
            track.set_video_data(VideoData {
                pixel_width: u64::from(self.pixel_width),
                pixel_height: u64::from(self.pixel_height),
                color_metadata: Default::default(),
            });
            return track;
        }
        let mut channel_map = vorbis_channel_map(self.channel_count);
        if self.codec_id == CodecID::FLAC {
            channel_map = flac::channel_map(self.channel_count);
        }
        track.set_audio_data(AudioData {
            sample_specification: SampleSpecification::new(self.sample_rate, channel_map),
        });
        track
    }

    pub fn end_units_of_granule_position(&self, granule_position: i64) -> i64 {
        assert!(granule_position >= 0);
        if self.codec_id == CodecID::Theora {
            let shift = u32::from(self.theora_keyframe_granule_shift);
            let keyframe_part = granule_position.wrapping_shr(shift);
            let frames_since_keyframe = granule_position & 1i64.wrapping_shl(shift).wrapping_sub(1);
            let mut frame_count = keyframe_part.wrapping_add(frames_since_keyframe);
            if !self.theora_granule_counts_frames_from_one {
                frame_count = frame_count.wrapping_add(1);
            }
            return frame_count;
        }
        if self.codec_id == CodecID::Opus {
            return granule_position.wrapping_sub(i64::from(self.opus_pre_skip));
        }
        granule_position
    }

    pub fn theora_keyframe_start_units(&self, granule_position: i64) -> i64 {
        assert!(self.codec_id == CodecID::Theora && granule_position >= 0);
        let keyframe_part = granule_position.wrapping_shr(u32::from(self.theora_keyframe_granule_shift));
        if self.theora_granule_counts_frames_from_one {
            return keyframe_part.wrapping_sub(1).max(0);
        }
        keyframe_part
    }

    pub fn time_of_units(&self, units: i64) -> Duration {
        if self.r#type == TrackType::Video {
            return Duration::from_time_units(units, self.frame_rate_denominator, self.frame_rate_numerator);
        }
        Duration::from_time_units(units, 1, self.sample_rate)
    }

    pub fn units_of_time(&self, time: Duration) -> i64 {
        if self.r#type == TrackType::Video {
            return time.to_time_units(self.frame_rate_denominator, self.frame_rate_numerator);
        }
        time.to_time_units(1, self.sample_rate)
    }
}

fn identify_vorbis(packet: &[u8]) -> DecoderErrorOr<StreamIdentification> {
    if packet.len() < 30 || load_little_endian_u32(packet, 7) != 0 {
        return Err(DecoderError::corrupted("Vorbis identification header is invalid"));
    }
    let mut identification = StreamIdentification {
        codec_id: CodecID::Vorbis,
        header_packet_count: 3,
        ..Default::default()
    };
    identification.channel_count = packet[11];
    identification.sample_rate = load_little_endian_u32(packet, 12);
    if identification.channel_count == 0 || identification.sample_rate == 0 {
        return Err(DecoderError::corrupted("Vorbis identification header is invalid"));
    }
    if audio_sample_rate_is_outside_limits(u64::from(identification.sample_rate)) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!(
                "Vorbis sample rate of {} Hz is not supported",
                identification.sample_rate
            ),
        ));
    }
    Ok(identification)
}

fn identify_opus(packet: &[u8]) -> DecoderErrorOr<StreamIdentification> {
    const MAJOR_VERSION_MASK: u8 = 0xF0;
    if packet.len() < 19 || (packet[8] & MAJOR_VERSION_MASK) != 0 {
        return Err(DecoderError::corrupted("Opus identification header is invalid"));
    }
    let mut identification = StreamIdentification {
        codec_id: CodecID::Opus,
        header_packet_count: 2,
        ..Default::default()
    };
    identification.channel_count = packet[9];
    identification.opus_pre_skip = load_little_endian_u16(packet, 10);
    identification.sample_rate = 48_000;
    if identification.channel_count == 0 {
        return Err(DecoderError::corrupted("Opus identification header is invalid"));
    }
    Ok(identification)
}

const OGG_FLAC_STREAM_INFO_OFFSET: usize = 17;

fn identify_flac(packet: &[u8]) -> DecoderErrorOr<StreamIdentification> {
    // The mapping header, the native stream marker, then the STREAMINFO block with its own header.
    if packet.len() < OGG_FLAC_STREAM_INFO_OFFSET + flac::STREAM_INFO_SIZE
        || packet[5] != 1
        || !packet[9..].starts_with(b"fLaC")
        || (packet[13] & 0x7F) != 0
    {
        return Err(DecoderError::corrupted("FLAC identification header is invalid"));
    }
    let stream_info = flac::parse_stream_info(&packet[OGG_FLAC_STREAM_INFO_OFFSET..][..flac::STREAM_INFO_SIZE])?;
    let mut identification = StreamIdentification {
        codec_id: CodecID::FLAC,
        ..Default::default()
    };
    let following_header_count = load_big_endian_u16(packet, 7);
    if following_header_count != 0 {
        identification.header_packet_count = u32::from(following_header_count).wrapping_add(1);
    }
    identification.sample_rate = stream_info.sample_rate;
    identification.channel_count = stream_info.channel_count;
    Ok(identification)
}

fn identify_theora(packet: &[u8]) -> DecoderErrorOr<StreamIdentification> {
    if packet.len() < 42 || packet[7] != 3 || packet[8] != 2 {
        return Err(DecoderError::corrupted("Theora identification header is invalid"));
    }
    let load24 = |offset: usize| {
        (u32::from(packet[offset]) << 16)
            | (u32::from(packet[offset.wrapping_add(1)]) << 8)
            | u32::from(packet[offset.wrapping_add(2)])
    };
    let mut identification = StreamIdentification {
        codec_id: CodecID::Theora,
        r#type: TrackType::Video,
        header_packet_count: 3,
        ..Default::default()
    };
    identification.pixel_width = load24(14);
    identification.pixel_height = load24(17);
    identification.frame_rate_numerator = load_big_endian_u32(packet, 22);
    identification.frame_rate_denominator = load_big_endian_u32(packet, 26);
    identification.theora_keyframe_granule_shift = ((packet[40] & 0x03) << 3) | (packet[41] >> 5);
    identification.theora_granule_counts_frames_from_one = packet[9] >= 1;
    if identification.pixel_width == 0
        || identification.pixel_height == 0
        || identification.frame_rate_numerator == 0
        || identification.frame_rate_denominator == 0
    {
        return Err(DecoderError::corrupted("Theora identification header is invalid"));
    }
    Ok(identification)
}

// Empty when the codec is not one we read.
pub fn identify_stream(first_packet: &[u8]) -> DecoderErrorOr<Option<StreamIdentification>> {
    if first_packet.starts_with(b"\x01vorbis") {
        return Ok(Some(identify_vorbis(first_packet)?));
    }
    if first_packet.starts_with(b"OpusHead") {
        return Ok(Some(identify_opus(first_packet)?));
    }
    if first_packet.starts_with(b"\x7fFLAC") {
        return Ok(Some(identify_flac(first_packet)?));
    }
    if first_packet.starts_with(b"\x80theora") {
        return Ok(Some(identify_theora(first_packet)?));
    }
    Ok(None)
}

pub fn is_header_packet(identification: &StreamIdentification, packet: &[u8]) -> bool {
    match identification.codec_id {
        CodecID::Vorbis => !packet.is_empty() && (packet[0] & 0x01) != 0,
        CodecID::Theora => !packet.is_empty() && (packet[0] & 0x80) != 0,
        CodecID::Opus => packet.starts_with(b"OpusHead") || packet.starts_with(b"OpusTags"),
        // Metadata blocks begin with their type, and only frames begin with the first byte of their sync code.
        CodecID::FLAC => packet.is_empty() || packet[0] != 0xFF,
        _ => unreachable!(),
    }
}

pub fn is_theora_keyframe(packet: &[u8]) -> bool {
    !packet.is_empty() && (packet[0] & 0xC0) == 0
}

pub fn build_codec_initialization_data(
    identification: &StreamIdentification,
    header_packets: &[Box<[u8]>],
) -> DecoderErrorOr<Box<[u8]>> {
    assert!(!header_packets.is_empty());
    match identification.codec_id {
        CodecID::Opus => copy_bytes(&header_packets[0]),
        CodecID::FLAC => {
            // The native stream marker and a STREAMINFO block marked as the last, which is what FLAC streams start
            // with.
            let stream_info = &header_packets[0][OGG_FLAC_STREAM_INFO_OFFSET..][..flac::STREAM_INFO_SIZE];
            let mut data = create_zeroed(8 + flac::STREAM_INFO_SIZE)?;
            data[..4].copy_from_slice(b"fLaC");
            data[4] = 0x80;
            data[5] = 0;
            data[6] = 0;
            data[7] = flac::STREAM_INFO_SIZE as u8;
            data[8..][..stream_info.len()].copy_from_slice(stream_info);
            Ok(data)
        }
        CodecID::Vorbis | CodecID::Theora => {
            // The three headers in Xiph lacing: a count of all but the last, then all but the last one's sizes.
            if header_packets.len() != 3 {
                return Err(DecoderError::corrupted("Stream does not have three header packets"));
            }
            let mut size: Option<usize> = Some(1);
            for packet in &header_packets[..2] {
                size = size.and_then(|size| size.checked_add((packet.len() / 255).wrapping_add(1)));
            }
            for packet in header_packets {
                size = size.and_then(|size| size.checked_add(packet.len()));
            }
            let Some(size) = size else {
                return Err(DecoderError::corrupted("Header packets are too large"));
            };
            let mut data = create_zeroed(size)?;
            let mut offset: usize = 0;
            data[offset] = 2;
            offset = offset.wrapping_add(1);
            for packet in &header_packets[..2] {
                let mut remaining = packet.len();
                while remaining >= 255 {
                    data[offset] = 255;
                    offset = offset.wrapping_add(1);
                    remaining = remaining.wrapping_sub(255);
                }
                data[offset] = remaining as u8;
                offset = offset.wrapping_add(1);
            }
            for packet in header_packets {
                data[offset..][..packet.len()].copy_from_slice(packet);
                offset = offset.wrapping_add(packet.len());
            }
            Ok(data)
        }
        _ => unreachable!(),
    }
}
