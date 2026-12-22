/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::WebContentClientId;
use crate::webgl::host::MappedMemory;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{CanvasId, ImageFrameResourceId};
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libgfx_rust::IntSize;
use libipc_rust::ChannelEnd;
use libmedia_rust::gfx::Size;
use libmedia_rust::ipc_types::picture_feed_server;
use libmedia_rust::picture_feed::feed_writer::PictureFeedWriter;
use libmedia_rust::picture_feed::frame_pacing::FramePacer;
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const MAX_CAPTURES_PER_CLIENT: usize = 64;
const BUFFER_COUNT: usize = 3;
// Keep one buffer for the next readback, even if the reader never releases anything.
const MAX_FRAMES_LENT: usize = BUFFER_COUNT - 1;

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

    pub(crate) fn attach(
        &mut self,
        client: WebContentClientId,
        id: u64,
        pictures: ChannelEnd<{ picture_feed_server::ENDPOINT_MAGIC }>,
    ) {
        let Some(capture) = self.ensure(client, id) else {
            return;
        };
        let target = LoopBoundWeak::new(CoreEventLoop::current(), Rc::downgrade(capture));
        let mut capture = capture.borrow_mut();
        capture.reader = None;
        let Ok(transport) = pictures.into_transport() else {
            return;
        };
        capture.reader = Some(Reader {
            writer: PictureFeedWriter::connect(transport, move || {
                target.post(|capture| capture.borrow_mut().dispatch_reader());
            }),
            was_lent_latest_frame: false,
        });
    }

    pub(crate) fn send_latest(&mut self, client: WebContentClientId, id: u64) {
        if let Some(capture) = self.clients.get(&client).and_then(|captures| captures.get(&id)) {
            capture.borrow_mut().lend_latest_frame();
        }
    }

    /// Takes in the frame that a canvas shows, and each that is committed to it later if it is a placeholder, to be
    /// captured at the rate once a reader is attached. A frame that the page requested is captured either way.
    pub(crate) fn add_frame(
        &mut self,
        client: WebContentClientId,
        id: u64,
        frame: CanvasFrame,
        maximum_frame_rate: f64,
        now: MonotonicTime,
    ) {
        let Some(capture) = self.ensure(client, id) else {
            return;
        };
        let mut capture = capture.borrow_mut();
        // NB: A maximum of 0 leaves every capture to requestFrame().
        capture.followed_content = (maximum_frame_rate > 0.0).then_some(frame.content);
        capture.frame_interval = Duration::from_seconds_f64(maximum_frame_rate.max(0.0).recip());
        capture.add_frame(frame, now);
    }

    pub(crate) fn placeholder_was_committed(
        &mut self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        now: MonotonicTime,
    ) {
        let content = CapturedContent::Canvas(canvas_id);
        let frame = CanvasFrame {
            content,
            drawing_count: None,
            is_requested: false,
        };
        for capture in self.clients.get(&client).into_iter().flat_map(HashMap::values) {
            let mut capture = capture.borrow_mut();
            if capture.followed_content == Some(content) {
                capture.add_frame(frame, now);
            }
        }
    }

    /// A frame that its canvas no longer shows is not taken. It keeps its place for the next one of the canvas.
    pub(crate) fn take_due_frames(
        &mut self,
        now: MonotonicTime,
        drawing_count_of: impl Fn(WebContentClientId, CapturedContent) -> Option<u64>,
    ) -> Vec<DueFrame> {
        let mut due_frames = Vec::new();
        for (&client, captures) in &self.clients {
            for (&capture_id, capture) in captures {
                let mut capture = capture.borrow_mut();
                let has_reader = capture.reader.is_some();
                let due_frame = capture.waiting_frame.take_if(|WaitingFrame { frame, due_at }| {
                    (frame.is_requested || (has_reader && *due_at <= now))
                        && frame.drawing_count == drawing_count_of(client, frame.content)
                });
                due_frames.extend(due_frame.map(|waiting| DueFrame {
                    client,
                    capture_id,
                    content: waiting.frame.content,
                }));
            }
        }
        due_frames
    }

    pub(crate) fn next_frame_is_due_after(&self, now: MonotonicTime) -> Option<MonotonicTime> {
        let captures = self.clients.values().flat_map(HashMap::values);
        captures
            .filter_map(|capture| {
                let capture = capture.borrow();
                capture
                    .reader
                    .as_ref()
                    .and(capture.waiting_frame.as_ref())
                    .map(|waiting| waiting.due_at)
            })
            .filter(|&due_at| due_at > now)
            .min()
    }

    pub(crate) fn capture(
        &mut self,
        client: WebContentClientId,
        id: u64,
        size: IntSize,
        captured_at: MonotonicTime,
        read_back: impl FnOnce(&dyn MappedMemory) -> Option<IntSize>,
    ) {
        let Some(capture) = self.ensure(client, id) else {
            return;
        };
        let mut capture = capture.borrow_mut();
        let Some(mut buffer) = capture.take_buffer(size) else {
            return;
        };
        // The renderer checked origin-clean for the frame of a 2D or WebGL canvas, which has not been drawn to since, and
        // the Compositor does for that of a placeholder.
        if read_back(buffer.mapping()) != Some(size) {
            return;
        }
        capture.latest_frame = Some(Rc::new(CapturedFrame { buffer, captured_at }));
        if let Some(reader) = &mut capture.reader {
            reader.was_lent_latest_frame = false;
        }
        capture.lend_latest_frame();
    }
}

struct CapturedFrame {
    buffer: FrameBuffer,
    captured_at: MonotonicTime,
}

struct Reader {
    writer: PictureFeedWriter<Rc<CapturedFrame>>,
    was_lent_latest_frame: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapturedContent {
    Canvas(CanvasId),
    ImageFrame(ImageFrameResourceId),
}

#[derive(Clone, Copy)]
pub(crate) struct CanvasFrame {
    pub(crate) content: CapturedContent,
    /// The canvas shows the frame until its count is another. What is drawn after that may be incomplete, or taint the
    /// canvas, which the Compositor does not hear of.
    pub(crate) drawing_count: Option<u64>,
    pub(crate) is_requested: bool,
}

pub(crate) struct DueFrame {
    pub(crate) client: WebContentClientId,
    pub(crate) capture_id: u64,
    pub(crate) content: CapturedContent,
}

struct WaitingFrame {
    frame: CanvasFrame,
    due_at: MonotonicTime,
}

struct Capture {
    storage: FrameStorage,
    /// Kept for a reader that is slow, or attached later.
    latest_frame: Option<Rc<CapturedFrame>>,
    reader: Option<Reader>,
    followed_content: Option<CapturedContent>,
    frame_interval: Duration,
    pacer: FramePacer,
    waiting_frame: Option<WaitingFrame>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            storage: FrameStorage::new(PictureFormat::SRGB_BGRA, BUFFER_COUNT),
            latest_frame: None,
            reader: None,
            followed_content: None,
            frame_interval: Duration::default(),
            pacer: FramePacer::default(),
            waiting_frame: None,
        }
    }
}

impl Capture {
    fn add_frame(&mut self, frame: CanvasFrame, now: MonotonicTime) {
        let due_at = self.pacer.send_time_of_frame_arriving_at(now, self.frame_interval);
        // A frame that takes the place of one that waits is captured no later than that one would have been.
        let due_at = (self.waiting_frame.as_ref()).map_or(due_at, |replaced_frame| replaced_frame.due_at.min(due_at));
        self.waiting_frame = Some(WaitingFrame { frame, due_at });
    }

    fn take_buffer(&mut self, size: IntSize) -> Option<FrameBuffer> {
        let size = Size::new(u32::try_from(size.width).ok()?, u32::try_from(size.height).ok()?);
        // With every buffer out, the one that the reader was not lent holds a frame that this one takes the place of.
        if self.storage.frames_out() >= BUFFER_COUNT {
            self.latest_frame = None;
        }
        self.storage.take(size)
    }

    fn lend_latest_frame(&mut self) {
        let (Some(reader), Some(frame)) = (&mut self.reader, &self.latest_frame) else {
            return;
        };
        if reader.was_lent_latest_frame || reader.writer.loan_count() >= MAX_FRAMES_LENT {
            return;
        }
        reader.was_lent_latest_frame = true;
        let reader_is_gone = reader
            .writer
            .lend(
                frame.buffer.buffer_set(),
                frame.buffer.index_in_buffer_set(),
                frame.captured_at,
                frame.clone(),
            )
            .is_err();
        if reader_is_gone {
            self.reader = None;
        }
    }

    fn dispatch_reader(&mut self) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        if reader.writer.dispatch_arrived().reader_is_gone {
            self.reader = None;
            return;
        }
        self.lend_latest_frame();
    }
}
