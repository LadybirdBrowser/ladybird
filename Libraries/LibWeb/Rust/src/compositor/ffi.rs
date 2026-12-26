/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What C++ calls of a connection to the compositor, as the functions of `Web::Compositor::CompositorConnection`, and
//! what the connection calls of C++.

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
use libcompositing_rust::video_frame_presentation_page::VideoFramePresentationPage;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, RawSharedMemoryHandle};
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

/// # Safety
///
/// `page` must be the memory of a `Compositing::VideoFramePresentationPage`, which the caller lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_add_video_sink(
    connection: &CompositorConnection,
    video_sink_handle: u64,
    page: RawSharedMemoryHandle,
    page_size: u64,
) {
    // SAFETY: Guaranteed by the caller.
    let page = unsafe { AnonymousBuffer::share_lent(page, page_size) };
    let Ok(presentation_page) = VideoFramePresentationPage::create(page) else {
        ak::dbgln!("Could not share the presentation page of a video sink with the compositor");
        return;
    };
    connection.add_video_sink(AddVideoSink {
        video_sink_handle: VideoSinkHandle(video_sink_handle),
        presentation_page,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_remove_video_sink(connection: &CompositorConnection, video_sink_handle: u64) {
    connection.post(RemoveVideoSink {
        video_sink_handle: VideoSinkHandle(video_sink_handle),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_release_video_frame_hold(
    connection: &CompositorConnection,
    video_sink_handle: u64,
    generation: u64,
) {
    connection.post(ReleaseVideoFrameHold {
        video_sink_handle: VideoSinkHandle(video_sink_handle),
        generation,
    });
}

/// Waits for the compositor to say that the sink's frame follows its clock, until the deadline in nanoseconds if there
/// is one.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_bring_video_sink_up_to_date(
    connection: &CompositorConnection,
    video_sink_handle: u64,
    deadline: Option<&i64>,
) {
    let request = BringVideoSinkUpToDate {
        video_sink_handle: VideoSinkHandle(video_sink_handle),
    };
    match deadline {
        Some(deadline) => connection.request_until(request, MonotonicTime::from_nanoseconds(*deadline)),
        None => _ = connection.request(request),
    }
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
