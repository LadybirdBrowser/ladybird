/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::audio_frames::{AudioTiming, FrameHeader, StreamInfo};
use crate::containers::id3;
use crate::decoder_error::{DecoderErrorOr, is_stream_control_flow};
use crate::media_stream::MediaStreamCursor;
use ak::time::Duration;
use std::cmp::{max, min};
use std::marker::PhantomData;
use std::ops::DerefMut;

const SYNC_SCAN_CHUNK_SIZE: usize = 4096;
pub const MAXIMUM_HEADER_SIZE: usize = 8;
const FRAME_COUNT_RULING_OUT_A_FALSE_SYNC_CODE: usize = 3;

fn read_available<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
    buffer: &mut [u8],
) -> DecoderErrorOr<usize> {
    let result = (|| -> DecoderErrorOr<usize> {
        cursor.seek_to_position(position)?;
        cursor.read_into(buffer)
    })();
    if let Err(error) = &result
        && !is_stream_control_flow(error.category())
    {
        return Ok(0);
    }
    result
}

pub fn read_exact<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
    buffer: &mut [u8],
) -> DecoderErrorOr<bool> {
    Ok(read_available(cursor, position, buffer)? == buffer.len())
}

#[derive(Clone, Copy, Debug)]
pub struct Frame<Header> {
    pub position: usize,
    pub header: Header,
}

#[derive(Debug)]
pub struct FrameWithData<Header> {
    pub header: Header,
    /// The frame from its payload offset on.
    pub data: Box<[u8]>,
}

// Whether to scan forward for a sync code upon finding an invalid frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Resynchronize {
    No,
    Yes,
}

pub struct FrameIterator<Header, Cursor: DerefMut<Target: MediaStreamCursor>> {
    cursor: Cursor,
    position: usize,
    resynchronize: Resynchronize,
    header: PhantomData<Header>,
}

impl<Header: FrameHeader, Cursor: DerefMut<Target: MediaStreamCursor>> FrameIterator<Header, Cursor> {
    pub fn new(cursor: Cursor, position: usize, resynchronize: Resynchronize) -> Self {
        Self {
            cursor,
            position,
            resynchronize,
            header: PhantomData,
        }
    }

    fn read_frame(&mut self) -> DecoderErrorOr<Option<Frame<Header>>> {
        let mut buffer = [0u8; MAXIMUM_HEADER_SIZE];
        let frame_header_data = &mut buffer[..Header::SIZE];
        if !read_exact(&mut *self.cursor, self.position, frame_header_data)? {
            return Ok(None);
        }

        let header = Header::parse(frame_header_data);
        let Some(header) = header else {
            return Ok(None);
        };

        let frame = Frame {
            position: self.position,
            header,
        };
        self.position = self.position.wrapping_add(usize::from(header.frame_byte_size()));
        Ok(Some(frame))
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> DecoderErrorOr<Option<Frame<Header>>> {
        let frame = self.read_frame()?;
        if frame.is_some() || self.resynchronize == Resynchronize::No {
            return Ok(frame);
        }

        let boundary = Reader::<Header>::find_frame_boundary_at_or_after(
            &mut *self.cursor,
            self.position.wrapping_add(1),
            usize::MAX,
        )?;
        let Some(boundary) = boundary else {
            return Ok(None);
        };

        self.position = boundary;
        self.read_frame()
    }

    fn read_frame_data(&mut self, frame: &Frame<Header>) -> DecoderErrorOr<Box<[u8]>> {
        let payload_offset = frame.header.payload_offset();
        let frame_byte_size = usize::from(frame.header.frame_byte_size());
        assert!(frame_byte_size > payload_offset);

        self.cursor
            .seek_to_position(frame.position.wrapping_add(payload_offset))?;
        self.cursor.read_bytes(frame_byte_size.wrapping_sub(payload_offset))
    }

    // Moves past the frame only once its data has been read, so an interrupted read can be retried.
    pub fn read_next_frame(&mut self) -> DecoderErrorOr<Option<FrameWithData<Header>>> {
        let frame = self.next()?;
        let Some(frame) = frame else {
            return Ok(None);
        };
        let data = self.read_frame_data(&frame);
        let data = match data {
            Ok(data) => data,
            Err(error) => {
                self.position = frame.position;
                return Err(error);
            }
        };
        Ok(Some(FrameWithData {
            header: frame.header,
            data,
        }))
    }

    pub fn restart_at(&mut self, position: usize, resynchronize: Resynchronize) {
        self.position = position;
        self.resynchronize = resynchronize;
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn cursor(&mut self) -> &mut Cursor::Target {
        &mut self.cursor
    }
}

fn skip_identification_tags<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor) -> DecoderErrorOr<usize> {
    let mut position: usize = 0;
    loop {
        let mut tag_header = [0u8; id3::VERSION_2_HEADER_SIZE];
        if !read_exact(cursor, position, &mut tag_header)? {
            break;
        }
        let tag_size = id3::version_2_tag_size(&tag_header);
        let Some(tag_size) = tag_size else {
            break;
        };
        position = position.wrapping_add(tag_size);
    }
    Ok(position)
}

#[derive(Default)]
struct FrameScan<Header> {
    position: usize,
    header: Header,
    frame_count: usize,
    sample_count: u64,
    byte_count: usize,
}

fn scan_frames_at<Header: FrameHeader, Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
) -> DecoderErrorOr<Option<FrameScan<Header>>> {
    let mut iterator = FrameIterator::<Header, _>::new(cursor, position, Resynchronize::No);

    let mut scan = FrameScan::default();
    while scan.frame_count < FRAME_COUNT_RULING_OUT_A_FALSE_SYNC_CODE
        || scan.byte_count < Header::BITRATE_SCAN_BYTE_COUNT
    {
        let frame = iterator.next()?;
        let Some(frame) = frame else {
            break;
        };
        if scan.frame_count == 0 {
            scan.position = frame.position;
            scan.header = frame.header;
        }
        scan.frame_count = scan.frame_count.wrapping_add(1);
        scan.sample_count = scan.sample_count.wrapping_add(u64::from(frame.header.sample_count()));
        scan.byte_count = scan
            .byte_count
            .wrapping_add(usize::from(frame.header.frame_byte_size()));
    }

    if scan.frame_count == 0 {
        return Ok(None);
    }
    Ok(Some(scan))
}

fn begins_a_frame<Header: FrameHeader, Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
) -> DecoderErrorOr<bool> {
    Ok(FrameIterator::<Header, _>::new(cursor, position, Resynchronize::No)
        .next()?
        .is_some())
}

fn begins_a_frame_sequence<Header: FrameHeader, Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
) -> DecoderErrorOr<bool> {
    let mut iterator = FrameIterator::<Header, _>::new(cursor, position, Resynchronize::No);

    let mut previous_header: Option<Header> = None;
    for _ in 0..FRAME_COUNT_RULING_OUT_A_FALSE_SYNC_CODE {
        let frame = iterator.next()?;
        let Some(frame) = frame else {
            return Ok(false);
        };
        if let Some(previous_header) = &previous_header
            && !previous_header.describes_the_same_stream_as(&frame.header)
        {
            return Ok(false);
        }
        previous_header = Some(frame.header);
    }
    Ok(true)
}

fn has_sync_code_at<Header: FrameHeader>(bytes: &[u8], index: usize) -> bool {
    if index.wrapping_add(2) > bytes.len() {
        return false;
    }
    Header::has_sync_code(u16::from_be_bytes([bytes[index], bytes[index.wrapping_add(1)]]))
}

// A stream carries its frames from where its identification tags end, but one that was cut can have
// junk in between, so the frames are searched for when they do not begin there.
fn find_first_frame_position<Header: FrameHeader, Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
) -> DecoderErrorOr<Option<usize>> {
    let position = skip_identification_tags(cursor)?;
    if begins_a_frame::<Header, _>(cursor, position)? {
        return Ok(Some(position));
    }
    Reader::<Header>::find_frame_boundary_at_or_after(
        cursor,
        position,
        position.wrapping_add(Reader::<Header>::MAXIMUM_SYNC_SEARCH_BYTE_COUNT),
    )
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Reader<Header> {
    first_audio_frame_position: usize,
    frame_header: Header,
    stream_info: Option<StreamInfo>,
    duration: Duration,
    duration_is_estimated: bool,
}

impl<Header: FrameHeader> Reader<Header> {
    // Junk ahead of the audio is left over from a stream that was cut, so a bound only has to be far
    // enough out to cover that, and it keeps a stream that only claims to hold audio from being read
    // in full. FFmpeg and Firefox both settled on the same distance.
    pub const MAXIMUM_SYNC_SEARCH_BYTE_COUNT: usize = 64 * 1024;

    // Finds the position of a frame that begins a run of valid frames, so that a false sync code in
    // the middle of a stream is not mistaken for a frame boundary.
    pub fn find_frame_boundary_at_or_after<Cursor: MediaStreamCursor + ?Sized>(
        cursor: &mut Cursor,
        start_byte: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        let mut scan_position = start_byte;

        let mut buffer = [0u8; SYNC_SCAN_CHUNK_SIZE];
        while scan_position.wrapping_add(Header::SIZE) <= upper_bound {
            let chunk_size = min(SYNC_SCAN_CHUNK_SIZE, upper_bound.wrapping_sub(scan_position));
            let chunk_size = min(
                chunk_size,
                read_available(cursor, scan_position, &mut buffer[..chunk_size])?,
            );
            let chunk = &buffer[..chunk_size];
            if chunk.len() < 2 {
                break;
            }

            let mut index: usize = 0;
            while index.wrapping_add(1) < chunk.len() {
                if has_sync_code_at::<Header>(chunk, index)
                    && begins_a_frame_sequence::<Header, _>(cursor, scan_position.wrapping_add(index))?
                {
                    return Ok(Some(scan_position.wrapping_add(index)));
                }
                index = index.wrapping_add(1);
            }

            if chunk.len() < SYNC_SCAN_CHUNK_SIZE {
                break;
            }
            scan_position = scan_position.wrapping_add(chunk.len().wrapping_sub(1));
        }

        Ok(None)
    }

    pub fn find_frame_boundary_at_or_before<Cursor: MediaStreamCursor + ?Sized>(
        cursor: &mut Cursor,
        target_byte: usize,
        lower_bound: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        assert!(target_byte <= upper_bound);

        let mut chunk_end = min(target_byte.wrapping_add(2), upper_bound);

        let mut buffer = [0u8; SYNC_SCAN_CHUNK_SIZE];
        while chunk_end >= lower_bound.wrapping_add(2) {
            let mut chunk_start = chunk_end.saturating_sub(SYNC_SCAN_CHUNK_SIZE);
            chunk_start = max(chunk_start, lower_bound);

            let chunk = &mut buffer[..chunk_end.wrapping_sub(chunk_start)];
            if !read_exact(cursor, chunk_start, chunk)? {
                return Ok(None);
            }
            let chunk = &*chunk;

            for index in (0..chunk.len()).rev() {
                if !has_sync_code_at::<Header>(chunk, index) {
                    continue;
                }
                let candidate = chunk_start.wrapping_add(index);
                if candidate > target_byte {
                    continue;
                }
                if begins_a_frame_sequence::<Header, _>(cursor, candidate)? {
                    return Ok(Some(candidate));
                }
            }

            if chunk_start == lower_bound {
                break;
            }
            chunk_end = chunk_start.wrapping_add(1);
        }

        Ok(None)
    }

    // Returns nothing until enough frames are available to tell audio apart from a false sync code.
    pub fn from_stream<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor) -> DecoderErrorOr<Option<Self>> {
        let position = find_first_frame_position::<Header, _>(cursor)?;
        let Some(position) = position else {
            return Ok(None);
        };
        let scan = scan_frames_at::<Header, _>(cursor, position)?;
        let Some(mut scan) = scan else {
            return Ok(None);
        };

        let mut reader = Reader {
            frame_header: scan.header,
            first_audio_frame_position: scan.position,
            ..Reader::default()
        };
        reader.stream_info = scan.header.read_stream_info(cursor, scan.position)?;

        // A frame describing the stream carries no audio, so it counts towards neither the timeline nor
        // the bitrate the remaining frames establish.
        if reader.stream_info.is_some() {
            reader.first_audio_frame_position = reader
                .first_audio_frame_position
                .wrapping_add(usize::from(scan.header.frame_byte_size()));
            scan.frame_count = scan.frame_count.wrapping_sub(1);
            scan.sample_count = scan.sample_count.wrapping_sub(u64::from(scan.header.sample_count()));
            scan.byte_count = scan.byte_count.wrapping_sub(usize::from(scan.header.frame_byte_size()));
        }

        let sample_rate = scan.header.sample_rate();
        if let Some(stream_info) = &reader.stream_info
            && let Some(sample_count) = stream_info.sample_count
        {
            reader.duration = Duration::from_time_units(sample_count as i64, 1, sample_rate);
            return Ok(Some(reader));
        }

        reader.duration_is_estimated = true;
        if scan.byte_count == 0 {
            return Ok(Some(reader));
        }

        let mut audio_byte_count = scan.byte_count;
        if let Some(stream_byte_count) = cursor.size()
            && stream_byte_count > reader.first_audio_frame_position as u64
        {
            audio_byte_count = max(
                audio_byte_count,
                (stream_byte_count as usize).wrapping_sub(reader.first_audio_frame_position),
            );
        }

        // Prioritize the size indicated by the metadata, as that will exclude trailing garbage.
        if let Some(stream_info) = &reader.stream_info
            && let Some(declared_byte_count) = stream_info.byte_count
            && declared_byte_count > u32::from(scan.header.frame_byte_size())
        {
            audio_byte_count = max(
                scan.byte_count,
                declared_byte_count.wrapping_sub(u32::from(scan.header.frame_byte_size())) as usize,
            );
        }

        let estimated_sample_count = (audio_byte_count as u64)
            .wrapping_mul(scan.sample_count)
            .checked_div(scan.byte_count as u64)
            .unwrap();
        reader.duration = Duration::from_time_units(estimated_sample_count as i64, 1, sample_rate);
        Ok(Some(reader))
    }

    pub fn first_audio_frame_position(&self) -> usize {
        self.first_audio_frame_position
    }

    pub fn frame_header(&self) -> &Header {
        &self.frame_header
    }

    pub fn stream_info(&self) -> Option<&StreamInfo> {
        self.stream_info.as_ref()
    }

    pub fn timing(&self) -> AudioTiming {
        self.stream_info
            .map_or_else(|| self.frame_header.default_timing(), |info| info.timing)
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn duration_is_estimated(&self) -> bool {
        self.duration_is_estimated
    }

    // The audio bytes a declared duration describes, which end before any tags or appended streams.
    pub fn declared_audio_byte_count(&self) -> Option<usize> {
        if self.duration_is_estimated {
            return None;
        }
        let declared_byte_count = self.stream_info?.byte_count?;
        if declared_byte_count <= u32::from(self.frame_header.frame_byte_size()) {
            return None;
        }
        Some(declared_byte_count.wrapping_sub(u32::from(self.frame_header.frame_byte_size())) as usize)
    }
}

#[cfg(test)]
mod tests;
