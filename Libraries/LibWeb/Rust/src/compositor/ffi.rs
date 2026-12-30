/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What C++ calls of a connection to the compositor, as the functions of `Web::Compositor::CompositorConnection`, and
//! what the connection calls of C++.

use super::active_video_sink::{ActiveVideoSink, VideoFrameCounts};
use super::connection::CompositorConnection;
use super::registered_resources::register_encoded_image;
use crate::paint_stage;
use crate::painting::drawn_image::{EncodedImage, EncodedImageHandle};
use ak::Span;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::{
    CanvasId, CompositorContextId, ImageFrameResourceId, VideoSinkHandle,
};
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::*;
use libcompositing_rust::ipc_types::{Compositing_ScreenshotRequestId, Compositing_WindowResizingInProgress};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntPoint, IntSize};
use libipc_rust::cpp_connection::encode_for_cpp;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi};
use libipc_rust::wire::Encode;
use std::ffi::c_void;
use std::rc::Rc;

/// What a connection calls: the functions that take a pointer with the `Web::Compositor::CompositorConnectionClient`
/// that it was made for, and the others for the documents of the thread. An event goes as the bytes that C++ decodes it
/// from.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCompositorConnectionHost {
    pub client: *mut c_void,
    pub mouse_event: extern "C" fn(client: *mut c_void, page_id: u64, event: Span<'_, u8>),
    pub pinch_event: extern "C" fn(client: *mut c_void, page_id: u64, event: Span<'_, u8>),
    pub did_finish_keyboard_scroll: extern "C" fn(
        client: *mut c_void,
        dispatch_id: u64,
        performed_default_action: bool,
        user_input_scroll_count_with_nothing_to_scroll: Option<&u64>,
    ),
    pub compositor_was_lost: extern "C" fn(client: *mut c_void),
    /// Has the Browser connect the media server of this process to the compositor.
    pub request_video_presentation_channel: extern "C" fn(client: *mut c_void),
    pub request_rendering_update: extern "C" fn(),
    pub rendering_opportunity: extern "C" fn(
        context_id: u64,
        frame_time_nanoseconds: i64,
        frame_interval_milliseconds: f64,
        display_interval_milliseconds: f64,
        frame_time_kind: u8,
    ),
    pub animated_content_moved_under_pointer: extern "C" fn(context_id: u64, frame_time_nanoseconds: i64),
    pub overlay_scrollbar_visibility_changed:
        extern "C" fn(node_id: i64, node_kind: u8, pseudo_element_type: u8, vertical: bool, hidden: bool),
    /// Paints the contexts, and hands over their frames before it returns.
    pub paint_contexts_for_screenshot: extern "C" fn(context_ids: Span<'_, u64>),
    pub did_lose_webgl_context: extern "C" fn(canvas_id: u64),
    pub placeholder_canvas_committed: extern "C" fn(canvas_id: u64, size: IntSize, origin_clean: bool),
}

/// What C++ has an answer handed to, once at most. It is destroyed without one if the connection goes away first.
#[repr(C)]
pub struct FfiAnswerReceiver {
    pub receiver: *mut c_void,
    pub answer: extern "C" fn(receiver: *mut c_void, answer: bool),
    pub destroy: extern "C" fn(receiver: *mut c_void),
}

impl FfiAnswerReceiver {
    fn answer(self, answer: bool) {
        (self.answer)(self.receiver, answer);
    }
}

impl Drop for FfiAnswerReceiver {
    fn drop(&mut self) {
        (self.destroy)(self.receiver);
    }
}

/// Where a value that C++ decodes itself goes, as the bytes to decode it from.
pub(super) type ReceiveBytes = unsafe extern "C" fn(*mut c_void, Span<'_, u8>);

/// # Safety
///
/// `receive` must take `receiver`.
pub(super) unsafe fn hand_over(value: impl Encode, receiver: *mut c_void, receive: ReceiveBytes) {
    let (bytes, _) = encode_for_cpp(value).expect("what was decoded encodes");
    // SAFETY: Guaranteed by the caller.
    unsafe { receive(receiver, Span::new(&bytes)) };
}

/// A connection with one reference that the caller takes over, or null.
///
/// # Safety
///
/// `end` must be the end of a channel, which the caller gives up. The client of the host must live for as long as the
/// connection, or until that is told to stop telling it anything.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_create(
    end: FfiTransportHandle,
    host: FfiCompositorConnectionHost,
) -> *const CompositorConnection {
    // SAFETY: Guaranteed by the caller.
    let end = unsafe { transport_handle_from_ffi(end) };
    match CompositorConnection::new(end.into(), host) {
        Ok(connection) => Rc::into_raw(connection),
        Err(error) => {
            ak::dbgln!("Could not take up a connection to the compositor: {error}");
            std::ptr::null()
        }
    }
}

/// # Safety
///
/// `connection` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_ref(connection: *const CompositorConnection) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::increment_strong_count(connection) };
}

/// # Safety
///
/// The caller must own a reference to the connection, which it gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_unref(connection: *const CompositorConnection) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::decrement_strong_count(connection) };
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_serial(connection: &CompositorConnection) -> u64 {
    connection.serial()
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_is_open(connection: &CompositorConnection) -> bool {
    connection.is_open()
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_can_reach_compositor(connection: &CompositorConnection) -> bool {
    connection.can_reach_compositor()
}

/// Has the connection call its host no more.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_stop_telling_host(connection: &CompositorConnection) {
    connection.stop_telling_host();
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_present_frames(connection: &CompositorConnection) {
    connection.present_frames();
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_set_parent_context(
    connection: &CompositorConnection,
    context_id: u64,
    parent_context_id: Option<&u64>,
) {
    connection.post(SetParentContext {
        context_id: CompositorContextId(context_id),
        parent_context_id: parent_context_id.copied().map(CompositorContextId),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_stop_presenting_to_client(connection: &CompositorConnection, context_id: u64) {
    connection.post(StopPresentingToClient {
        context_id: CompositorContextId(context_id),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_destroy_context(connection: &CompositorConnection, context_id: u64) {
    connection.destroy_context(CompositorContextId(context_id));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_viewport_size_updated(
    connection: &CompositorConnection,
    context_id: u64,
    viewport_size: IntSize,
    device_pixel_ratio: f64,
    window_is_resizing: bool,
) {
    connection.post(ViewportSizeUpdated {
        context_id: CompositorContextId(context_id),
        viewport_size,
        device_pixel_ratio,
        window_resize_in_progress: if window_is_resizing {
            Compositing_WindowResizingInProgress::Yes
        } else {
            Compositing_WindowResizingInProgress::No
        },
    });
}

/// Answers whether the compositor can be reached.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_request_rendering_opportunity(
    connection: &CompositorConnection,
    context_id: u64,
    maximum_frames_per_second: f64,
) -> bool {
    let is_reachable = connection.can_reach_compositor();
    connection.post(RequestRenderingOpportunity {
        context_id: CompositorContextId(context_id),
        maximum_frames_per_second,
    });
    is_reachable
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_hurry_rendering_opportunity(
    connection: &CompositorConnection,
    context_id: u64,
) {
    connection.post(HurryRenderingOpportunity {
        context_id: CompositorContextId(context_id),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_invalidate_wheel_event_listener_state(
    connection: &CompositorConnection,
    context_id: u64,
    generation: u64,
) {
    connection.post(InvalidateWheelEventListenerState {
        context_id: CompositorContextId(context_id),
        generation,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_invalidate_keyboard_scroll_state(
    connection: &CompositorConnection,
    context_id: u64,
    generation: u64,
) {
    // Input acknowledgments travel over a different connection. Finish invalidating before acknowledging an input that
    // changed focus, so the UI cannot admit the next key against the previous target.
    connection.request(InvalidateKeyboardScrollState {
        context_id: CompositorContextId(context_id),
        generation,
    });
}

/// A sink that the caller owns until it hands it to `active_video_sink_destroy()`.
#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_create(handle: u64) -> *mut ActiveVideoSink {
    Box::into_raw(Box::new(ActiveVideoSink::new(VideoSinkHandle(handle))))
}

/// # Safety
///
/// `sink` must be null or a sink that the caller owns, which nothing uses after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn active_video_sink_destroy(sink: *mut ActiveVideoSink) {
    if !sink.is_null() {
        // SAFETY: Guaranteed by the caller.
        drop(unsafe { Box::from_raw(sink) });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_handle(sink: &ActiveVideoSink) -> u64 {
    sink.handle().0
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_register_with(sink: &ActiveVideoSink, connection: &CompositorConnection) {
    sink.register_with(connection.shared());
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_unregister(sink: &ActiveVideoSink) {
    sink.unregister();
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_frame_is_up_to_date(sink: &ActiveVideoSink) -> bool {
    sink.frame_is_up_to_date()
}

/// The deadline is in nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_bring_frame_up_to_date(sink: &ActiveVideoSink, deadline: Option<&i64>) {
    sink.bring_frame_up_to_date(deadline.copied().map(MonotonicTime::from_nanoseconds));
}

#[repr(C)]
pub struct FfiPresentedVideoFrame {
    pub presented_frames: u64,
    pub media_time_in_seconds: f64,
    pub presentation_time_in_seconds: f64,
    pub width: u32,
    pub height: u32,
}

/// Answers whether there is such a frame.
#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_hold_presented_frame_for_video_frame_callbacks(
    sink: &ActiveVideoSink,
    out_frame: &mut FfiPresentedVideoFrame,
) -> bool {
    let Some(presented_frame) = sink.hold_presented_frame_for_video_frame_callbacks() else {
        return false;
    };
    *out_frame = FfiPresentedVideoFrame {
        presented_frames: presented_frame.presented_frame_count,
        media_time_in_seconds: presented_frame.media_time.to_seconds_f64(),
        presentation_time_in_seconds: presented_frame.presentation_time.to_seconds_f64(),
        width: presented_frame.width,
        height: presented_frame.height,
    };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_release_frame_held_for_video_frame_callbacks(sink: &ActiveVideoSink) {
    sink.release_frame_held_for_video_frame_callbacks();
}

#[unsafe(no_mangle)]
pub extern "C" fn active_video_sink_frame_counts(sink: &ActiveVideoSink) -> VideoFrameCounts {
    sink.frame_counts()
}

/// Answers whether the compositor could be reached.
///
/// # Safety
///
/// `image_frame` must be a live `Gfx::DecodedImageFrame`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_capture_image_frame(
    connection: &CompositorConnection,
    capture_id: u64,
    image_frame: *const c_void,
    maximum_frame_rate: f64,
    is_requested: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let image_frame = unsafe { ImageFrameHandle::retain(image_frame) };
    connection.register_image_frames(&[&image_frame])
        && connection.post(CaptureImageFrame {
            capture_id,
            image_frame_id: ImageFrameResourceId(image_frame.id()),
            maximum_frame_rate,
            is_requested,
        })
}

/// Answers whether the compositor could be reached.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_capture_canvas(
    connection: &CompositorConnection,
    capture_id: u64,
    canvas_id: u64,
    maximum_frame_rate: f64,
    is_requested: bool,
) -> bool {
    connection.post(CaptureCanvas {
        capture_id,
        canvas_id: CanvasId(canvas_id),
        maximum_frame_rate,
        is_requested,
    })
}

/// # Safety
///
/// `pictures` must be the end of a channel for the pictures of the canvas, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_attach_canvas_capture_reader(
    connection: &CompositorConnection,
    capture_id: u64,
    pictures: FfiTransportHandle,
) {
    connection.post(AttachCanvasCaptureReader {
        capture_id,
        // SAFETY: Guaranteed by the caller.
        pictures: unsafe { transport_handle_from_ffi(pictures) }.into(),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_stop_canvas_capture(connection: &CompositorConnection, capture_id: u64) {
    connection.post(StopCanvasCapture { capture_id });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_commit_placeholder_canvas(
    connection: &CompositorConnection,
    canvas_id: u64,
    secret: u64,
    source_canvas_id: Option<&u64>,
    size: IntSize,
    origin_clean: bool,
) {
    connection.post(CommitPlaceholderCanvas {
        canvas_id: CanvasId(canvas_id),
        secret,
        source_canvas_id: source_canvas_id.copied().map(CanvasId),
        size,
        origin_clean,
    });
}

/// Tells the compositor that the frames of the screenshot have been handed over, after the frames handed to the Paint
/// thread before. Answers false if the compositor can't be reached.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_name_screenshot_frame(
    connection: &CompositorConnection,
    request_id: u64,
    context_id: u64,
    size: IntSize,
    origin: IntPoint,
    relative_to_document: bool,
) -> bool {
    if !connection.can_reach_compositor() {
        // A transport that has closed may not have told the page yet.
        connection.lose_compositor();
        return false;
    }
    paint_stage::name_screenshot_frame(ScreenshotFrameReady {
        request_id: Compositing_ScreenshotRequestId(request_id),
        context_id: CompositorContextId(context_id),
        size,
        origin,
        relative_to_document,
    });
    true
}

/// Has the processes that own the descendants of the context in other processes paint them for the screenshot. The
/// receiver hears an answer once the compositor has their frames, or once it is lost.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_prepare_remote_descendants_for_screenshot(
    connection: &CompositorConnection,
    request_id: u64,
    context_id: u64,
    receiver: FfiAnswerReceiver,
) {
    let request = PrepareRemoteDescendantsForScreenshot {
        request_id: Compositing_ScreenshotRequestId(request_id),
        context_id: CompositorContextId(context_id),
    };
    connection.call(request, |response| receiver.answer(response.is_some()));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_ensure_image_decoder_channel(connection: &CompositorConnection) {
    connection.ensure_image_decoder_channel();
}

/// Has the compositor decode the image, at the reduction unless a display list draws it. The receiver hears whether it
/// could.
///
/// # Safety
///
/// `image` must be the encoded image of a live image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_decode_still_image(
    connection: &CompositorConnection,
    image: *const c_void,
    reduction_denominator: u8,
    receiver: FfiAnswerReceiver,
) {
    // SAFETY: Guaranteed by the caller.
    let image = unsafe { EncodedImageHandle::retain(image.cast::<EncodedImage>()) };
    // NB: A compositor that is lost says nothing of the image, which the next one decodes once it is drawn.
    if !connection
        .poster()
        .is_some_and(|poster| register_encoded_image(&poster, &image))
    {
        return receiver.answer(true);
    }
    let request = DecodeStillImage {
        image_id: image.resource_id(),
        reduction_denominator,
    };
    connection.call(request, |response| {
        receiver.answer(response.is_none_or(|response| response.is_decoded));
    });
}
