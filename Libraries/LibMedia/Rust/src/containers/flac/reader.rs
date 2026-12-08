/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::flac::{self, StreamInfo};
use crate::containers::id3;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::media_stream::{Endianness, MediaStreamCursor, MediaStreamCursorExtensions, SharedCursor};
use ak::time::Duration;
use std::borrow::BorrowMut;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

const SCAN_CHUNK_SIZE: usize = 4 * KIB;
// No frame of the largest block, channel count and bit depth the format allows comes near this.
const MAXIMUM_FRAME_SIZE: usize = 4 * MIB;
// Junk between the metadata and the first frame is covered within this distance.
const MAXIMUM_SYNC_SEARCH_BYTE_COUNT: usize = 64 * KIB;
const SEEK_POINT_SIZE: usize = 18;
// A seek point a second for eighteen hours; a table claiming more is not read any further.
const MAXIMUM_SEEK_POINT_COUNT: usize = 64 * KIB;
const PLACEHOLDER_SEEK_POINT_SAMPLE_NUMBER: u64 = u64::MAX;
const ID3_VERSION_1_TAG_SIZE: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MetadataBlockType(u8);

#[allow(non_upper_case_globals)]
impl MetadataBlockType {
    const StreamInfo: Self = Self(0);
    const SeekTable: Self = Self(3);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeekPoint {
    pub sample_number: u64,
    // From the first frame.
    pub byte_offset: u64,
}

// What telling the frames of a stream apart takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSync {
    pub sync_code: u16,
    // Zero for a stream whose frames vary in size and number their first sample instead.
    pub fixed_block_size: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameHeader {
    pub position: usize,
    pub byte_size: usize,
    pub sample_number: u64,
    pub block_size: u16,
}

#[derive(Debug)]
pub struct Frame {
    pub header: FrameHeader,
    pub data: Box<[u8]>,
}

impl Frame {
    pub fn end_position(&self) -> usize {
        self.header.position.wrapping_add(self.data.len())
    }
}

// Whether to look for the next frame upon finding none at the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resynchronize {
    No,
    Yes,
}

fn copy_bytes(bytes: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    let mut copy = Vec::new();
    decoder_try_alloc!(copy.try_reserve_exact(bytes.len()));
    copy.extend_from_slice(bytes);
    Ok(copy.into_boxed_slice())
}

// Frames carry no size, so a frame ends where the next one begins, which the CRC every frame ends with confirms.
pub struct FrameIterator<Cursor = Box<dyn MediaStreamCursor>> {
    cursor: Cursor,
    sync: FrameSync,
    position: usize,
    resynchronize: Resynchronize,
}

impl<Cursor: BorrowMut<dyn MediaStreamCursor>> FrameIterator<Cursor> {
    pub fn new(cursor: Cursor, sync: FrameSync, position: usize, resynchronize: Resynchronize) -> Self {
        Self {
            cursor,
            sync,
            position,
            resynchronize,
        }
    }

    // A copy that reads through the same cursor and keeps a separate position.
    pub fn copy(&mut self) -> FrameIterator<SharedCursor<'_>> {
        FrameIterator {
            cursor: self.cursor.borrow_mut(),
            sync: self.sync,
            position: self.position,
            resynchronize: self.resynchronize,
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

    fn parse_header_at(&mut self, position: usize) -> DecoderErrorOr<Option<FrameHeader>> {
        if self.cursor().seek_to_position(position).is_err() {
            return Ok(None);
        }
        let sync = self.sync;
        let frame_info = flac::parse_frame_header(self.cursor(), sync.sync_code, sync.fixed_block_size)?;
        let Some(frame_info) = frame_info else {
            return Ok(None);
        };
        Ok(Some(FrameHeader {
            position,
            byte_size: self.cursor().position().wrapping_sub(position),
            sample_number: frame_info.sample_number,
            block_size: frame_info.block_size,
        }))
    }

    fn find_header_at_or_after(&mut self, position: usize, bound: usize) -> DecoderErrorOr<Option<FrameHeader>> {
        let sync_low_byte = (self.sync.sync_code & 0xFF) as u8;
        // The chunks overlap by a byte so that a sync code split between two is seen.
        let mut chunk = [0u8; SCAN_CHUNK_SIZE + 1];
        let mut chunk_start = position;
        while chunk_start.wrapping_add(1) < bound {
            let chunk_size = chunk.len().min(bound.wrapping_sub(chunk_start));
            self.cursor().seek_to_position(chunk_start)?;
            let read_count = self.cursor().read_into(&mut chunk[..chunk_size])?;
            if read_count < 2 {
                return Ok(None);
            }
            for i in 0..read_count.wrapping_sub(1) {
                if chunk[i] != 0xFF || chunk[i.wrapping_add(1)] != sync_low_byte {
                    continue;
                }
                if let Some(header) = self.parse_header_at(chunk_start.wrapping_add(i))? {
                    return Ok(Some(header));
                }
            }
            chunk_start = chunk_start.wrapping_add(read_count.wrapping_sub(1));
        }
        Ok(None)
    }

    fn find_header_before(&mut self, bound: usize, lower_bound: usize) -> DecoderErrorOr<Option<FrameHeader>> {
        let sync_low_byte = (self.sync.sync_code & 0xFF) as u8;
        let mut chunk = [0u8; SCAN_CHUNK_SIZE + 1];
        let mut chunk_end = bound;
        while chunk_end > lower_bound.wrapping_add(1) {
            let chunk_start = if chunk_end.wrapping_sub(lower_bound) > chunk.len() {
                chunk_end.wrapping_sub(chunk.len())
            } else {
                lower_bound
            };
            let chunk_size = chunk_end.wrapping_sub(chunk_start);
            self.cursor().seek_to_position(chunk_start)?;
            let read_count = self.cursor().read_into(&mut chunk[..chunk_size])?;
            if read_count != chunk_size {
                return Ok(None);
            }
            for i in (0..chunk_size.wrapping_sub(1)).rev() {
                if chunk[i] != 0xFF || chunk[i.wrapping_add(1)] != sync_low_byte {
                    continue;
                }
                let header = self.parse_header_at(chunk_start.wrapping_add(i))?;
                if let Some(header) = header
                    && header.position.wrapping_add(header.byte_size) <= bound
                {
                    return Ok(Some(header));
                }
            }
            if chunk_start == lower_bound {
                break;
            }
            chunk_end = chunk_start.wrapping_add(1);
        }
        Ok(None)
    }

    // A damaged frame fails its CRC, so the frame after it is told by its place in the sequence instead, with the frame
    // after that confirming it.
    fn frame_follows(&mut self, header: &FrameHeader, candidate: &FrameHeader) -> DecoderErrorOr<bool> {
        if candidate.sample_number <= header.sample_number {
            return Ok(false);
        }
        if candidate.sample_number == header.sample_number.wrapping_add(u64::from(header.block_size)) {
            return Ok(true);
        }
        let following = self.find_header_at_or_after(
            candidate.position.wrapping_add(candidate.byte_size),
            candidate.position.wrapping_add(MAXIMUM_FRAME_SIZE),
        )?;
        Ok(following.is_some_and(|following| {
            following.sample_number == candidate.sample_number.wrapping_add(u64::from(candidate.block_size))
        }))
    }

    // Moves to the first header at or after the position, which an estimated position has to be brought to before
    // frames are read from it. False when the stream ends, or the bound is reached, first.
    pub fn resync_forward(&mut self, bound: usize) -> DecoderErrorOr<bool> {
        let header_or_error = self.find_header_at_or_after(self.position, bound);
        let header = match header_or_error {
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    return Ok(false);
                }
                return Err(error);
            }
            Ok(header) => header,
        };
        let Some(header) = header else {
            return Ok(false);
        };
        self.position = header.position;
        Ok(true)
    }

    fn read_frame_at(&mut self, header: &FrameHeader) -> DecoderErrorOr<Option<Frame>> {
        let sync_low_byte = (self.sync.sync_code & 0xFF) as u8;
        let frame_start = header.position;
        let limit = frame_start.wrapping_add(MAXIMUM_FRAME_SIZE);

        let mut frame_bytes: Vec<u8> = Vec::new();
        // The next frame's header cannot begin inside this frame's header or its two CRC bytes.
        let mut scan_offset = header.byte_size.max(2);
        loop {
            let read_position = frame_start.wrapping_add(frame_bytes.len());
            if read_position >= limit {
                return Ok(None);
            }

            let chunk_size = SCAN_CHUNK_SIZE.min(limit.wrapping_sub(read_position));
            let scanned_size = frame_bytes.len();
            decoder_try_alloc!(frame_bytes.try_reserve(chunk_size));
            frame_bytes.resize(scanned_size.wrapping_add(chunk_size), 0);
            self.cursor().seek_to_position(read_position)?;
            let read_result = self.cursor().read_into(&mut frame_bytes[scanned_size..]);
            let read_count = match read_result {
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream || scanned_size < header.byte_size {
                        return Err(error);
                    }
                    frame_bytes.truncate(scanned_size);
                    break;
                }
                Ok(read_count) => read_count,
            };
            frame_bytes.truncate(scanned_size.wrapping_add(read_count));
            if read_count == 0 {
                return Ok(None);
            }

            for i in scan_offset..frame_bytes.len().wrapping_sub(1) {
                if frame_bytes[i] != 0xFF || frame_bytes[i.wrapping_add(1)] != sync_low_byte {
                    continue;
                }
                let candidate = self.parse_header_at(frame_start.wrapping_add(i))?;
                let Some(candidate) = candidate else {
                    continue;
                };
                let frame_crc =
                    (u16::from(frame_bytes[i.wrapping_sub(2)]) << 8) | u16::from(frame_bytes[i.wrapping_sub(1)]);
                let frame_is_intact = flac::compute_frame_crc(&frame_bytes[..i.wrapping_sub(2)]) == frame_crc;
                if !frame_is_intact && !self.frame_follows(header, &candidate)? {
                    continue;
                }
                return Ok(Some(Frame {
                    header: *header,
                    data: copy_bytes(&frame_bytes[..i])?,
                }));
            }
            scan_offset = frame_bytes.len().wrapping_sub(1);
        }

        // The last frame of a stream runs to its end, less a tag written after the audio.
        if frame_bytes.len() >= header.byte_size.wrapping_add(ID3_VERSION_1_TAG_SIZE) {
            let tag = &frame_bytes[frame_bytes.len().wrapping_sub(ID3_VERSION_1_TAG_SIZE)..];
            if &tag[..3] == b"TAG" {
                frame_bytes.truncate(frame_bytes.len().wrapping_sub(ID3_VERSION_1_TAG_SIZE));
            }
        }
        Ok(Some(Frame {
            header: *header,
            data: copy_bytes(&frame_bytes)?,
        }))
    }

    // The last frame heading before the bound, without moving.
    pub fn find_last_header_before(&mut self, bound: usize, lower_bound: usize) -> Option<FrameHeader> {
        self.find_header_before(bound, lower_bound).unwrap_or_default()
    }

    // Reads the frame at the position and moves past it. Nothing moves until the whole frame has been read.
    pub fn read_next_frame(&mut self) -> DecoderErrorOr<Frame> {
        let mut position = self.position;
        loop {
            let mut frame = None;
            if let Some(header) = self.parse_header_at(position)? {
                frame = self.read_frame_at(&header)?;
            }
            if let Some(frame) = frame {
                self.position = frame.end_position();
                return Ok(frame);
            }

            // No frame heads the position, or what heads it has no end within a frame's reach, so it was not a header.
            if self.resynchronize == Resynchronize::No {
                return Err(DecoderError::corrupted("No FLAC frame at the expected position"));
            }
            let next_header = self.find_header_at_or_after(position.wrapping_add(1), usize::MAX)?;
            let Some(next_header) = next_header else {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            };
            position = next_header.position;
        }
    }
}

fn header_at(
    cursor: &mut dyn MediaStreamCursor,
    candidate: usize,
    stream_info: &StreamInfo,
    frame_sync: &mut FrameSync,
) -> DecoderErrorOr<Option<FrameHeader>> {
    if cursor.seek_to_position(candidate).is_err() {
        return Ok(None);
    }
    let sync_code_or_error = cursor.read_value::<u16>(Endianness::Big);
    let sync_code = match sync_code_or_error {
        Ok(sync_code) if flac::is_sync_code(sync_code) => sync_code,
        _ => return Ok(None),
    };
    let fixed_block_size = if (sync_code & 1) != 0 {
        0
    } else {
        stream_info.maximum_block_size
    };
    if cursor.seek_to_position(candidate).is_err() {
        return Ok(None);
    }
    let frame_info = flac::parse_frame_header(cursor, sync_code, fixed_block_size)?;
    let Some(frame_info) = frame_info else {
        return Ok(None);
    };
    *frame_sync = FrameSync {
        sync_code,
        fixed_block_size,
    };
    Ok(Some(FrameHeader {
        position: candidate,
        byte_size: cursor.position().wrapping_sub(candidate),
        sample_number: frame_info.sample_number,
        block_size: frame_info.block_size,
    }))
}

// Finds the first frame, which follows the metadata directly unless a writer left junk between them.
fn find_first_frame(
    cursor: &mut dyn MediaStreamCursor,
    position: usize,
    stream_info: &StreamInfo,
    frame_sync: &mut FrameSync,
) -> DecoderErrorOr<FrameHeader> {
    if let Some(header) = header_at(cursor, position, stream_info, frame_sync)? {
        return Ok(header);
    }

    let mut chunk = [0u8; SCAN_CHUNK_SIZE + 1];
    let mut chunk_start = position;
    let bound = position.wrapping_add(MAXIMUM_SYNC_SEARCH_BYTE_COUNT);
    while chunk_start.wrapping_add(1) < bound {
        cursor.seek_to_position(chunk_start)?;
        let chunk_size = chunk.len().min(bound.wrapping_sub(chunk_start));
        let read_count = cursor.read_into(&mut chunk[..chunk_size])?;
        if read_count < 2 {
            break;
        }
        for i in 0..read_count.wrapping_sub(1) {
            if chunk[i] != 0xFF || (chunk[i.wrapping_add(1)] & 0xFE) != 0xF8 {
                continue;
            }
            if let Some(header) = header_at(cursor, chunk_start.wrapping_add(i), stream_info, frame_sync)? {
                return Ok(header);
            }
        }
        chunk_start = chunk_start.wrapping_add(read_count.wrapping_sub(1));
    }
    Err(DecoderError::corrupted("No FLAC frame follows the metadata"))
}

// Reads the metadata blocks ahead of a stream's frames.
#[derive(Clone, Debug)]
pub struct Reader {
    stream_info: StreamInfo,
    frame_sync: FrameSync,
    first_frame_position: usize,
    seek_points: Vec<SeekPoint>,
    codec_initialization_data: Vec<u8>,
}

impl Reader {
    pub fn from_stream(cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Reader> {
        let mut position: usize = 0;
        let mut tag_header = [0u8; id3::VERSION_2_HEADER_SIZE];
        cursor.seek_to_position(0)?;
        let tag_header_read = cursor.read_into(&mut tag_header);
        if tag_header_read.is_err() || tag_header_read.is_ok_and(|read_count| read_count != tag_header.len()) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Stream is too short to be FLAC",
            ));
        }
        if let Some(tag_size) = id3::version_2_tag_size(&tag_header) {
            position = tag_size;
        }

        let mut marker = [0u8; 4];
        cursor.seek_to_position(position)?;
        let marker_read = cursor.read_into(&mut marker);
        if marker_read.is_err() || marker_read.is_ok_and(|read_count| read_count != marker.len()) || &marker != b"fLaC"
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Stream does not begin with the FLAC marker",
            ));
        }
        position = position.wrapping_add(marker.len());

        let mut codec_initialization_data = Vec::new();
        decoder_try_alloc!(codec_initialization_data.try_reserve(4));
        codec_initialization_data.extend_from_slice(b"fLaC");
        let mut stream_info: Option<StreamInfo> = None;
        let mut seek_points: Vec<SeekPoint> = Vec::new();
        loop {
            cursor.seek_to_position(position)?;
            let block_header = cursor.read_value::<u32>(Endianness::Big)?;
            let is_last_block = (block_header >> 31) != 0;
            let block_type = MetadataBlockType(((block_header >> 24) & 0x7F) as u8);
            let block_size = (block_header & 0xFFFFFF) as usize;
            let block_body = position.wrapping_add(size_of::<u32>());

            if stream_info.is_none() {
                if block_type != MetadataBlockType::StreamInfo || block_size != flac::STREAM_INFO_SIZE {
                    return Err(DecoderError::corrupted("FLAC stream does not begin with STREAMINFO"));
                }
                let mut block = [0u8; flac::STREAM_INFO_SIZE];
                cursor.read_until_filled(&mut block)?;
                stream_info = Some(flac::parse_stream_info(&block)?);
                // The decoder's copy stands alone, so it is the last block.
                decoder_try_alloc!(codec_initialization_data.try_reserve(4));
                codec_initialization_data.extend_from_slice(&[0x80, 0x00, 0x00, flac::STREAM_INFO_SIZE as u8]);
                decoder_try_alloc!(codec_initialization_data.try_reserve(block.len()));
                codec_initialization_data.extend_from_slice(&block);
            } else if block_type == MetadataBlockType::SeekTable && seek_points.is_empty() {
                if !block_size.is_multiple_of(SEEK_POINT_SIZE) {
                    return Err(DecoderError::corrupted("FLAC SEEKTABLE has a partial seek point"));
                }
                let seek_point_count = (block_size / SEEK_POINT_SIZE).min(MAXIMUM_SEEK_POINT_COUNT);
                for _ in 0..seek_point_count {
                    let sample_number = cursor.read_value::<u64>(Endianness::Big)?;
                    let byte_offset = cursor.read_value::<u64>(Endianness::Big)?;
                    cursor.read_value::<u16>(Endianness::Big)?; // The samples in the frame, which the frame itself tells.
                    if sample_number != PLACEHOLDER_SEEK_POINT_SAMPLE_NUMBER {
                        decoder_try_alloc!(seek_points.try_reserve(1));
                        seek_points.push(SeekPoint {
                            sample_number,
                            byte_offset,
                        });
                    }
                }
            }

            position = block_body.wrapping_add(block_size);
            if is_last_block {
                break;
            }
        }

        let stream_info = stream_info.unwrap();
        let mut frame_sync = FrameSync {
            sync_code: 0xFFF8,
            fixed_block_size: stream_info.maximum_block_size,
        };
        let mut first_frame_position = position;
        let first_frame = find_first_frame(cursor, position, &stream_info, &mut frame_sync);
        match first_frame {
            Ok(first_frame) => first_frame_position = first_frame.position,
            Err(error) => {
                if error.category() != DecoderErrorCategory::EndOfStream {
                    return Err(error);
                }
            }
        }
        Ok(Reader {
            stream_info,
            frame_sync,
            first_frame_position,
            seek_points,
            codec_initialization_data,
        })
    }

    pub fn stream_info(&self) -> &StreamInfo {
        &self.stream_info
    }

    pub fn frame_sync(&self) -> &FrameSync {
        &self.frame_sync
    }

    pub fn first_frame_position(&self) -> usize {
        self.first_frame_position
    }

    pub fn seek_points(&self) -> &[SeekPoint] {
        &self.seek_points
    }

    // The stream's marker and STREAMINFO block, which is what a decoder is configured with.
    pub fn codec_initialization_data(&self) -> &[u8] {
        &self.codec_initialization_data
    }

    // Zero when the stream does not say.
    pub fn duration(&self) -> Duration {
        Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(self.stream_info.total_sample_count),
            1,
            self.stream_info.sample_rate,
        )
    }
}
