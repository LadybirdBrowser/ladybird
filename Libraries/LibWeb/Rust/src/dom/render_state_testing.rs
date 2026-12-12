/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What tests ask of the render state of a document through Internals: its traces, and switches of its layout.

use crate::dom::cssom_view::{forced_read, host_of};
use crate::dom::node::NodeCell;
use crate::render_state::DocumentHost;
use crate::stage::OnMainThread;

/// Answers `ask` of the host of the render state of `document`, or the default for a document a style engine does not
/// track.
fn with_host<R: Default>(cx: impl OnMainThread, document: &NodeCell, ask: impl FnOnce(&DocumentHost) -> R) -> R {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    host_of(&main_thread, document).map_or_else(R::default, ask)
}

/// Makes the layout passes of `document` lay out in parallel where they can.
pub fn force_parallel_layout(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::layout::layout_changes::force_parallel_layout);
}

/// Makes the layout passes of `document` check each layout they reuse against a fresh one.
pub fn verify_reused_layouts(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::layout::layout_changes::verify_reused_layouts);
}

/// Makes the render state of `document` panic answering this call.
pub fn panic_render_state(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::render_state::devtools::panic_for_testing);
}

/// What the layout passes of `document` traced since the trace began, which the trace forgets.
pub fn take_layout_trace(cx: impl OnMainThread, document: &NodeCell) -> String {
    with_host(cx, document, |host| {
        crate::layout::trace::take_layout_trace(host, forced_read())
    })
}

/// Starts or stops tracing the display list recordings of `document`.
pub fn set_recording_trace_enabled(cx: impl OnMainThread, document: &NodeCell, enabled: bool) {
    with_host(cx, document, |host| {
        crate::painting::paint_changes::set_recording_trace_enabled(host, enabled);
    });
}

/// The traces of the display list recordings of `document`, which it forgets.
pub fn take_recording_traces(cx: impl OnMainThread, document: &NodeCell) -> String {
    with_host(cx, document, crate::painting::ffi::take_recording_traces)
}

/// Traces the updates of the visual context tree of `document`.
pub fn begin_visual_context_trace(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::painting::paint_changes::begin_visual_context_trace);
}
