/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the compositor's logic for the C++ of the Compositor around it, which calls them from its event
//! loop only.

use crate::core::video_sinks::VideoSinks;
use crate::core::{CompositorCore, ContextOwnerCheckResult};
use crate::host::{FfiCompositorCoreHost, Host, WebContentClientId};
use crate::raster_host::{FfiRasterHost, RasterHost};
use crate::resources::Resources;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_client::messages::GpuDeviceReported;
use libcompositing_rust::ipc_types::{Gfx_DrmRenderNode, Gfx_GpuDeviceIdentity};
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
    let resources = Rc::new(Resources::default());
    // SAFETY: The caller keeps the hosts alive for as long as the core, and their entry points out of the core.
    let (host, raster_host) = unsafe {
        (
            Rc::new(Host::new(host, resources.clone())),
            RasterHost::new(raster_host, video_sinks.clone(), resources),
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
