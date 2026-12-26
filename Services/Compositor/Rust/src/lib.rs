/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scroll and input logic of the Compositor's contexts, and the routing of input between them.

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod async_scroll_update_outbox;
pub mod backing_stores;
pub mod canvas_2d_contexts;
mod canvas_2d_recordings;
pub mod canvas_activity;
mod canvas_capture;
mod canvas_surfaces;
pub mod client_work_queues;
pub mod context_scene;
pub mod context_state;
pub mod core;
pub mod cpp_object;
pub mod display_list_chunk_stores;
pub mod display_list_coverage_watch;
pub mod elastic_overscroll_controller;
pub mod ffi;
pub mod frame_inputs;
pub mod host;
pub mod hosted_connection;
pub mod input_event;
pub mod keyboard_scroll_controller;
mod layer_plan;
pub mod overlays;
pub mod prepared_web_content;
pub mod presenting;
pub mod raster_host;
pub mod remote_layers;
pub mod resources;
pub mod scroll_fling_controller;
pub mod scroll_snap_controller;
pub mod scrollbar_controller;
pub mod scrollers_in_use;
pub mod surfaces;
pub mod transforms_in_motion;
pub mod video_frame_ffi;
pub mod video_frame_holds;
pub mod video_presentation;
pub mod webgl;
pub mod wheel_gesture_routing;
pub mod window_server;

#[cfg(test)]
mod test_stubs;
