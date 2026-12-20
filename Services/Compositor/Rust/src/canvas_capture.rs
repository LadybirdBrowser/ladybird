/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::WebContentClientId;
use crate::raster_host::{RasterHost, SharedMemory};
use ak::time::MonotonicTime;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, duplicate_anonymous_buffer};
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libgfx_rust::IntSize;
use libipc_rust::transport::Transport;
use libipc_rust::{Connection, DispatcherSlot, Misbehavior, TransportHandle};
use libmedia_rust::ipc_types::picture_feed_client::{
    self,
    messages::{FrameCaptured, StreamStarted},
};
use libmedia_rust::ipc_types::picture_feed_server::{self, messages::ReleaseFrame};
use libmedia_rust::limits::video_frame_exceeds_limits;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const MAX_CAPTURES_PER_CLIENT: usize = 64;
const BUFFER_COUNT: usize = 3;
const BGRA: u8 = 1;

#[derive(Default)]
pub(crate) struct CanvasCaptures {
    clients: HashMap<WebContentClientId, HashMap<u64, Rc<RefCell<Capture>>>>,
}

impl CanvasCaptures {
    fn ensure(&mut self, client: WebContentClientId, id: u64) -> Option<&Rc<RefCell<Capture>>> {
        let captures = self.clients.entry(client).or_default();
        if captures.len() >= MAX_CAPTURES_PER_CLIENT {
            return captures.get(&id);
        }
        Some(captures.entry(id).or_default())
    }

    pub(crate) fn stop(&mut self, client: WebContentClientId, id: u64) {
        if let Some(captures) = self.clients.get_mut(&client) {
            captures.remove(&id);
        }
    }

    pub(crate) fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }

    pub(crate) fn attach(&mut self, client: WebContentClientId, id: u64, pictures: TransportHandle) {
        let Some(capture) = self.ensure(client, id) else {
            return;
        };
        let target = LoopBoundWeak::new(CoreEventLoop::current(), Rc::downgrade(capture));
        let mut capture = capture.borrow_mut();
        capture.reader = None;
        let Ok(transport) = Transport::from_handle(pictures.0) else {
            return;
        };
        let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
            target.post(|capture| {
                let mut capture = capture.borrow_mut();
                if let Some(reader) = &capture.reader {
                    reader.dispatcher.clone().dispatch_arrived(&mut *capture);
                }
            });
        });
        capture.reader = Some(Reader {
            connection,
            dispatcher: Rc::new(dispatcher),
            loans: [None; BUFFER_COUNT],
            sent_latest: false,
        });
        capture.start_reader();
        capture.send_latest();
    }

    pub(crate) fn capture(
        &mut self,
        client: WebContentClientId,
        id: u64,
        raster: &RasterHost,
        size: IntSize,
        captured_at: MonotonicTime,
        read_back: impl FnOnce(&SharedMemory) -> Option<IntSize>,
    ) {
        let Some(capture) = self.ensure(client, id) else {
            return;
        };
        let mut capture = capture.borrow_mut();
        if capture.buffers.as_ref().is_none_or(|buffers| buffers.size != size) {
            let Some(buffers) = Buffers::create(raster, size) else {
                return;
            };
            capture.buffers = Some(buffers);
            capture.start_reader();
        }
        let Capture { reader, buffers, .. } = &mut *capture;
        let buffers = buffers.as_mut().unwrap();
        // The reader is lent one buffer fewer than there are, so one is always free.
        let Some(index) = (0..BUFFER_COUNT)
            .filter(|&i| reader.as_ref().is_none_or(|reader| reader.loans[i].is_none()))
            .min_by_key(|&i| buffers.latest.is_some_and(|(latest, _)| i == latest))
        else {
            return;
        };
        if buffers.latest.is_some_and(|(latest, _)| index == latest) {
            buffers.latest = None;
        }
        // Only read while handling capture_canvas. The renderer checked origin-clean for the drawing before this
        // message, and the Compositor for a placeholder's frame. Later drawing may taint the canvas or need another
        // requestFrame().
        if read_back(&buffers.pixels[index].mapping) != Some(size) {
            return;
        }
        buffers.latest = Some((index, captured_at));
        if let Some(reader) = reader {
            reader.sent_latest = false;
        }
        capture.send_latest();
    }
}

struct Buffer {
    memory: AnonymousBuffer,
    mapping: SharedMemory,
}

struct Buffers {
    size: IntSize,
    pixels: Vec<Buffer>,
    latest: Option<(usize, MonotonicTime)>,
}

impl Buffers {
    fn create(raster: &RasterHost, size: IntSize) -> Option<Self> {
        if size.width <= 0 || size.height <= 0 || video_frame_exceeds_limits(size.width as u64, size.height as u64) {
            return None;
        }
        let byte_count = size.width as usize * size.height as usize * 4;
        let mut pixels = Vec::with_capacity(BUFFER_COUNT);
        for _ in 0..BUFFER_COUNT {
            let memory = AnonymousBuffer::create(byte_count).ok()?;
            let mapping = raster.map_shared_memory(duplicate_anonymous_buffer(&memory).ok()?)??;
            pixels.push(Buffer { memory, mapping });
        }
        Some(Self {
            size,
            pixels,
            latest: None,
        })
    }

    fn start_message(&self) -> std::io::Result<StreamStarted> {
        Ok(StreamStarted {
            width: self.size.width as u32,
            height: self.size.height as u32,
            format: BGRA,
            pitch: self.size.width as u32 * 4,
            buffers: self
                .pixels
                .iter()
                .map(|buffer| duplicate_anonymous_buffer(&buffer.memory))
                .collect::<std::io::Result<_>>()?,
        })
    }
}

struct Reader {
    connection: Arc<Connection<picture_feed_server::Endpoint, picture_feed_client::Endpoint>>,
    dispatcher: Rc<DispatcherSlot<picture_feed_server::Endpoint, picture_feed_client::Endpoint>>,
    loans: [Option<u64>; BUFFER_COUNT],
    sent_latest: bool,
}

#[derive(Default)]
struct Capture {
    buffers: Option<Buffers>,
    reader: Option<Reader>,
    last_frame_id: u64,
}

impl Capture {
    fn start_reader(&mut self) {
        let (Some(reader), Some(buffers)) = (&mut self.reader, &self.buffers) else {
            return;
        };
        reader.loans.fill(None);
        reader.sent_latest = false;
        if !buffers
            .start_message()
            .is_ok_and(|message| reader.connection.post(message).is_ok())
        {
            self.reader = None;
        }
    }

    fn send_latest(&mut self) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        let Some((index, captured_at)) = self.buffers.as_ref().and_then(|buffers| buffers.latest) else {
            return;
        };
        // Keep one buffer for the next readback, even if the reader never releases anything.
        if reader.sent_latest || reader.loans.iter().flatten().count() >= BUFFER_COUNT - 1 {
            return;
        }
        self.last_frame_id += 1;
        let frame_id = self.last_frame_id;
        if reader
            .connection
            .post(FrameCaptured {
                frame_id,
                buffer_index: index as u32,
                captured_at,
            })
            .is_err()
        {
            self.reader = None;
            return;
        }
        reader.loans[index] = Some(frame_id);
        reader.sent_latest = true;
    }
}

impl picture_feed_server::Handler for Capture {
    fn release_frame(&mut self, message: ReleaseFrame) -> Result<(), Misbehavior> {
        if let Some(reader) = &mut self.reader
            && let Some(loan) = reader.loans.iter_mut().find(|loan| **loan == Some(message.frame_id))
        {
            *loan = None;
            self.send_latest();
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.reader = None;
    }
}
