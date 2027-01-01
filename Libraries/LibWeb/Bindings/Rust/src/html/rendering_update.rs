/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the bindings do in a rendering update, see html/rendering_update.rs of libweb_rust.

use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::rendering_update::RenderingUpdateHooks;

use crate::css::image_resources::remove_unused_image_resources;
use crate::dom::document::{CppDocument, document_of};
use crate::event_timing::event_timing::dispatch_pending_event_timing_entries;
use crate::intersection_observer::document_intersection_observers::run_the_update_intersection_observations_steps;
use crate::page::media_elements::sync_video_sink_ticking;
use crate::paint_timing::paint_timing::mark_paint_timing;
use crate::resize_observer::document_resize_observers::{
    broadcast_active_observations, gather_active_observations_at_depth,
};

fn document(node: &NodeCell) -> CppDocument {
    document_of(Vm::of_this_thread(), node)
}

pub(crate) const HOOKS: RenderingUpdateHooks = RenderingUpdateHooks {
    gather_active_observations_at_depth,
    broadcast_active_observations,
    has_active_view_transition: |node| document(node).active_view_transition().is_some(),
    perform_pending_transition_operations: |node| {
        document(node).perform_pending_transition_operations(Vm::of_this_thread());
    },
    run_the_update_intersection_observations_steps: |node, time, rendering_update_serial| {
        run_the_update_intersection_observations_steps(
            Vm::of_this_thread(),
            &document(node),
            time,
            rendering_update_serial,
        );
    },
    sync_video_sink_ticking,
    mark_paint_timing: |node| {
        let document = document(node);
        // AD-HOC: Nothing is painted for a document whose initial paint is deferred until its fonts load.
        if !document.font_computer().should_defer_initial_paint() {
            mark_paint_timing(Vm::of_this_thread(), &document);
        }
    },
    dispatch_pending_event_timing_entries: |node| {
        // 1. Let window be doc's relevant global object.
        // NB: The document is fully active, so its window is its relevant global object.
        if let Some(window) = document(node).window() {
            dispatch_pending_event_timing_entries(Vm::of_this_thread(), &window);
        }
    },
    prepare_canvas_contexts_for_compositing: |node| document(node).page().prepare_canvas_contexts_for_compositing(),
    remove_unused_image_resources: |node| remove_unused_image_resources(Vm::of_this_thread(), &document(node)),
    set_fonts_are_pending_on_the_environment: |node, is_pending| {
        document(node)
            .font_computer()
            .set_fonts_are_pending_on_the_environment(Vm::of_this_thread(), is_pending);
    },
};
