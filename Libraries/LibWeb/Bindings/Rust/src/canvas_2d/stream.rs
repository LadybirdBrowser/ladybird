/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;

use libcompositing_rust::display_list::commands::{CanvasId, FontResourceId, ImageFrameResourceId};
use libcompositing_rust::ipc_types::Compositing_Canvas2DCommandStreamSegment;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::UpdateCanvas2dStream;
use libgfx_rust::font::FontHandle;
use libgfx_rust::image_frame::ImageFrameHandle;

use super::host::VideoFrameHold;
use crate::compositor_connection::CompositorConnection;

#[derive(Default)]
pub(crate) struct Canvas2DStream {
    pending: Batch,
    // OPTIMIZATION: The tapes of the segments of a batch make room for as many bytes as the last batch that was sent
    //               held, up to a limit, so that they do not grow and move again and again as the records of canvases
    //               that keep drawing come in.
    tape_capacity_hint: usize,
}

/// The most room that the tapes of the segments of a batch make for the records to come.
const LARGEST_TAPE_CAPACITY_HINT: usize = 64 * 1024;

struct PendingSegment {
    connection_serial: u64,
    segment: Compositing_Canvas2DCommandStreamSegment,
}

#[derive(Default)]
struct Batch {
    segments: Vec<PendingSegment>,
    command_count: usize,
    fonts: HashMap<u64, FontHandle>,
    image_frames: HashMap<u64, ImageFrameHandle>,
    video_frame_holds: Vec<VideoFrameHold>,
    /// The room that the tapes of the segments of the batch took when they started.
    reserved_tape_capacity: usize,
}

impl Batch {
    fn put_back_ahead(&mut self, mut earlier: Batch) {
        let later = std::mem::take(self);
        earlier.segments.extend(later.segments);
        earlier.command_count += later.command_count;
        earlier.fonts.extend(later.fonts);
        earlier.image_frames.extend(later.image_frames);
        earlier.video_frame_holds.extend(later.video_frame_holds);
        earlier.reserved_tape_capacity += later.reserved_tape_capacity;
        *self = earlier;
    }
}

impl Canvas2DStream {
    pub(crate) fn append_command(&mut self, connection_serial: u64, canvas_id: CanvasId, record: &[u8]) {
        // A presented segment must keep its position in the stream, so recording after a present marker starts a new
        // segment for the same canvas.
        let segments = &mut self.pending.segments;
        match segments.last_mut() {
            Some(pending)
                if pending.connection_serial == connection_serial
                    && pending.segment.canvas_id == canvas_id
                    && !pending.segment.present =>
            {
                pending.segment.tape.extend_from_slice(record);
            }
            _ => {
                let capacity = self
                    .tape_capacity_hint
                    .saturating_sub(self.pending.reserved_tape_capacity)
                    .max(record.len());
                self.pending.reserved_tape_capacity += capacity;
                let mut tape = Vec::with_capacity(capacity);
                tape.extend_from_slice(record);
                segments.push(PendingSegment {
                    connection_serial,
                    segment: Compositing_Canvas2DCommandStreamSegment {
                        canvas_id,
                        tape,
                        present: false,
                    },
                });
            }
        }
        self.pending.command_count += 1;
    }

    /// Marks the canvas as presentable at this point of the stream.
    pub(crate) fn record_present(&mut self, connection_serial: u64, canvas_id: CanvasId) {
        let segments = &mut self.pending.segments;
        match segments.last_mut() {
            Some(pending)
                if pending.connection_serial == connection_serial && pending.segment.canvas_id == canvas_id =>
            {
                pending.segment.present = true;
            }
            _ => segments.push(PendingSegment {
                connection_serial,
                segment: Compositing_Canvas2DCommandStreamSegment {
                    canvas_id,
                    tape: Vec::new(),
                    present: true,
                },
            }),
        }
    }

    pub(crate) fn add_font(&mut self, font: &FontHandle) -> FontResourceId {
        let id = font.id().0;
        self.pending.fonts.entry(id).or_insert_with(|| font.clone());
        FontResourceId(id)
    }

    pub(crate) fn add_image_frame(&mut self, frame: &ImageFrameHandle) -> ImageFrameResourceId {
        let id = frame.id();
        self.pending.image_frames.entry(id).or_insert_with(|| frame.clone());
        ImageFrameResourceId(id)
    }

    pub(crate) fn retain_video_frame_hold(&mut self, hold: &VideoFrameHold) {
        let holds = &mut self.pending.video_frame_holds;
        if holds.last().is_some_and(|last| last.is_same_hold_as(hold)) {
            return;
        }
        holds.push(hold.clone());
    }

    /// The number of records that the stream holds for every canvas.
    pub(crate) fn pending_command_count(&self) -> usize {
        self.pending.command_count
    }

    pub(crate) fn pending_image_frame_count(&self) -> usize {
        self.pending.image_frames.len()
    }

    fn dump(&self) -> String {
        libweb_rust::dump_canvas_2d_tapes(
            self.pending
                .segments
                .iter()
                .map(|pending| pending.segment.tape.as_slice()),
        )
    }
}

/// Posts what `stream` holds to the Compositor through `connection`. While the Compositor cannot be reached through
/// it, the records stay in the stream for a flush through a connection that can reach one.
pub(crate) fn flush(stream: &RefCell<Canvas2DStream>, connection: CompositorConnection) {
    let mut batch = std::mem::take(&mut stream.borrow_mut().pending);
    if batch.segments.is_empty() {
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    }
    let Some(poster) = connection.poster_while_compositor_is_reachable() else {
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    };
    // NB: The canvases that a connection made are named by the IDs that its Compositor handed out, which the next
    //     Compositor hands out again. So the records of canvases of an older connection are dropped, and those of a
    //     newer one wait for it.
    let connection_serial = connection.serial();
    if batch
        .segments
        .iter()
        .any(|pending| pending.connection_serial > connection_serial)
    {
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    }
    batch
        .segments
        .retain(|pending| pending.connection_serial == connection_serial);
    if batch.segments.is_empty() {
        return;
    }
    let fonts: Vec<&FontHandle> = batch.fonts.values().collect();
    let image_frames: Vec<&ImageFrameHandle> = batch.image_frames.values().collect();
    if !connection.post_stream_batch_fonts_and_image_frames(&fonts, &image_frames) {
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    }
    let batch_size: usize = batch.segments.iter().map(|pending| pending.segment.tape.len()).sum();
    stream.borrow_mut().tape_capacity_hint = batch_size.min(LARGEST_TAPE_CAPACITY_HINT);
    let message = UpdateCanvas2dStream {
        segments: std::mem::take(&mut batch.segments)
            .into_iter()
            .map(|pending| pending.segment)
            .collect(),
    };
    if !connection.post_or_lose_compositor(&poster, message) {
        return;
    }
    for hold in &batch.video_frame_holds {
        hold.note_sent_to_compositor();
    }
}

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made, which C++ does not destroy during `'a`.
unsafe fn stream_from_raw<'a>(stream: *mut c_void) -> &'a RefCell<Canvas2DStream> {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*stream.cast::<RefCell<Canvas2DStream>>() }
}

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made and C++ has not destroyed yet.
pub(crate) unsafe fn shared_stream(stream: NonNull<c_void>) -> Rc<RefCell<Canvas2DStream>> {
    let stream = stream.as_ptr().cast::<RefCell<Canvas2DStream>>().cast_const();
    // SAFETY: The stream is an Rc, of which C++ holds a reference, guaranteed by the caller.
    unsafe {
        Rc::increment_strong_count(stream);
        Rc::from_raw(stream)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_stream_create() -> *mut c_void {
    Rc::into_raw(Rc::new(RefCell::new(Canvas2DStream::default())))
        .cast_mut()
        .cast()
}

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made, which the caller does not use afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_stream_destroy(stream: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Rc::from_raw(stream.cast::<RefCell<Canvas2DStream>>().cast_const()) });
}

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made, and `connection` a live
/// Web::Compositor::CompositorConnection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_stream_flush(stream: *mut c_void, connection: *mut c_void) {
    let connection = NonNull::new(connection).expect("C++ passes a connection");
    // SAFETY: Guaranteed by the caller.
    unsafe { flush(stream_from_raw(stream), CompositorConnection::lent(connection)) };
}

/// Hands `take_text` the records one per line. The callback copies them before it returns.
///
/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_stream_dump(
    stream: *mut c_void,
    context: *mut c_void,
    take_text: extern "C" fn(context: *mut c_void, bytes: *const u8, byte_count: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { stream_from_raw(stream) }.borrow().dump();
    take_text(context, text.as_ptr(), text.len());
}

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_stream_discard(stream: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let discarded = std::mem::take(&mut unsafe { stream_from_raw(stream) }.borrow_mut().pending);
    drop(discarded);
}
