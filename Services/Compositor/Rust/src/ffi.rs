/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the compositor's logic for the C++ of the Compositor around it, which calls them from its event
//! loop only.

use crate::core::animated_image::AnimatedImage;
use crate::core::video_sinks::VideoSinks;
use crate::core::{CompositorCore, ContextOwnerCheckResult};
use crate::host::{FfiCompositorCoreHost, Host, WebContentClientId};
use crate::raster_host::{FfiRasterHost, NativeHandle, RasterHost};
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_client::messages::GpuDeviceReported;
use libcompositing_rust::ipc_types::{Gfx_DrmRenderNode, Gfx_GpuDeviceIdentity};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::rc::Rc;

fn time(nanoseconds: i64) -> MonotonicTime {
    MonotonicTime::from_nanoseconds(nanoseconds)
}

/// # Safety
///
/// `host.host` and `raster_host.host` must outlive the core, and none of their entry points may call back into the
/// core, but for the one that handles a message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_create(
    host: FfiCompositorCoreHost,
    raster_host: FfiRasterHost,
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
    CompositorCore::create(host, raster_host, video_sinks, scrollbars_always_shown, has_gpu)
}

/// # Safety
///
/// `core` must be a core from `compositor_core_create` that nothing uses afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_destroy(core: *mut CompositorCore) {
    // SAFETY: The caller hands over the core `compositor_core_create` made.
    drop(unsafe { Box::from_raw(core) });
}

/// Takes over the connection to the Browser that the process was started with, and tells the Browser of the GPU: its
/// identity, which is empty where it has none to tell, and its render node. Answers false, and says why, without one.
///
/// # Safety
///
/// `core` must be the core from `compositor_core_create`, which is there for as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_core_connect_to_browser(
    core: *mut CompositorCore,
    mach_server_name: ak::Span<'_, u8>,
    gpu_device_identity: ak::Span<'_, u8>,
    has_render_node: bool,
    render_node_major: u32,
    render_node_minor: u32,
) -> bool {
    let identity = gpu_device_identity.as_slice();
    let gpu_device = GpuDeviceReported {
        identity: (!identity.is_empty()).then(|| Gfx_GpuDeviceIdentity {
            bytes: identity.to_vec(),
        }),
        render_node: has_render_node.then_some(Gfx_DrmRenderNode {
            major: render_node_major,
            minor: render_node_minor,
        }),
    };
    let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
    // SAFETY: The caller keeps the core, which C++ calls into on turns of the event loop only.
    let result = unsafe { CompositorCore::connect_to_browser(core, &mach_server_name, gpu_device) };
    if let Err(error) = &result {
        ak::warnln!("Compositor: {error}");
    }
    result.is_ok()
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

#[unsafe(no_mangle)]
pub extern "C" fn compositor_core_timer_fired(core: &CompositorCore, timer_number: u64, now_nanoseconds: i64) {
    core.timer_fired(timer_number, MonotonicTime::from_nanoseconds(now_nanoseconds));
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
