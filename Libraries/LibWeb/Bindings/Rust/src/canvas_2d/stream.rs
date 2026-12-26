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

use libcompositing_rust::display_list::canvas_2d_recorder::PendingBatch;
use libcompositing_rust::display_list::commands::{CanvasId, FontResourceId, ImageFrameResourceId};
use libcompositing_rust::font_description::FontDescription;
use libcompositing_rust::ipc_types::Compositing_Canvas2DCommandStreamSegment;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::UpdateCanvas2dStream;
use libgfx_rust::font::FontHandle;
use libgfx_rust::image_frame::ImageFrameHandle;
use libipc_rust::wire::{Decode, EndpointMessage, MessageHeader};
use libweb_rust::compositor::registered_resources::register_fonts_and_image_frames;

use super::host::VideoFrameHold;
use super::pending_segments::PendingSegments;
use crate::compositor_connection::CompositorConnection;

#[derive(Default)]
pub(crate) struct Canvas2DStream {
    pending: Batch,
    /// The number of bytes that the tapes of the last batch that was sent held.
    tape_capacity_hint: usize,
}

#[derive(Default)]
struct Batch {
    segments: PendingSegments,
    command_count: usize,
    tape_size: usize,
    fonts: HashMap<u64, FontHandle>,
    image_frames: HashMap<u64, ImageFrameHandle>,
    video_frame_holds: Vec<VideoFrameHold>,
}

impl Batch {
    fn put_back_ahead(&mut self, mut earlier: Batch) {
        let later = std::mem::take(self);
        earlier.segments.append(later.segments);
        earlier.command_count += later.command_count;
        earlier.tape_size += later.tape_size;
        earlier.fonts.extend(later.fonts);
        earlier.image_frames.extend(later.image_frames);
        earlier.video_frame_holds.extend(later.video_frame_holds);
        *self = earlier;
    }
}

impl Canvas2DStream {
    /// Has `write` append the record of a command for the canvas, which reads the pixels of `canvas_read`, if any.
    pub(crate) fn append_command(
        &mut self,
        connection_serial: u64,
        canvas_id: CanvasId,
        canvas_read: Option<CanvasId>,
        write: impl FnOnce(&mut Vec<u8>),
    ) {
        let batch = &mut self.pending;
        let canvas = (connection_serial, canvas_id);
        let canvas_read = canvas_read.map(|canvas_read| (connection_serial, canvas_read));
        batch.command_count += 1;
        batch.tape_size += batch
            .segments
            .append_command(canvas, canvas_read, self.tape_capacity_hint, write);
    }

    /// Marks the canvas as presentable once the commands that the stream holds for it are played.
    pub(crate) fn record_present(&mut self, connection_serial: u64, canvas_id: CanvasId) {
        self.pending.segments.record_present((connection_serial, canvas_id));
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

    pub(crate) fn pending_batch(&self) -> PendingBatch {
        PendingBatch {
            command_count: self.pending.command_count,
            tape_size: self.pending.tape_size,
            image_frame_count: self.pending.image_frames.len(),
        }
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
    if batch.segments.some_are_of_connection_after(connection_serial) {
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    }
    batch.segments.keep_only_those_of_connection(connection_serial);
    if batch.segments.is_empty() {
        return;
    }
    let fonts: Vec<&FontHandle> = batch.fonts.values().collect();
    let image_frames: Vec<&ImageFrameHandle> = batch.image_frames.values().collect();
    if !register_fonts_and_image_frames(&poster, &fonts, &image_frames) {
        connection.lose_compositor();
        stream.borrow_mut().pending.put_back_ahead(batch);
        return;
    }
    stream.borrow_mut().tape_capacity_hint = batch.tape_size;
    let message = UpdateCanvas2dStream {
        fonts: fonts.into_iter().map(FontDescription::of).collect(),
        segments: std::mem::take(&mut batch.segments).into_segments(),
    };
    // OPTIMIZATION: Leave room for the present flag after each tape to avoid moving the whole message.
    //               The batch size can include tapes discarded when the compositor reconnected.
    let capacity = message
        .segments
        .iter()
        .try_fold(
            MessageHeader::SIZE
                + UpdateCanvas2dStream::MIN_ENCODED_SIZE
                + message.fonts.len() * FontDescription::MIN_ENCODED_SIZE,
            |size, segment| {
                size.checked_add(Compositing_Canvas2DCommandStreamSegment::MIN_ENCODED_SIZE)?
                    .checked_add(segment.tape.len())
            },
        )
        .unwrap_or(0);
    let (bytes, attachments) = message
        .encode_message_with_capacity(capacity)
        .expect("a message to the compositor encodes");
    if !poster.try_post_encoded(&bytes, attachments) {
        connection.lose_compositor();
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

/// # Safety
///
/// `stream` must be a stream that web_canvas_2d_stream_create() made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_stream_discard(stream: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let discarded = std::mem::take(&mut unsafe { stream_from_raw(stream) }.borrow_mut().pending);
    drop(discarded);
}
