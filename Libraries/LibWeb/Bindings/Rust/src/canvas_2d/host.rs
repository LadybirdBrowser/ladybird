/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The transport of a 2D canvas in the product: the stream of its Web::Compositor::CompositorHost, and the connection
//! to the compositor.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::ops::Range;
use std::rc::Rc;

use libcompositing_rust::display_list::canvas_2d_recorder::{
    AlphaType, ColorSpace, PendingBatch, Transport, is_valid_canvas_2d_size,
};
use libcompositing_rust::display_list::commands::{CanvasId, FontResourceId, ImageFrameResourceId};
use libcompositing_rust::ipc_types::Compositing_VideoFramePlanes as VideoFramePlanes;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    CreateCanvas2dContext, DestroyCanvas2dContext, ReadBackCanvas2dPixels, ReadBackVideoPlanes,
    ReadBackVideoPlanesResponse, RegisterVideoFrame, ReleaseVideoFrameHold, ReserveCanvasIds,
};
use libcompositing_rust::video_frame_hold::{MAX_COPIED_FRAMES, VideoFrameHold};
use libgfx_rust::font::FontHandle;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntRect, IntSize};
use libweb_rust::compositor::connection::CompositorConnection;

use crate::compositor_connection::SharedBuffer;

use super::stream::{Canvas2DStream, flush, shared_stream};

struct ReservedCanvasIds {
    connection_serial: u64,
    ids: Range<u64>,
}

thread_local! {
    static RESERVED_CANVAS_IDS: RefCell<Option<ReservedCanvasIds>> = const { RefCell::new(None) };
}

fn reserve_canvas_id(connection: &CompositorConnection, size: IntSize) -> Option<CanvasId> {
    // NB: The Compositor refuses the same sizes, so a context it is asked to create always exists afterwards.
    if !is_valid_canvas_2d_size(size) {
        return None;
    }
    let connection_serial = connection.serial();
    let reserved_id = RESERVED_CANVAS_IDS.with_borrow_mut(|reserved| {
        reserved
            .as_mut()
            .filter(|reserved| reserved.connection_serial == connection_serial)
            .and_then(|reserved| reserved.ids.next())
    });
    if let Some(canvas_id) = reserved_id {
        return Some(CanvasId(canvas_id));
    }
    // OPTIMIZATION: Creating a context is asynchronous, under an ID from a range reserved up front. A synchronous
    //               reply would wait for the Compositor to replay every canvas command queued before it.
    let response = connection.request(ReserveCanvasIds)?;
    let first_canvas_id = response.first_canvas_id.0;
    let mut ids = first_canvas_id..first_canvas_id.checked_add(response.count)?;
    let canvas_id = ids.next();
    RESERVED_CANVAS_IDS.set(Some(ReservedCanvasIds { connection_serial, ids }));
    canvas_id.map(CanvasId)
}

fn read_back_pixels(
    connection: &CompositorConnection,
    canvas_id: CanvasId,
    rect: IntRect,
    alpha_type: AlphaType,
    color_space: ColorSpace,
) -> Option<ImageFrameHandle> {
    let size = usize::try_from(rect.width)
        .ok()?
        .checked_mul(usize::try_from(rect.height).ok()?)?
        .checked_mul(4)?;
    let pixels = SharedBuffer::create(size)?;
    let response = connection.request(ReadBackCanvas2dPixels {
        canvas_id,
        rect,
        alpha_type,
        color_space: color_space.into(),
        pixels: pixels.for_message(),
    })?;
    let IntSize { width, height } = response.size;
    if width <= 0 || height <= 0 {
        return None;
    }
    pixels.into_image_frame(width, height, alpha_type, color_space)
}

#[repr(C)]
pub(crate) struct TransportAbi {
    pub(crate) stream: *mut c_void,
    /// With one reference, which goes to the caller.
    pub(crate) connection: *const CompositorConnection,
}

impl Default for TransportAbi {
    fn default() -> Self {
        Self {
            stream: core::ptr::null_mut(),
            connection: core::ptr::null(),
        }
    }
}

pub(crate) type VideoFrameRegistration = RefCell<Option<(u64, Rc<VideoFrameHold>)>>;

pub(crate) struct CompositorTransport {
    stream: Rc<RefCell<Canvas2DStream>>,
    connection: Rc<CompositorConnection>,
    canvas_id: Cell<Option<CanvasId>>,
}

impl CompositorTransport {
    /// # Safety
    ///
    /// The transport must be one that LibWeb has just handed over.
    pub(crate) unsafe fn adopt(transport: TransportAbi) -> Self {
        let stream = NonNull::new(transport.stream).expect("LibWeb passes the stream of the host");
        Self {
            // SAFETY: The host keeps the stream while it hands it out.
            stream: unsafe { shared_stream(stream) },
            // SAFETY: LibWeb hands over a reference to the connection.
            connection: unsafe { CompositorConnection::adopt(transport.connection) }
                .expect("LibWeb passes the connection"),
            canvas_id: Cell::new(None),
        }
    }

    pub(crate) fn read_back_video_planes(&self, hold: &VideoFrameHold) -> Option<ReadBackVideoPlanesResponse> {
        self.connection.request(ReadBackVideoPlanes {
            video_sink_handle: hold.sink_handle(),
            generation: hold.generation(),
        })
    }

    pub(crate) fn register_video_frame(
        &self,
        registration: &Rc<VideoFrameRegistration>,
        planes: impl FnOnce() -> Option<VideoFramePlanes>,
    ) -> Option<Rc<VideoFrameHold>> {
        let serial = self.connection.serial();
        if let Some((registered, hold)) = registration.borrow().as_ref()
            && *registered == serial
        {
            return Some(hold.clone());
        }
        if self.stream.borrow().video_frames.len() >= MAX_COPIED_FRAMES {
            self.flush();
            for slot in self
                .stream
                .borrow_mut()
                .video_frames
                .drain(..)
                .filter_map(|slot| slot.upgrade())
            {
                slot.take();
            }
        }
        let generation = self
            .connection
            .request(RegisterVideoFrame { planes: planes()? })?
            .generation;
        if generation == 0 {
            return None;
        }
        let connection = Rc::downgrade(&self.connection);
        let hold = VideoFrameHold::copied(
            generation,
            Rc::new(move |video_sink_handle, generation| {
                if let Some(connection) = connection.upgrade() {
                    connection.post_or_lose_compositor(ReleaseVideoFrameHold {
                        video_sink_handle,
                        generation,
                    });
                }
            }),
        );
        registration.replace(Some((serial, hold.clone())));
        self.stream.borrow_mut().video_frames.push(Rc::downgrade(registration));
        Some(hold)
    }

    fn recording_canvas_id(&self) -> CanvasId {
        self.canvas_id
            .get()
            .expect("a canvas records once its context is created")
    }
}

impl Transport for CompositorTransport {
    type Font = FontHandle;
    type ImageFrame = ImageFrameHandle;
    type VideoFrameHold = Rc<VideoFrameHold>;

    fn create_context(&self, size: IntSize, alpha: bool, will_read_frequently: bool, color_space: ColorSpace) -> bool {
        assert!(self.canvas_id.get().is_none(), "a transport creates one context");
        let Some(canvas_id) = reserve_canvas_id(&self.connection, size) else {
            return false;
        };
        let message = CreateCanvas2dContext {
            canvas_id,
            size,
            alpha,
            will_read_frequently,
            color_space: color_space.into(),
        };
        if !self.connection.post_or_lose_compositor(message) {
            return false;
        }
        self.canvas_id.set(Some(canvas_id));
        true
    }

    fn canvas_id(&self) -> Option<CanvasId> {
        self.canvas_id.get()
    }

    fn destroy_context(&self) {
        if let Some(canvas_id) = self.canvas_id.take() {
            self.connection
                .post_or_lose_compositor(DestroyCanvas2dContext { canvas_id });
        }
    }

    fn append_command(&self, canvas_read: Option<CanvasId>, write: impl FnOnce(&mut Vec<u8>)) {
        let canvas_id = self.recording_canvas_id();
        self.stream
            .borrow_mut()
            .append_command(self.connection.serial(), canvas_id, canvas_read, write);
    }

    fn add_font(&self, font: &FontHandle) -> FontResourceId {
        self.stream.borrow_mut().add_font(font)
    }

    fn add_image_frame(&self, frame: &ImageFrameHandle) -> ImageFrameResourceId {
        self.stream.borrow_mut().add_image_frame(frame)
    }

    fn retain_video_frame_hold(&self, hold: &Rc<VideoFrameHold>) {
        self.stream.borrow_mut().retain_video_frame_hold(hold);
    }

    fn record_present(&self) {
        let canvas_id = self.recording_canvas_id();
        self.stream
            .borrow_mut()
            .record_present(self.connection.serial(), canvas_id);
    }

    fn pending_batch(&self) -> PendingBatch {
        self.stream.borrow().pending_batch()
    }

    fn flush(&self) {
        flush(&self.stream, &self.connection);
    }

    fn read_back_pixels(
        &self,
        rect: IntRect,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<ImageFrameHandle> {
        let canvas_id = self.canvas_id.get()?;
        read_back_pixels(&self.connection, canvas_id, rect, alpha_type, color_space)
    }
}
