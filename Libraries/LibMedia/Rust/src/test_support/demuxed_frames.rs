/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks of the frames that a demuxer reads, which the tests of every container share.

use super::streams::TransientlyAbortingStream;
use crate::coded_frame::CodedFrame;
use crate::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackReader};
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::{MediaStream, ReadBlocked};
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn track_of_type(demuxer: &dyn Demuxer, r#type: TrackType) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(r#type).unwrap().unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

pub fn audio_track(demuxer: &dyn Demuxer) -> (Track, Box<dyn DemuxerTrackReader>) {
    track_of_type(demuxer, TrackType::Audio)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameIdentity {
    pub timestamp: Duration,
    pub byte_count: usize,
}

impl FrameIdentity {
    fn of(frame: &CodedFrame) -> Self {
        Self {
            timestamp: frame.presentation_timestamp(),
            byte_count: frame.data().len(),
        }
    }
}

// Reads until the reader fails, which must be with an error of the category.
fn read_frames_until(reader: &mut dyn DemuxerTrackReader, category: DecoderErrorCategory) -> Vec<FrameIdentity> {
    let mut frames = Vec::new();
    loop {
        match reader.get_next_sample_for_track() {
            Ok(frame) => frames.push(FrameIdentity::of(&frame)),
            Err(error) => {
                assert_eq!(error.category(), category);
                return frames;
            }
        }
    }
}

pub fn read_every_frame(reader: &mut dyn DemuxerTrackReader) -> Vec<FrameIdentity> {
    read_frames_until(reader, DecoderErrorCategory::EndOfStream)
}

type CreateDemuxer = fn(&Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>>;

pub fn read_every_audio_frame(create_demuxer: CreateDemuxer, data: &[u8]) -> Vec<FrameIdentity> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(data);
    let demuxer = create_demuxer(&stream).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);
    read_every_frame(&mut *reader)
}

// An abort that is reset before the reading thread looks at it still has to leave the frame it cut short to be read.
pub fn expect_a_transient_abort_to_resume_with_its_frame(
    create_demuxer: CreateDemuxer,
    data: &[u8],
    aborted_read_position: usize,
) {
    let stream = TransientlyAbortingStream::create(data.to_vec(), aborted_read_position, 0);
    let demuxer = create_demuxer(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    let mut actual_frames = read_frames_until(&mut *reader, DecoderErrorCategory::Aborted);
    assert!(stream.has_aborted_a_read());
    actual_frames.extend(read_every_frame(&mut *reader));
    assert_eq!(actual_frames, read_every_audio_frame(create_demuxer, data));
}

// An aborted read is retried by the next call, which delivers the frame the aborted read was after, so a pass
// interrupted anywhere delivers the same frames as one that was not. The read that blocks is the one that needs more
// than the initial bytes. A tail of the data can be there from the start as well, for a container that looks for its
// duration there.
pub fn expect_an_aborted_read_to_resume_with_its_frame(
    create_demuxer: CreateDemuxer,
    data: &[u8],
    initial_byte_count: usize,
    tail_byte_count: Option<usize>,
) {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(data.len() as u64);
    stream.add_chunk_at(0, &data[..initial_byte_count]);
    if let Some(tail_byte_count) = tail_byte_count {
        let tail_start = data.len() - tail_byte_count;
        stream.add_chunk_at(tail_start as u64, &data[tail_start..]);
    }

    let demuxer = create_demuxer(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);
    let control = reader.control();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let read_was_aborted = Arc::new(AtomicBool::new(false));
    {
        let read_blocked = read_blocked.clone();
        control.set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
            read_blocked.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
        })));
    }

    let reader_thread = {
        let read_was_aborted = read_was_aborted.clone();
        std::thread::spawn(move || {
            let mut actual_frames = read_frames_until(&mut *reader, DecoderErrorCategory::Aborted);
            // Like a producer, the reading thread allows reads again before it reads on.
            reader.control().reset_blocking_reads_aborted_for_track();
            read_was_aborted.store(true, Ordering::SeqCst);
            actual_frames.extend(read_every_frame(&mut *reader));
            actual_frames
        })
    };

    while !read_blocked.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }
    control.set_blocking_reads_aborted_for_track();
    while !read_was_aborted.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }

    stream.add_chunk_at(initial_byte_count as u64, &data[initial_byte_count..]);
    stream.close();
    let actual_frames = reader_thread.join().unwrap();

    assert_eq!(actual_frames, read_every_audio_frame(create_demuxer, data));
}

pub fn expect_a_seek_to_find_the_frame_holding_a_timestamp(demuxer: &dyn Demuxer, target: Duration) {
    let (_, mut reader) = audio_track(demuxer);
    let first_timestamp = reader.get_next_sample_for_track().unwrap().presentation_timestamp();
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );

    let frame = reader.get_next_sample_for_track().unwrap();
    assert!(frame.presentation_timestamp() <= target);
    assert!(frame.presentation_timestamp() + frame.duration() > target);

    // Seeking back to the start returns the first frame of the stream.
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    let first = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first.presentation_timestamp(), first_timestamp);
    assert_eq!(first.presented_start_timestamp(), Duration::zero());
}
