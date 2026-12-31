/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the bindings do in a rendering update, see html/rendering_update.rs of libweb_rust.

use libjs_rust::api::Vm;
use libweb_rust::dom::bindings::ScriptHook;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::rendering_update::RenderingUpdateHooks;

use crate::css::document_media_query_lists::evaluate_media_queries_and_report_changes;
use crate::css::image_resources::remove_unused_image_resources;
use crate::dom::document::{CppDocument, document_of};
use crate::event_timing::event_timing::{dispatch_pending_event_timing_entries, has_pending_event_timing_entries};
use crate::html::animation_frame_callbacks::{has_animation_frame_callbacks, run_the_animation_frame_callbacks};
use crate::intersection_observer::document_intersection_observers::run_the_update_intersection_observations_steps;
use crate::page::media_elements::{
    release_video_frames_held_for_callbacks, run_the_video_frame_request_callbacks, sync_video_sink_ticking,
};
use crate::paint_timing::paint_timing::mark_paint_timing;
use crate::resize_observer::document_resize_observers::{
    broadcast_active_observations, gather_active_observations_at_depth, has_resize_observers,
};

fn document(node: &NodeCell) -> CppDocument {
    document_of(Vm::of_this_thread(), node)
}

pub(crate) const HOOKS: RenderingUpdateHooks = RenderingUpdateHooks {
    gather_active_observations_at_depth: ScriptHook::new(gather_active_observations_at_depth),
    broadcast_active_observations: ScriptHook::new(broadcast_active_observations),
    has_animation_frame_callbacks: |node| {
        document(node)
            .window()
            .is_some_and(|window| has_animation_frame_callbacks(&window))
    },
    has_resize_observers: |node| has_resize_observers(&document(node)),
    has_active_view_transition: |node| document(node).active_view_transition().is_some(),
    perform_pending_transition_operations: ScriptHook::new(|node| {
        document(node).perform_pending_transition_operations(Vm::of_this_thread());
    }),
    run_the_update_intersection_observations_steps: ScriptHook::new(|node, time, rendering_update_serial| {
        run_the_update_intersection_observations_steps(
            Vm::of_this_thread(),
            &document(node),
            time,
            rendering_update_serial,
        );
    }),
    sync_video_sink_ticking: ScriptHook::new(sync_video_sink_ticking),
    mark_paint_timing: ScriptHook::new(|node| {
        let document = document(node);
        // AD-HOC: Nothing is painted for a document whose initial paint is deferred until its fonts load.
        if !document.font_computer().should_defer_initial_paint() {
            mark_paint_timing(Vm::of_this_thread(), &document);
        }
    }),
    has_pending_event_timing_entries: |node| {
        document(node)
            .window()
            .is_some_and(|window| has_pending_event_timing_entries(Vm::of_this_thread(), &window))
    },
    dispatch_pending_event_timing_entries: ScriptHook::new(|node| {
        // 1. Let window be doc's relevant global object.
        // NB: The document is fully active, so its window is its relevant global object.
        if let Some(window) = document(node).window() {
            dispatch_pending_event_timing_entries(Vm::of_this_thread(), &window);
        }
    }),
    prepare_canvas_contexts_for_compositing: ScriptHook::new(|node| {
        document(node).page().prepare_canvas_contexts_for_compositing();
    }),
    remove_unused_image_resources: ScriptHook::new(|node| {
        remove_unused_image_resources(Vm::of_this_thread(), &document(node));
    }),
    set_fonts_are_pending_on_the_environment: ScriptHook::new(|node, is_pending| {
        document(node)
            .font_computer()
            .set_fonts_are_pending_on_the_environment(Vm::of_this_thread(), is_pending);
    }),
    evaluate_media_queries_and_report_changes: ScriptHook::new(|node| {
        evaluate_media_queries_and_report_changes(Vm::of_this_thread(), &document(node));
    }),
    run_the_video_frame_request_callbacks: ScriptHook::new(|node, now| {
        run_the_video_frame_request_callbacks(Vm::of_this_thread(), &document(node), now);
    }),
    release_video_frames_held_for_callbacks: ScriptHook::new(|node| {
        release_video_frames_held_for_callbacks(Vm::of_this_thread(), &document(node));
    }),
    run_the_animation_frame_callbacks: ScriptHook::new(|node, now| {
        if let Some(window) = document(node).window() {
            run_the_animation_frame_callbacks(Vm::of_this_thread(), &window, now);
        }
    }),
};
