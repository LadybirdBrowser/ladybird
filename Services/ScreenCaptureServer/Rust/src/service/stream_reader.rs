/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{HeldFrame, Service, State};
use libipc_rust::ChannelEnd;
use libmedia_rust::ipc_types::picture_feed_server;
use libmedia_rust::picture_feed::feed_writer::PictureFeedWriter;
use std::sync::Arc;

pub(super) struct StreamReader {
    // Tells a dispatch that was asked for by a reader that has been replaced since from one asked for by this one.
    id: u64,
    // Each loan keeps the frame's admission, so the stream's next frame waits while the reader copies this one.
    pub(super) writer: PictureFeedWriter<Arc<HeldFrame>>,
}

impl StreamReader {
    // Returns false once the reader can be told nothing more.
    pub(super) fn lend(&mut self, frame: &Arc<HeldFrame>) -> bool {
        let buffer = &frame.buffer;
        self.writer
            .lend(
                buffer.buffer_set(),
                buffer.index_in_buffer_set(),
                frame.captured_at,
                frame.clone(),
            )
            .is_ok()
    }
}

impl Service {
    // The stream's latest frame goes to the reader at once, and the reader it replaces is let go of with its loans.
    pub(super) fn attach_stream_reader(
        &self,
        stream_id: u64,
        reader: ChannelEnd<{ picture_feed_server::ENDPOINT_MAGIC }>,
    ) {
        let transport = match reader.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::warnln!("ScreenCaptureServer: Could not connect the reader of a stream: {error}");
                return;
            }
        };
        let mut state = self.state.borrow_mut();
        let State {
            streams,
            next_stream_reader_id,
            ..
        } = &mut *state;
        let Some(stream) = streams.get_mut(&stream_id) else {
            return;
        };
        let reader_id = *next_stream_reader_id;
        *next_stream_reader_id = reader_id.wrapping_add(1);
        let dispatching_service = self.weak_self.clone();
        let writer = PictureFeedWriter::connect(transport, move || {
            dispatching_service.post(move |service| service.dispatch_stream_reader(stream_id, reader_id));
        });
        let mut reader = StreamReader { id: reader_id, writer };
        let replaced_reader = stream.reader.take();
        let reader_is_open = stream
            .latest_frame
            .as_ref()
            .is_none_or(|latest_frame| reader.lend(latest_frame));
        if reader_is_open {
            stream.reader = Some(reader);
        }
        drop(state);
        drop(replaced_reader);
    }

    // The frames that the reader gives back, and a reader that is gone, are let go of once the state is.
    fn dispatch_stream_reader(&self, stream_id: u64, reader_id: u64) {
        let mut state = self.state.borrow_mut();
        let Some(stream) = state.streams.get_mut(&stream_id) else {
            return;
        };
        let Some(reader) = stream.reader.as_mut().filter(|reader| reader.id == reader_id) else {
            return;
        };
        let replies = reader.writer.dispatch_arrived();
        let gone_reader = if replies.reader_is_gone {
            stream.reader.take()
        } else {
            None
        };
        drop(state);
        drop(replies);
        drop(gone_reader);
    }
}
