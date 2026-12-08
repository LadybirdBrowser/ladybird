/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::id3;
use crate::containers::mp3::frame_header::FrameHeader;
use crate::containers::mp3::stream_info::StreamInfo;
use crate::decoder_error::{DecoderErrorOr, is_stream_control_flow};
use crate::media_stream::MediaStreamCursor;
use ak::time::Duration;
use std::cmp::{max, min};
use std::ops::DerefMut;

const SYNC_SCAN_CHUNK_SIZE: usize = 4096;
const BITRATE_SCAN_BYTE_COUNT: usize = 4096;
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

fn read_exact<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
    buffer: &mut [u8],
) -> DecoderErrorOr<bool> {
    Ok(read_available(cursor, position, buffer)? == buffer.len())
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub position: usize,
    pub header: FrameHeader,
}

#[derive(Debug)]
pub struct FrameWithData {
    pub header: FrameHeader,
    pub data: Box<[u8]>,
}

// Whether to scan forward for a sync code upon finding an invalid frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Resynchronize {
    No,
    Yes,
}

pub struct FrameIterator<Cursor: DerefMut<Target: MediaStreamCursor>> {
    cursor: Cursor,
    position: usize,
    resynchronize: Resynchronize,
}

impl<Cursor: DerefMut<Target: MediaStreamCursor>> FrameIterator<Cursor> {
    pub fn new(cursor: Cursor, position: usize, resynchronize: Resynchronize) -> Self {
        Self {
            cursor,
            position,
            resynchronize,
        }
    }

    fn read_frame(&mut self) -> DecoderErrorOr<Option<Frame>> {
        let mut frame_header_data = [0u8; FrameHeader::SIZE];
        if !read_exact(&mut *self.cursor, self.position, &mut frame_header_data)? {
            return Ok(None);
        }

        let header = FrameHeader::parse(&frame_header_data);
        let Some(header) = header else {
            return Ok(None);
        };

        let frame = Frame {
            position: self.position,
            header,
        };
        self.position = self.position.wrapping_add(usize::from(header.frame_byte_size));
        Ok(Some(frame))
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> DecoderErrorOr<Option<Frame>> {
        let frame = self.read_frame()?;
        if frame.is_some() || self.resynchronize == Resynchronize::No {
            return Ok(frame);
        }

        let boundary =
            Reader::find_frame_boundary_at_or_after(&mut *self.cursor, self.position.wrapping_add(1), usize::MAX)?;
        let Some(boundary) = boundary else {
            return Ok(None);
        };

        self.position = boundary;
        self.read_frame()
    }

    fn read_frame_data(&mut self, frame: &Frame) -> DecoderErrorOr<Box<[u8]>> {
        self.cursor.seek_to_position(frame.position)?;
        self.cursor.read_bytes(usize::from(frame.header.frame_byte_size))
    }

    // Moves past the frame only once its data has been read, so an interrupted read can be retried.
    pub fn read_next_frame(&mut self) -> DecoderErrorOr<Option<FrameWithData>> {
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
struct FrameScan {
    position: usize,
    header: FrameHeader,
    frame_count: usize,
    sample_count: u64,
    byte_count: usize,
}

fn scan_frames_at<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
) -> DecoderErrorOr<Option<FrameScan>> {
    let mut iterator = FrameIterator::new(cursor, position, Resynchronize::No);

    let mut scan = FrameScan::default();
    while scan.frame_count < FRAME_COUNT_RULING_OUT_A_FALSE_SYNC_CODE || scan.byte_count < BITRATE_SCAN_BYTE_COUNT {
        let frame = iterator.next()?;
        let Some(frame) = frame else {
            break;
        };
        if scan.frame_count == 0 {
            scan.position = frame.position;
            scan.header = frame.header;
        }
        scan.frame_count = scan.frame_count.wrapping_add(1);
        scan.sample_count = scan.sample_count.wrapping_add(u64::from(frame.header.sample_count));
        scan.byte_count = scan.byte_count.wrapping_add(usize::from(frame.header.frame_byte_size));
    }

    if scan.frame_count == 0 {
        return Ok(None);
    }
    Ok(Some(scan))
}

// Bitrate and padding differ from one frame to the next, and so does the mode extension of a joint
// stereo stream, but the rest of what a header describes holds for all the frames of a stream.
fn headers_describe_the_same_stream(first: &FrameHeader, second: &FrameHeader) -> bool {
    first.version == second.version
        && first.layer == second.layer
        && first.sample_rate == second.sample_rate
        && first.channel_count == second.channel_count
}

fn begins_a_frame<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor, position: usize) -> DecoderErrorOr<bool> {
    Ok(FrameIterator::new(cursor, position, Resynchronize::No)
        .next()?
        .is_some())
}

fn begins_a_frame_sequence<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    position: usize,
) -> DecoderErrorOr<bool> {
    let mut iterator = FrameIterator::new(cursor, position, Resynchronize::No);

    let mut previous_header: Option<FrameHeader> = None;
    for _ in 0..FRAME_COUNT_RULING_OUT_A_FALSE_SYNC_CODE {
        let frame = iterator.next()?;
        let Some(frame) = frame else {
            return Ok(false);
        };
        if let Some(previous_header) = &previous_header
            && !headers_describe_the_same_stream(previous_header, &frame.header)
        {
            return Ok(false);
        }
        previous_header = Some(frame.header);
    }
    Ok(true)
}

fn has_sync_code_at(bytes: &[u8], index: usize) -> bool {
    if index.wrapping_add(2) > bytes.len() {
        return false;
    }
    FrameHeader::has_sync_code((u16::from(bytes[index]) << 8) | u16::from(bytes[index.wrapping_add(1)]))
}

// A stream carries its frames from where its identification tags end, but one that was cut can have
// junk in between, so the frames are searched for when they do not begin there.
fn find_first_frame_position<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor) -> DecoderErrorOr<Option<usize>> {
    let position = skip_identification_tags(cursor)?;
    if begins_a_frame(cursor, position)? {
        return Ok(Some(position));
    }
    Reader::find_frame_boundary_at_or_after(
        cursor,
        position,
        position.wrapping_add(Reader::MAXIMUM_SYNC_SEARCH_BYTE_COUNT),
    )
}

fn scan_first_frames<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor) -> DecoderErrorOr<Option<FrameScan>> {
    let position = find_first_frame_position(cursor)?;
    let Some(position) = position else {
        return Ok(None);
    };
    scan_frames_at(cursor, position)
}

fn read_stream_info<Cursor: MediaStreamCursor + ?Sized>(
    cursor: &mut Cursor,
    scan: &FrameScan,
) -> DecoderErrorOr<Option<StreamInfo>> {
    let mut frame = vec![0u8; usize::from(scan.header.frame_byte_size)];
    if !read_exact(cursor, scan.position, &mut frame)? {
        return Ok(None);
    }
    Ok(StreamInfo::parse(&frame, &scan.header))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Reader {
    first_audio_frame_position: usize,
    frame_header: FrameHeader,
    stream_info: Option<StreamInfo>,
    duration: Duration,
    duration_is_estimated: bool,
}

impl Reader {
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
        while scan_position.wrapping_add(FrameHeader::SIZE) <= upper_bound {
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
                if has_sync_code_at(chunk, index) && begins_a_frame_sequence(cursor, scan_position.wrapping_add(index))?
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
            let mut chunk_start = if chunk_end > SYNC_SCAN_CHUNK_SIZE {
                chunk_end.wrapping_sub(SYNC_SCAN_CHUNK_SIZE)
            } else {
                0
            };
            chunk_start = max(chunk_start, lower_bound);

            let chunk = &mut buffer[..chunk_end.wrapping_sub(chunk_start)];
            if !read_exact(cursor, chunk_start, chunk)? {
                return Ok(None);
            }
            let chunk = &*chunk;

            for index in (0..chunk.len()).rev() {
                if !has_sync_code_at(chunk, index) {
                    continue;
                }
                let candidate = chunk_start.wrapping_add(index);
                if candidate > target_byte {
                    continue;
                }
                if begins_a_frame_sequence(cursor, candidate)? {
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
    pub fn from_stream<Cursor: MediaStreamCursor + ?Sized>(cursor: &mut Cursor) -> DecoderErrorOr<Option<Reader>> {
        let scan = scan_first_frames(cursor)?;
        let Some(mut scan) = scan else {
            return Ok(None);
        };

        let mut reader = Reader {
            frame_header: scan.header,
            first_audio_frame_position: scan.position,
            ..Reader::default()
        };
        reader.stream_info = read_stream_info(cursor, &scan)?;

        // A frame describing the stream carries no audio, so it counts towards neither the timeline nor
        // the bitrate the remaining frames establish.
        if reader.stream_info.is_some() {
            reader.first_audio_frame_position = reader
                .first_audio_frame_position
                .wrapping_add(usize::from(scan.header.frame_byte_size));
            scan.frame_count = scan.frame_count.wrapping_sub(1);
            scan.sample_count = scan.sample_count.wrapping_sub(u64::from(scan.header.sample_count));
            scan.byte_count = scan.byte_count.wrapping_sub(usize::from(scan.header.frame_byte_size));
        }

        let sample_rate = scan.header.sample_rate;
        if let Some(stream_info) = &reader.stream_info
            && let Some(sample_count) = stream_info.total_sample_count(&scan.header)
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
            && declared_byte_count > u32::from(scan.header.frame_byte_size)
        {
            audio_byte_count = max(
                scan.byte_count,
                declared_byte_count.wrapping_sub(u32::from(scan.header.frame_byte_size)) as usize,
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

    pub fn frame_header(&self) -> &FrameHeader {
        &self.frame_header
    }

    pub fn stream_info(&self) -> Option<&StreamInfo> {
        self.stream_info.as_ref()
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
        if declared_byte_count <= u32::from(self.frame_header.frame_byte_size) {
            return None;
        }
        Some(declared_byte_count.wrapping_sub(u32::from(self.frame_header.frame_byte_size)) as usize)
    }
}

#[cfg(test)]
mod tests;
