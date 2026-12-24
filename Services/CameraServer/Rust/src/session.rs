/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::input::{CaptureFailure, FrameInput};
use crate::owner_loop_weak::OwnerLoopWeak;
use ak::time::MonotonicTime;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::transport::Transport;
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::feed_writer::{I420Format, PictureFeedWriter};
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameBufferSet};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

// What a stream asks of its camera, where 0 asks for nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamRequest {
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
}

impl StreamRequest {
    pub fn size(&self) -> Size<u32> {
        Size::new(self.width, self.height)
    }
}

// Hears from a session on the loop of its owner, until the owner closes it.
pub trait SessionClient {
    fn ready(&self, picture_size: Size<u32>, frame_rate: u32);
    fn ended(&self, failure: CaptureFailure);
}

struct Reader {
    generation: u64,
    writer: PictureFeedWriter<FrameBuffer>,
}

#[derive(Default)]
struct SessionState {
    // None once the owner has closed the session.
    client: Option<Rc<dyn SessionClient>>,
    // Once the session is ready, the buffers that each reader maps.
    buffer_set: Option<Arc<FrameBufferSet>>,
    reader: Option<Reader>,
    last_reader_generation: u64,
}

// A camera stream on the loop of its owner, which lends the stream's frames to the reader attached last.
pub struct CaptureSession {
    input: Arc<FrameInput>,
    this: OwnerLoopWeak<CaptureSession>,
    state: RefCell<SessionState>,
}

impl CaptureSession {
    // The event loop must be the current thread's.
    pub fn create(event_loop: EventLoopHandle, request: StreamRequest, client: Rc<dyn SessionClient>) -> Rc<Self> {
        Rc::new_cyclic(|this| {
            let this = OwnerLoopWeak::new(event_loop, this.clone());
            Self {
                input: Arc::new(FrameInput::new(request, this.clone())),
                this,
                state: RefCell::new(SessionState {
                    client: Some(client),
                    ..SessionState::default()
                }),
            }
        })
    }

    pub fn input(&self) -> Arc<FrameInput> {
        self.input.clone()
    }

    // Lets go of the reader before, with its loans. A reader of a session that is not ready yet is let go of too.
    pub fn attach_reader(&self, transport: Transport) {
        let mut state = self.state.borrow_mut();
        let Some(buffer_set) = state.buffer_set.clone() else {
            return;
        };
        state.last_reader_generation = state.last_reader_generation.wrapping_add(1);
        let generation = state.last_reader_generation;
        let this = self.this.clone();
        let mut writer = PictureFeedWriter::connect(transport, I420Format::Camera, move || {
            this.post(move |session| session.dispatch_reader(generation));
        });
        let replaced_reader = state.reader.take();
        let is_attached = writer.announce(&buffer_set).is_ok();
        if is_attached {
            state.reader = Some(Reader { generation, writer });
        }
        drop(state);
        self.input.reader_changed(is_attached.then_some(generation));
        drop(replaced_reader);
    }

    // Lets go of the reader, with its loans.
    pub fn detach_reader(&self) {
        let reader = self.state.borrow_mut().reader.take();
        if reader.is_some() {
            self.input.reader_changed(None);
        }
        drop(reader);
    }

    // Nothing that was on its way to the owner reaches it after this, and a second close does nothing.
    pub fn close(&self) {
        let mut state = self.state.borrow_mut();
        let Some(client) = state.client.take() else {
            return;
        };
        state.buffer_set = None;
        let reader = state.reader.take();
        drop(state);
        self.input.close();
        drop(reader);
        drop(client);
    }

    pub(crate) fn input_is_ready(&self, picture_size: Size<u32>, frame_rate: u32, buffer_set: Arc<FrameBufferSet>) {
        let mut state = self.state.borrow_mut();
        // The client may close the session from inside the call.
        let Some(client) = state.client.clone() else {
            return;
        };
        state.buffer_set = Some(buffer_set);
        drop(state);
        client.ready(picture_size, frame_rate);
    }

    pub(crate) fn input_ended(&self, failure: CaptureFailure) {
        let client = self.state.borrow().client.clone();
        if let Some(client) = client {
            client.ended(failure);
        }
    }

    // A frame made for a reader that has been replaced since, or let go of, gives its buffer back.
    pub(crate) fn frame_converted(&self, reader_generation: u64, buffer: FrameBuffer, captured_at: MonotonicTime) {
        let mut state = self.state.borrow_mut();
        let Some(reader) = state
            .reader
            .as_mut()
            .filter(|reader| reader.generation == reader_generation)
        else {
            return;
        };
        let buffer_set = buffer.buffer_set().clone();
        let buffer_index = buffer.index_in_buffer_set();
        let reader_is_gone = reader
            .writer
            .lend(&buffer_set, buffer_index, captured_at, buffer)
            .is_err();
        drop(state);
        if reader_is_gone {
            self.detach_reader();
        }
    }

    // The frames that a reader releases, and all of its frames once it is gone, go back to the stream's buffers.
    fn dispatch_reader(&self, generation: u64) {
        let mut state = self.state.borrow_mut();
        let Some(reader) = state.reader.as_mut().filter(|reader| reader.generation == generation) else {
            return;
        };
        let replies = reader.writer.dispatch_arrived();
        drop(state);
        if replies.reader_is_gone {
            self.detach_reader();
        }
    }

    #[cfg(test)]
    pub(crate) fn flush_reader(&self) {
        if let Some(reader) = &self.state.borrow().reader {
            reader.writer.flush();
        }
    }
}

#[cfg(test)]
mod tests;
