/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the compositor's logic for the C++ of the Compositor around it, which calls them from its event
//! loop only.

use crate::core::animated_image::AnimatedImage;
use crate::core::messages::{MessagesFromControl, MessagesFromPresentation, MessagesFromWebContent};
use crate::core::presenting::PresentationCapabilities;
use crate::core::video_sinks::VideoSinks;
use crate::core::{CompositorCore, ContextOwnerCheckResult};
use crate::host::{
    ClientWorkQueueHost, FfiClientWorkQueueHost, FfiCompositorCoreHost, Host, PresentationId, WebContentClientId,
};
use crate::prepared_web_content::PreparedWebContentMessage;
use crate::raster_host::{FfiRasterHost, NativeHandle, RasterHost};
use crate::surfaces::painting_surface::PaintingSurface;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::{
    Compositing_ContextVisibility as ContextVisibility, compositor_control_server, compositor_presentation_server,
    compositor_web_content_server, render_clock_server,
};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{FloatRect, IntPoint, IntSize};
use libipc_rust::cpp_connection::{FfiReceivedMessageBytes, RawAttachment, RawMessage};
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_from_ffi};
use std::ffi::c_void;
use std::rc::Rc;

fn time(nanoseconds: i64) -> MonotonicTime {
    MonotonicTime::from_nanoseconds(nanoseconds)
}

/// # Safety
///
/// `host.host` and `raster_host.host` must outlive the core, and none of their entry points may call back into the
/// core. `work_queue_host` relinquishes one reference to its thread-safe wake object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_create(
    host: FfiCompositorCoreHost,
    raster_host: FfiRasterHost,
    work_queue_host: FfiClientWorkQueueHost,
    scrollbars_always_shown: bool,
    has_gpu: bool,
) -> *mut CompositorCore {
    let video_sinks = Rc::new(VideoSinks::default());
    // SAFETY: The caller keeps the hosts alive for as long as the core, and their entry points out of the core.
    let (host, raster_host) = unsafe {
        (
            Rc::new(Host::new(host)),
            RasterHost::new(raster_host, video_sinks.clone()),
        )
    };
    // SAFETY: The caller relinquishes one reference to the thread-safe wake object.
    let work_queue_host = unsafe { ClientWorkQueueHost::new(work_queue_host) };
    Box::into_raw(Box::new(CompositorCore::new(
        work_queue_host,
        host,
        raster_host,
        video_sinks,
        scrollbars_always_shown,
        has_gpu,
    )))
}

/// # Safety
///
/// `core` must be a core from `compositor_core_create` that nothing uses afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_destroy(core: *mut CompositorCore) {
    // SAFETY: The caller hands over the core `compositor_core_create` made.
    drop(unsafe { Box::from_raw(core) });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_create_context(
    core: &mut CompositorCore,
    context_id: u64,
    has_page_id: bool,
    page_id: u64,
    web_content_client_id: u64,
    now_nanoseconds: i64,
) {
    core.create_context(
        CompositorContextId(context_id),
        has_page_id.then_some(page_id),
        WebContentClientId(web_content_client_id),
        time(now_nanoseconds),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_destroy_context(core: &mut CompositorCore, context_id: u64, now_nanoseconds: i64) {
    core.destroy_context(CompositorContextId(context_id), time(now_nanoseconds));
}

/// Answers whether the context is nested in another, which is written through `parent_context_id`.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_parent_context(
    core: &CompositorCore,
    context_id: u64,
    parent_context_id: &mut u64,
) -> bool {
    let Some(parent) = core.parent_context(CompositorContextId(context_id)) else {
        return false;
    };
    *parent_context_id = parent.0;
    true
}

/// Answers whether the context is bound to a presentation, which is written through `presentation_id`.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_bound_presentation(
    core: &CompositorCore,
    context_id: u64,
    presentation_id: &mut u64,
) -> bool {
    let Some(bound_presentation) = core.bound_presentation(CompositorContextId(context_id)) else {
        return false;
    };
    *presentation_id = bound_presentation.0;
    true
}

/// What a presentation makes of the frames and the scrolling of the contexts it shows.
#[repr(C)]
pub struct FfiPresentationCapabilities {
    pub synthesizes_scroll_momentum: bool,
    pub scrolls_elastically: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_register_presentation(
    core: &CompositorCore,
    presentation_id: u64,
    capabilities: &FfiPresentationCapabilities,
) {
    core.register_presentation(
        PresentationId(presentation_id),
        PresentationCapabilities {
            synthesizes_scroll_momentum: capabilities.synthesizes_scroll_momentum,
            scrolls_elastically: capabilities.scrolls_elastically,
            scrollbar_track_press_jumps: false,
            scrollbars_always_shown: false,
            reduces_motion: false,
        },
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_unregister_presentation(
    core: &CompositorCore,
    presentation_id: u64,
    now_nanoseconds: i64,
) {
    core.unregister_presentation(PresentationId(presentation_id), time(now_nanoseconds));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_presented_store_released(
    core: &CompositorCore,
    context_id: u64,
    bitmap_id: i32,
    now_nanoseconds: i64,
) {
    core.presented_store_released(CompositorContextId(context_id), bitmap_id, time(now_nanoseconds));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_vsync(
    core: &CompositorCore,
    has_display_id: bool,
    display_id: u64,
    frame_time_nanoseconds: i64,
    now_nanoseconds: i64,
) {
    core.vsync(
        has_display_id.then_some(display_id),
        time(frame_time_nanoseconds),
        time(now_nanoseconds),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_gpu_work_finished(core: &CompositorCore, token: u64, now_nanoseconds: i64) {
    core.gpu_work_finished(token, time(now_nanoseconds));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_frame_ready_for_hand_off(core: &CompositorCore, token: u64, now_nanoseconds: i64) {
    core.frame_ready_for_hand_off(token, time(now_nanoseconds));
}

/// Paints a screenshot of the context into the surface, answering false for a context with nothing to paint yet.
///
/// # Safety
///
/// `surface` must be a live surface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_paint_screenshot(
    core: &CompositorCore,
    context_id: u64,
    surface: *const PaintingSurface,
    origin_x: i32,
    origin_y: i32,
    now_nanoseconds: i64,
) -> bool {
    // SAFETY: The caller lends a live surface, which the painting holds while it lasts.
    let surface = unsafe { PaintingSurface::retained_from_ffi(surface) };
    let origin = IntPoint {
        x: origin_x,
        y: origin_y,
    };
    core.paint_screenshot(CompositorContextId(context_id), &surface, origin, time(now_nanoseconds))
}

/// The surface that holds the frame on screen as a whole, with one reference that the caller takes over, and the size
/// of the frame in it. Answers null where no frame is on screen.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_presented_frame_for_snapshot(
    core: &CompositorCore,
    context_id: u64,
    now_nanoseconds: i64,
    frame_size: &mut IntSize,
) -> *const PaintingSurface {
    let Some((source, size)) =
        core.presented_frame_for_snapshot(CompositorContextId(context_id), time(now_nanoseconds))
    else {
        return std::ptr::null();
    };
    *frame_size = size;
    PaintingSurface::into_ffi(source)
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_register_web_content_client(core: &CompositorCore, web_content_client_id: u64) {
    core.display_list_chunk_stores
        .register_client(WebContentClientId(web_content_client_id));
}

/// Whether a message of the CompositorWebContentServer endpoint is prepared on a worker thread before it is handled.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_prepares_web_content_message(message_id: i32) -> bool {
    PreparedWebContentMessage::handles(message_id)
}

/// Hands the payload of a message of the client over to the work queue of the client, where it is decoded and prepared.
///
/// # Safety
///
/// The caller relinquishes the bytes and one descriptor or Mach right for each raw attachment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_prepare_web_content_message(
    core: &CompositorCore,
    web_content_client_id: u64,
    bytes: FfiReceivedMessageBytes,
    attachments: ak::Span<'_, RawAttachment>,
) {
    let client = WebContentClientId(web_content_client_id);
    // SAFETY: The caller hands over each attachment. Only the Rust owners move to the worker.
    let attachments = unsafe { RawAttachment::take_all(attachments.as_slice()) };
    let stores = core.display_list_chunk_stores.clone();
    let mapper = core.raster().shared_memory_mapper();
    core.client_work_queues.submit(client, move || {
        PreparedWebContentMessage::decode_and_prepare(bytes.bytes(), attachments, client, &stores, mapper)
    });
}

/// Whether the oldest message of the client that was handed to its work queue, and not committed yet, is prepared.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_has_prepared_web_content_message(
    core: &CompositorCore,
    web_content_client_id: u64,
) -> bool {
    core.client_work_queues
        .has_completed(WebContentClientId(web_content_client_id))
}

/// Commits the oldest prepared message of the client, in place of handling the message whose payload it was.
///
/// # Safety
///
/// `outcome` must be one `IPC::RawMessage::hand_to_rust()` made, after its payload was submitted to the work queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_commit_web_content_message(
    core: &CompositorCore,
    web_content_client_id: u64,
    outcome: RawMessage<'_>,
    now_nanoseconds: i64,
) {
    let client_id = WebContentClientId(web_content_client_id);
    let prepared = core
        .client_work_queues
        .take_completed(client_id)
        .expect("message is ready to commit");
    let now = time(now_nanoseconds);
    let mut stub = MessagesFromWebContent { core, client_id, now };
    // SAFETY: The caller provides the callbacks for the original message's outcome.
    unsafe { outcome.hand_to(|_, _, _| stub.commit_prepared_message(prepared)) };
    core.finish_message(now);
}

/// Takes a message of the CompositorWebContentServer endpoint that is marked [RustReceiver].
///
/// # Safety
///
/// `message` must be one `IPC::RawMessage::hand_to_rust()` made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_handle_web_content_message(
    core: &CompositorCore,
    web_content_client_id: u64,
    message: RawMessage<'_>,
    now_nanoseconds: i64,
) {
    let mut stub = MessagesFromWebContent {
        core,
        client_id: WebContentClientId(web_content_client_id),
        now: time(now_nanoseconds),
    };
    // SAFETY: The caller hands over a message of that endpoint.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            compositor_web_content_server::dispatch(&mut stub, bytes, attachments, reply_to)
        });
    };
    core.finish_message(time(now_nanoseconds));
}

/// Takes a message of the RenderClockServer endpoint that is marked [RustReceiver], from the render clock channel of a
/// WebContent process.
///
/// # Safety
///
/// `message` must be one `IPC::RawMessage::hand_to_rust()` made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_handle_render_clock_message(
    core: &CompositorCore,
    web_content_client_id: u64,
    message: RawMessage<'_>,
    now_nanoseconds: i64,
) {
    let mut stub = MessagesFromWebContent {
        core,
        client_id: WebContentClientId(web_content_client_id),
        now: time(now_nanoseconds),
    };
    // SAFETY: The caller hands over a message of that endpoint.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            render_clock_server::dispatch(&mut stub, bytes, attachments, reply_to)
        });
    };
    core.finish_message(time(now_nanoseconds));
}

/// Takes a message of the CompositorPresentationServer endpoint that is marked [RustReceiver].
///
/// # Safety
///
/// `message` must be one `IPC::RawMessage::hand_to_rust()` made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_handle_presentation_message(
    core: &CompositorCore,
    presentation_id: u64,
    message: RawMessage<'_>,
    now_nanoseconds: i64,
) {
    let mut stub = MessagesFromPresentation {
        core,
        presentation_id: PresentationId(presentation_id),
        now: time(now_nanoseconds),
    };
    // SAFETY: The caller hands over a message of that endpoint.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            compositor_presentation_server::dispatch(&mut stub, bytes, attachments, reply_to)
        });
    };
    core.finish_message(time(now_nanoseconds));
}

/// Takes a message of the CompositorControlServer endpoint that is marked [RustReceiver].
///
/// # Safety
///
/// `message` must be one `IPC::RawMessage::hand_to_rust()` made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_handle_control_message(
    core: &CompositorCore,
    message: RawMessage<'_>,
    now_nanoseconds: i64,
) {
    let mut stub = MessagesFromControl {
        core,
        now: time(now_nanoseconds),
    };
    // SAFETY: The caller hands over a message of that endpoint.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            compositor_control_server::dispatch(&mut stub, bytes, attachments, reply_to)
        });
    };
    core.finish_message(time(now_nanoseconds));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_set_visibility(
    core: &CompositorCore,
    context_id: u64,
    is_visible: bool,
    now_nanoseconds: i64,
) {
    let visibility = if is_visible {
        ContextVisibility::Visible
    } else {
        ContextVisibility::Hidden
    };
    core.set_visibility(
        CompositorContextId(context_id),
        visibility,
        MonotonicTime::from_nanoseconds(now_nanoseconds),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_timer_fired(core: &CompositorCore, timer_number: u64, now_nanoseconds: i64) {
    core.timer_fired(timer_number, MonotonicTime::from_nanoseconds(now_nanoseconds));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_forget_web_content_client(core: &CompositorCore, web_content_client_id: u64) {
    let client = WebContentClientId(web_content_client_id);
    core.client_work_queues.forget_client(client);
    core.display_list_chunk_stores.forget_client(client);
    core.canvas_2d_contexts().forget_client(client);
    core.canvas_captures.borrow_mut().forget_client(client);
    core.webgl_contexts().forget_client(client);
    core.forget_images_of_client(client);
    core.forget_placeholder_canvases_of_client(client);
    core.raster().canvas_surfaces().forget_client(client);
    core.forget_canvases_of_client(client);
    core.forget_snapshots_of_client(client);
    core.forget_video_sinks_of_client(client);
}

/// Takes over the presentation-client end of the video presentation channel of the client.
///
/// # Safety
///
/// `core` must be the core from `compositor_core_create`, and the caller hands over the transport handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_connect_video_presentation(
    core: *const CompositorCore,
    web_content_client_id: u64,
    transport: FfiTransportHandle,
) {
    // SAFETY: The caller hands over the transport handle.
    let transport = match unsafe { transport_from_ffi(transport) } {
        Ok(transport) => transport,
        Err(error) => {
            ak::dbgln!("Compositor: Could not take up a video presentation channel: {}", error);
            return;
        }
    };
    let client = WebContentClientId(web_content_client_id);
    let effect_receiver = Box::new(move |effect| {
        // SAFETY: The core owns the channel, which hands over its effects on turns of the event loop of its own, and
        // none once the core is gone.
        let core = unsafe { &*core };
        core.apply_video_presentation_effect(client, effect, MonotonicTime::now());
    });
    // SAFETY: The caller passes the core, which is alive.
    unsafe { &*core }.connect_video_presentation(client, transport, effect_receiver);
}

/// Takes over the end of a channel to the image decoder of the client.
///
/// # Safety
///
/// `core` must be the core from `compositor_core_create`, and the caller hands over the transport handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_connect_image_decoder(
    core: *const CompositorCore,
    web_content_client_id: u64,
    transport: FfiTransportHandle,
) {
    // SAFETY: The caller hands over the transport handle.
    let transport = unsafe { transport_from_ffi(transport) };
    let client = WebContentClientId(web_content_client_id);
    let event_receiver = Rc::new(move |event| {
        // SAFETY: The core owns the client of the decoder, which tells of its events on turns of the event loop of their own,
        // and of none once the core is gone.
        let core = unsafe { &*core };
        core.apply_image_decoder_event(client, event, MonotonicTime::now());
    });
    // SAFETY: The caller passes the core, which is alive.
    unsafe { &*core }.connect_image_decoder(client, transport, event_receiver);
}

/// How many nanoseconds longer a screenshot of the context, which has waited for the ones given, waits for what it draws to be
/// ready, or 0 if it does not. The caller numbers its screenshots, and tells of the end of each.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_time_left_to_wait_for_screenshot(
    core: &CompositorCore,
    screenshot_id: u64,
    context_id: u64,
    waited_nanoseconds: i64,
    now_nanoseconds: i64,
) -> i64 {
    core.time_left_to_wait_for_screenshot(
        screenshot_id,
        CompositorContextId(context_id),
        Duration::from_nanoseconds(waited_nanoseconds),
        time(now_nanoseconds),
    )
    .to_nanoseconds()
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_screenshot_no_longer_waits(core: &CompositorCore, screenshot_id: u64) {
    core.screenshot_no_longer_waits(screenshot_id);
}

/// The rect of the drag image that the client shows over the outermost context that the context is nested in, and its
/// snapshot, with one reference that the caller takes over. Answers null where the client shows none there.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_drag_image_for_testing(
    core: &CompositorCore,
    web_content_client_id: u64,
    context_id: u64,
    rect: &mut FloatRect,
) -> *const PaintingSurface {
    let Some((image_rect, snapshot)) = core.drag_image_for_testing(
        WebContentClientId(web_content_client_id),
        CompositorContextId(context_id),
    ) else {
        return std::ptr::null();
    };
    *rect = image_rect;
    PaintingSurface::into_ffi(snapshot)
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_stack_preparation_completed(
    core: &CompositorCore,
    web_content_client_id: u64,
    context_id: u64,
    now_nanoseconds: i64,
) {
    core.stack_preparation_completed(
        WebContentClientId(web_content_client_id),
        CompositorContextId(context_id),
        time(now_nanoseconds),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_check_context_owner(
    core: &CompositorCore,
    context_id: u64,
    web_content_client_id: u64,
) -> ContextOwnerCheckResult {
    core.check_context_owner(
        CompositorContextId(context_id),
        WebContentClientId(web_content_client_id),
    )
}

/// Shared memory that the caller lends.
#[repr(C)]
pub struct FfiSharedMemory {
    descriptor: NativeHandle,
    size: u64,
}

impl FfiSharedMemory {
    /// # Safety
    ///
    /// The descriptor must be open.
    unsafe fn share(&self) -> AnonymousBuffer {
        // SAFETY: Guaranteed by the caller.
        unsafe { AnonymousBuffer::share_lent(self.descriptor, self.size) }
    }
}

/// Has the core decide when the still image that the client registered is decoded. The size of the pixels that it has is empty
/// for one without any. Answers false for pixels that no reduction of the image has.
///
/// # Safety
///
/// The caller must lend the encoded data for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_register_still_image(
    core: &CompositorCore,
    web_content_client_id: u64,
    image_id: u64,
    encoded_data: FfiSharedMemory,
    natural_size: IntSize,
    can_decode_at_reduced_sizes: bool,
    size_of_pixels: IntSize,
) -> bool {
    core.register_still_image(
        WebContentClientId(web_content_client_id),
        image_id,
        // SAFETY: Guaranteed by the caller.
        unsafe { encoded_data.share() },
        natural_size,
        can_decode_at_reduced_sizes,
        (size_of_pixels != IntSize::default()).then_some(size_of_pixels),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_unregister_encoded_image(
    core: &CompositorCore,
    web_content_client_id: u64,
    image_id: u64,
) {
    core.unregister_encoded_image(WebContentClientId(web_content_client_id), image_id);
}

/// Has the core move an animated image through its frames.
///
/// # Safety
///
/// The caller must lend the encoded data for the call. `first_frame` must point to a live `Gfx::DecodedImageFrame` of the size
/// of the image, and `start_time_nanoseconds` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_register_animated_image(
    core: &CompositorCore,
    web_content_client_id: u64,
    image_id: u64,
    encoded_data: FfiSharedMemory,
    first_frame: *const c_void,
    frame_durations_in_milliseconds: ak::Span<'_, u32>,
    loop_count: u32,
    start_time_nanoseconds: *const i64,
) {
    // SAFETY: Guaranteed by the caller.
    let (encoded_data, first_frame, start_time) = unsafe {
        (
            encoded_data.share(),
            ImageFrameHandle::retain(first_frame),
            start_time_nanoseconds.as_ref().copied(),
        )
    };
    let durations = frame_durations_in_milliseconds.as_slice().to_vec();
    let start_time = start_time.map(MonotonicTime::from_nanoseconds);
    core.register_animated_image(
        WebContentClientId(web_content_client_id),
        image_id,
        encoded_data,
        first_frame.size(),
        AnimatedImage::new(first_frame, durations, loop_count, start_time),
    );
}
