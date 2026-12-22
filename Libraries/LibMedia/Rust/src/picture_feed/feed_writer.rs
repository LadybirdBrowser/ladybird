/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The producing end of a picture feed, which lends frames to one reader. The reader is another process, so what it gets
// wrong is ignored rather than held against it.

use crate::ipc_types::picture_feed_client::messages::{FrameCaptured, StreamStarted};
use crate::ipc_types::picture_feed_server::messages::ReleaseFrame;
use crate::ipc_types::{picture_feed_client, picture_feed_server};
use crate::picture_feed::frame_storage::FrameBufferSet;
use ak::time::MonotonicTime;
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

type FeedConnection = Connection<picture_feed_server::Endpoint, picture_feed_client::Endpoint>;
type FeedDispatcherSlot = DispatcherSlot<picture_feed_server::Endpoint, picture_feed_client::Endpoint>;

// The reader can be told nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReaderIsGone;

// What the reader's messages gave back: the loans of the frames that it released, and all of them once it is gone.
pub struct ReaderReplies<Loan> {
    pub returned_loans: Vec<Loan>,
    pub reader_is_gone: bool,
}

pub struct PictureFeedWriter<Loan> {
    connection: Arc<FeedConnection>,
    dispatcher: FeedDispatcherSlot,
    // Weak, so that no set made later can have its address.
    announced_buffer_set: Weak<FrameBufferSet>,
    // Frame ids are never used twice, so that the reader can name each loan.
    last_frame_id: u64,
    loans: HashMap<u64, Loan>,
    reader_is_gone: bool,
}

#[derive(Default)]
struct ReaderMessages {
    released_frame_ids: Vec<u64>,
    reader_is_gone: bool,
}

impl picture_feed_server::Handler for ReaderMessages {
    fn release_frame(&mut self, message: ReleaseFrame) -> Result<(), Misbehavior> {
        self.released_frame_ids.push(message.frame_id);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.reader_is_gone = true;
    }
}

impl<Loan> PictureFeedWriter<Loan> {
    // request_dispatch must get dispatch_arrived() called on the writer's thread, as DispatcherSlot::connect() says.
    pub fn connect(transport: Transport, request_dispatch: impl Fn() + Send + Sync + 'static) -> Self {
        let (connection, dispatcher) = FeedDispatcherSlot::connect(transport, request_dispatch);
        Self {
            connection,
            dispatcher,
            announced_buffer_set: Weak::new(),
            last_frame_id: 0,
            loans: HashMap::new(),
            reader_is_gone: false,
        }
    }

    // Tells the reader of the buffers of the set, unless it was told of them last, and says whether it knows them. A set
    // whose buffers cannot be shared is left unannounced, and is tried again with its next frame.
    pub fn announce(&mut self, buffer_set: &Arc<FrameBufferSet>) -> Result<bool, ReaderIsGone> {
        if self.reader_is_gone {
            return Err(ReaderIsGone);
        }
        if std::ptr::eq(self.announced_buffer_set.as_ptr(), Arc::as_ptr(buffer_set)) {
            return Ok(true);
        }
        let buffers = match buffer_set.duplicate_buffers() {
            Ok(buffers) => buffers,
            Err(error) => {
                ak::warnln!("Could not share the buffers of a picture feed: {error}");
                return Ok(false);
            }
        };
        let (format, size) = (buffer_set.format(), buffer_set.size());
        self.connection
            .post(StreamStarted {
                width: size.width(),
                height: size.height(),
                layout: format.layout,
                color: format.color,
                pitch: format.layout.pitch(size),
                buffers,
            })
            .map_err(|_| ReaderIsGone)?;
        self.announced_buffer_set = Arc::downgrade(buffer_set);
        Ok(true)
    }

    // Lends the reader the frame in the buffer of the set, which the loan keeps until the reader releases it or goes.
    // A frame whose set cannot be announced is not lent, and its loan is dropped.
    pub fn lend(
        &mut self,
        buffer_set: &Arc<FrameBufferSet>,
        buffer_index: usize,
        captured_at: MonotonicTime,
        loan: Loan,
    ) -> Result<(), ReaderIsGone> {
        if !self.announce(buffer_set)? {
            return Ok(());
        }
        let Ok(buffer_index) = u32::try_from(buffer_index) else {
            return Ok(());
        };
        let frame_id = self.last_frame_id.wrapping_add(1);
        self.last_frame_id = frame_id;
        self.connection
            .post(FrameCaptured {
                frame_id,
                buffer_index,
                captured_at,
            })
            .map_err(|_| ReaderIsGone)?;
        self.loans.insert(frame_id, loan);
        Ok(())
    }

    // A release of a frame that was not lent, or was released already, is ignored.
    pub fn dispatch_arrived(&mut self) -> ReaderReplies<Loan> {
        let mut messages = ReaderMessages::default();
        self.dispatcher.dispatch_arrived(&mut messages);
        let mut returned_loans: Vec<Loan> = messages
            .released_frame_ids
            .iter()
            .filter_map(|frame_id| self.loans.remove(frame_id))
            .collect();
        if messages.reader_is_gone {
            self.reader_is_gone = true;
            returned_loans.extend(self.loans.drain().map(|(_, loan)| loan));
        }
        ReaderReplies {
            returned_loans,
            reader_is_gone: messages.reader_is_gone,
        }
    }

    pub fn loan_count(&self) -> usize {
        self.loans.len()
    }

    pub fn flush(&self) {
        self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Size;
    use crate::picture_feed::frame_storage::{FrameBuffer, FrameStorage};
    use crate::picture_feed::i420_planes::tight_i420_layout;
    use crate::picture_feed::picture_format::{PictureColor, PictureFormat, PictureLayout};
    use crate::test_support::TimeLimit;
    use crate::test_support::picture_feed::PictureFeedReader;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Feed {
        writer: PictureFeedWriter<FrameBuffer>,
        dispatch_requests: Arc<AtomicUsize>,
        reader: PictureFeedReader,
        storage: FrameStorage,
    }

    impl Feed {
        fn new(format: PictureFormat) -> Self {
            let (transport, reader_handle) = Transport::create_paired().unwrap();
            let dispatch_requests = Arc::new(AtomicUsize::new(0));
            let requests = dispatch_requests.clone();
            Self {
                writer: PictureFeedWriter::connect(transport, move || {
                    requests.fetch_add(1, Ordering::SeqCst);
                }),
                dispatch_requests,
                reader: PictureFeedReader::new(Transport::from_handle(reader_handle).unwrap()),
                storage: FrameStorage::new(format, 3),
            }
        }

        fn lend_frame_of(&mut self, size: Size<u32>, sample: u8, captured_at: i64) -> Result<(), ReaderIsGone> {
            let mut buffer = self.storage.take(size).unwrap();
            buffer.bytes_mut().fill(sample);
            let set = buffer.buffer_set().clone();
            let index = buffer.index_in_buffer_set();
            self.writer
                .lend(&set, index, MonotonicTime::from_nanoseconds(captured_at), buffer)
        }

        fn read_arrived(&mut self) {
            self.writer.flush();
            self.reader.read_arrived();
        }

        // Waits until the writer was asked to dispatch what the reader sent, and dispatches it.
        fn dispatch_replies(&mut self) -> ReaderReplies<FrameBuffer> {
            let time_limit = TimeLimit::start();
            while self.dispatch_requests.swap(0, Ordering::SeqCst) == 0 {
                assert!(!time_limit.has_passed(), "The writer was never asked to dispatch");
                std::thread::yield_now();
            }
            self.writer.dispatch_arrived()
        }
    }

    #[test]
    fn a_set_is_announced_with_its_first_frame_and_after_each_change() {
        let mut feed = Feed::new(PictureFormat::SRGB_I420);
        feed.lend_frame_of(Size::new(4, 2), 10, 1).unwrap();
        feed.lend_frame_of(Size::new(4, 2), 11, 2).unwrap();
        feed.read_arrived();
        assert_eq!(feed.reader.starts.len(), 1);
        let start = &feed.reader.starts[0];
        let srgb_i420 = (PictureLayout::I420, PictureColor::Srgb, 0);
        assert_eq!((start.layout, start.color, start.pitch), srgb_i420);
        assert_eq!(feed.reader.buffers.len(), 3);
        assert_eq!(
            feed.reader.buffers[0].len(),
            tight_i420_layout(Size::new(4, 2)).unwrap().byte_count
        );
        let frame_ids: Vec<u64> = feed.reader.frames.iter().map(|frame| frame.frame_id).collect();
        assert_eq!(frame_ids, [1, 2]);
        assert_eq!(feed.reader.first_sample(&feed.reader.frames[1]), 11);
        assert_eq!(feed.reader.frames[1].captured_at, MonotonicTime::from_nanoseconds(2));

        // A frame of another size is in a new set, which the reader hears of first. Frame ids go on.
        feed.lend_frame_of(Size::new(2, 2), 12, 3).unwrap();
        feed.read_arrived();
        assert_eq!(feed.reader.starts.len(), 2);
        let start = &feed.reader.starts[1];
        assert_eq!((start.layout, start.color, start.pitch), srgb_i420);
        assert_eq!(feed.reader.buffers[0].len(), 6);
        assert_eq!(feed.reader.frames[2].frame_id, 3);
        assert_eq!(feed.reader.first_sample(&feed.reader.frames[2]), 12);
    }

    #[test]
    fn a_set_of_bgra_frames_is_announced_with_its_pitch() {
        let mut feed = Feed::new(PictureFormat::SRGB_BGRA);
        feed.lend_frame_of(Size::new(4, 2), 10, 1).unwrap();
        feed.lend_frame_of(Size::new(3, 1), 11, 2).unwrap();
        feed.read_arrived();
        let starts: Vec<(PictureLayout, PictureColor, u32)> = feed
            .reader
            .starts
            .iter()
            .map(|start| (start.layout, start.color, start.pitch))
            .collect();
        assert_eq!(
            starts,
            [16, 12].map(|pitch| (PictureLayout::Bgra, PictureColor::Srgb, pitch))
        );
        assert_eq!(feed.reader.buffers[0].len(), 12);
        assert_eq!(feed.reader.first_sample(&feed.reader.frames[1]), 11);
    }

    #[test]
    fn a_set_announced_ahead_of_its_frames_is_announced_once() {
        let mut feed = Feed::new(PictureFormat::CAMERA_I420);
        let set = feed.storage.buffer_set_for(Size::new(4, 2)).unwrap();
        assert!(feed.writer.announce(&set).unwrap());
        feed.read_arrived();
        assert_eq!(feed.reader.starts.len(), 1);
        let start = &feed.reader.starts[0];
        assert_eq!(
            (start.layout, start.color, start.pitch),
            (PictureLayout::I420, PictureColor::Unspecified, 0)
        );
        assert!(feed.reader.frames.is_empty());

        feed.lend_frame_of(Size::new(4, 2), 1, 1).unwrap();
        assert!(feed.writer.announce(&set).unwrap());
        feed.read_arrived();
        assert_eq!(feed.reader.starts.len(), 1);
        assert_eq!(feed.reader.frames.len(), 1);
    }

    #[test]
    fn a_release_gives_back_the_loan_of_that_frame_alone() {
        let mut feed = Feed::new(PictureFormat::CAMERA_I420);
        for sample in 1..=3 {
            feed.lend_frame_of(Size::new(4, 2), sample, i64::from(sample)).unwrap();
        }
        assert!(feed.storage.take(Size::new(4, 2)).is_none());
        feed.read_arrived();

        let released_index = feed.reader.frames[1].buffer_index as usize;
        feed.reader.release(2);
        // Frames that were not lent, or were released already, are ignored.
        feed.reader.release(2);
        feed.reader.release(99);
        let replies = feed.dispatch_replies();
        assert!(!replies.reader_is_gone);
        assert_eq!(replies.returned_loans.len(), 1);
        assert_eq!(replies.returned_loans[0].index_in_buffer_set(), released_index);
        drop(replies);
        assert_eq!(feed.storage.frames_out(), 2);
        assert_eq!(
            feed.storage.take(Size::new(4, 2)).unwrap().index_in_buffer_set(),
            released_index
        );
    }

    #[test]
    fn a_reader_that_goes_gives_back_every_loan() {
        let mut feed = Feed::new(PictureFormat::CAMERA_I420);
        feed.lend_frame_of(Size::new(4, 2), 1, 1).unwrap();
        feed.lend_frame_of(Size::new(4, 2), 2, 2).unwrap();
        feed.read_arrived();
        feed.reader.release(1);
        feed.reader.transport.close();

        let mut returned_loan_count = 0;
        loop {
            let replies = feed.dispatch_replies();
            returned_loan_count += replies.returned_loans.len();
            if replies.reader_is_gone {
                break;
            }
        }
        assert_eq!(returned_loan_count, 2);
        assert_eq!(feed.storage.frames_out(), 0);
        assert_eq!(feed.lend_frame_of(Size::new(4, 2), 3, 3), Err(ReaderIsGone));
        assert_eq!(feed.storage.frames_out(), 0);
    }
}
