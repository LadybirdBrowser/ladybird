/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Steps 6 to 14 of updating the rendering, for all of docs. Step 16, for one doc of docs: its style and layout, and the
//! resize observations they answer. Then steps 17 to 23, for all of docs.
//! https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering

use crate::animations::animation_frame::update_animations_and_send_events;
use crate::animations::rendering_update::{
    EndsRenderingUpdate, document_has_associated_animations, run_pending_css_play_tasks,
};
use crate::animations::timeline_host::update_stale_timelines;
use crate::bindings_hooks::bindings_hooks;
use crate::css::scroll_state::snapshot_post_layout_state;
use crate::dom::anchor_visibility::determine_anchor_visibility;
use crate::dom::cssom_view::clamp_viewport_scroll_offset;
use crate::dom::cssom_view::run_the_scroll_steps;
use crate::dom::document::{
    UpdateLayoutReason, begin_layout_read, is_active, is_fully_active, layout_is_up_to_date,
    relative_high_resolution_time, request_rendering_update, update_layout,
};
use crate::dom::element_visibility::determine_content_visibility;
use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::fullscreen::run_the_fullscreen_steps;
use crate::dom::intersection_observation::intersection_observer_hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::scroll_hooks;
use crate::dom::top_layer::process_top_layer_removals;
use crate::dom::visual_viewport::{has_resize_steps_to_run, run_the_resize_steps};
use crate::html::content_viewport::report_content_navigable_viewports;
use crate::html::focus::{flush_autofocus_candidates, focus_fixup_rule_applies, focused_area, run_focus_fixup_rule};
use crate::html::marquee::run_marquee_frames;
use crate::html::navigable_container::{container_of_node_navigable, node_navigable};
use crate::html::text_control::{is_text_control, reveal_cursor_if_pending};
use crate::layout::layout_changes::{
    render_state_record_last_remembered_sizes, render_state_record_last_successful_position_options,
};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::ScriptHook;
use crate::stage::script_calls;

/// What the bindings do in a rendering update for a document.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct RenderingUpdateHooks {
    /// Gather active resize observations at the depth for the document. Runs no script.
    /// https://drafts.csswg.org/resize-observer-1/#gather-active-observations-h
    pub gather_active_observations_at_depth:
        ScriptHook<fn(document: &NodeCell, depth: usize, rendering_update_serial: u64)>,
    /// Broadcast active resize observations given the document, if it has any, and answers the depth of the shallowest
    /// target.
    /// https://drafts.csswg.org/resize-observer-1/#broadcast-active-resize-observations
    pub broadcast_active_observations: ScriptHook<fn(document: &NodeCell) -> Option<usize>>,
    /// Whether the map of animation frame callbacks of the document's window has any.
    pub has_animation_frame_callbacks: fn(document: &NodeCell) -> bool,
    pub has_resize_observers: fn(document: &NodeCell) -> bool,
    /// Whether the document has an active view transition.
    pub has_active_view_transition: fn(document: &NodeCell) -> bool,
    /// https://drafts.csswg.org/css-view-transitions-1/#perform-pending-transition-operations
    pub perform_pending_transition_operations: ScriptHook<fn(document: &NodeCell)>,
    /// Run the update intersection observations steps for the document, in the rendering update with the serial number.
    /// https://www.w3.org/TR/intersection-observer/#run-the-update-intersection-observations-steps
    pub run_the_update_intersection_observations_steps:
        ScriptHook<fn(document: &NodeCell, time: f64, rendering_update_serial: u64)>,
    /// Decides for each media element of the pages of the active ones of the documents whether its video sink ticks, now
    /// that the documents are laid out.
    pub sync_video_sink_ticking: ScriptHook<fn(laid_out_documents: &[NodeRef])>,
    /// Mark paint timing for the document, unless its initial paint is deferred.
    /// https://w3c.github.io/paint-timing/#mark-paint-timing
    pub mark_paint_timing: ScriptHook<fn(document: &NodeCell)>,
    /// Whether dispatching the pending Event Timing entries of the document would deliver anything to script.
    pub has_pending_event_timing_entries: fn(document: &NodeCell) -> bool,
    /// https://w3c.github.io/event-timing/#dispatch-pending-event-timing-entries
    pub dispatch_pending_event_timing_entries: ScriptHook<fn(document: &NodeCell)>,
    /// Has the canvas elements of the page of the document present what was drawn into them.
    pub prepare_canvas_contexts_for_compositing: ScriptHook<fn(document: &NodeCell)>,
    /// Removes the CSS image resources of the document whose last user left before this update, and that the update gave
    /// no new user.
    pub remove_unused_image_resources: ScriptHook<fn(document: &NodeCell)>,
    /// https://drafts.csswg.org/css-font-loading/#fontfaceset-pending-on-the-environment
    pub set_fonts_are_pending_on_the_environment: ScriptHook<fn(document: &NodeCell, is_pending: bool)>,
    /// https://drafts.csswg.org/cssom-view/#evaluate-media-queries-and-report-changes
    pub evaluate_media_queries_and_report_changes: ScriptHook<fn(document: &NodeCell)>,
    /// Run the video frame request callbacks of each video element of the document.
    /// https://wicg.github.io/video-rvfc/#run-the-video-frame-request-callbacks
    pub run_the_video_frame_request_callbacks: ScriptHook<fn(document: &NodeCell, now: f64)>,
    /// Lets go of the frames that the video elements of the document held for these callbacks.
    pub release_video_frames_held_for_callbacks: ScriptHook<fn(document: &NodeCell)>,
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#run-the-animation-frame-callbacks
    pub run_the_animation_frame_callbacks: ScriptHook<fn(document: &NodeCell, now: f64)>,
}

/// Most of the hooks can run script.
pub(super) fn rendering_update_hooks(_: &mut MainThread<'_>) -> &'static RenderingUpdateHooks {
    &bindings_hooks().rendering_update
}

/// Whether step 4 removes `document`, whose updated rendering would have no visible effect.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_updating_the_rendering_is_unnecessary(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    let hooks = rendering_update_hooks(&mut main_thread);
    // NB: Nothing of a document whose navigable container isn't being rendered (e.g. a display: none iframe) can be
    //     seen. Its animations, observers, media query lists and last resize still report through the steps below,
    //     so keep a document that has any of them to report.
    container_of_node_navigable(document).is_some_and(|container| !container.cpp_flags().has_layout_box())
        && !(hooks.has_animation_frame_callbacks)(document.cell())
        && !document_has_associated_animations(document)
        && !(intersection_observer_hooks(&mut main_thread).has_observers)(document.cell())
        && !(hooks.has_resize_observers)(document.cell())
        && !document.document_core().needs_media_query_list_evaluation()
        && !has_resize_steps_to_run(&mut main_thread, document)
}

/// Runs step 16 for `document`, in the rendering update with the serial number `update_serial`. Can run script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_style_and_layout_for_rendering(
    document: EntryNode<'_>,
    update_serial: u64,
    skips_rows_enrolled_since_last_record: bool,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let main_thread = &mut main_thread;

    // 1. Let resizeObserverDepth be 0.
    let mut resize_observer_depth = 0;

    // https://github.com/whatwg/html/pull/11613
    // AD-HOC: Let didRunSnapshotPostLayoutStateSteps be false.
    let mut did_run_snapshot_post_layout_state_steps = false;

    // AD-HOC: Whether the update lays out again for contents that start to show, which it does once.
    let mut lays_out_shown_contents = true;

    // AD-HOC: Whether the update lays out again for boxes that hide with their default anchor, which it does once.
    let mut lays_out_boxes_hidden_with_their_anchor = true;

    // 2. While true:
    loop {
        // 1. Recalculate styles and update layout for doc.
        // NOTE: Recalculation of styles is handled by update_layout()
        let (host, read) = begin_layout_read(document);
        update_layout(main_thread, document, UpdateLayoutReason::HTMLEventLoopRenderingUpdate);

        // AD-HOC: Script that ran earlier in this rendering update may have spun the event loop (e.g. with a
        //         synchronous XHR) and run tasks that stopped document from being actively rendered, for example
        //         by detaching it from its navigable after its iframe was removed. update_layout() is a no-op for
        //         such documents, which can leave them without a paint tree, so skip the rest of this step.
        if !is_active(document) {
            break;
        }

        // Clamp viewport scroll offset to valid range after layout, in case the
        // scrollable overflow area has shrunk (e.g. after a viewport size change).
        clamp_viewport_scroll_offset(main_thread, document);

        // AD-HOC: A user scroll gesture that ended while layout was out of date could not select the snap
        //         position it ends at, so it does now.
        (scroll_hooks::hooks()
            .snap_user_scroll_gestures_that_awaited_layout
            .get(main_thread))(document.cell());

        // https://github.com/whatwg/html/pull/11613
        // AD-HOC: If didRunSnapshotPostLayoutStateSteps is false:
        if !did_run_snapshot_post_layout_state_steps {
            // 1. Run snapshot post-layout state steps for doc.
            // NB: The state these steps snapshot is what scroll-state() container queries read. The content-visibility
            //     steps below are part of them in that change, but they stay where they are until it lands.
            let snapshotted_state_changed = snapshot_post_layout_state(main_thread, document, read, false);

            // 2. Set didRunSnapshotPostLayoutStateSteps to true.
            did_run_snapshot_post_layout_state_steps = true;

            // 3. If any snapshotted state changed, then continue.
            if snapshotted_state_changed {
                continue;
            }
        }

        // AD-HOC: Set didRunSnapshotPostLayoutStateSteps to false.
        did_run_snapshot_post_layout_state_steps = false;

        // NB: determine_content_visibility() takes steps 2 and 3.
        // 4. If hadInitialVisibleContentVisibilityDetermination is true, then continue.
        if determine_content_visibility(main_thread, document, read, &mut lays_out_shown_contents) {
            continue;
        }

        // https://drafts.csswg.org/css-anchor-position-1/#position-visibility
        // AD-HOC: Boxes that hide with a default anchor that is clipped or scrolled out of view are laid out again.
        if determine_anchor_visibility(
            main_thread,
            document,
            read,
            &mut lays_out_boxes_hidden_with_their_anchor,
        ) {
            continue;
        }

        // 5. Gather active resize observations at depth resizeObserverDepth for doc.
        (rendering_update_hooks(main_thread)
            .gather_active_observations_at_depth
            .get(main_thread))(document.cell(), resize_observer_depth, update_serial);

        // https://drafts.csswg.org/css-sizing-4/#last-remembered
        // At the time that ResizeObserver events are determined and delivered, elements with auto in
        // contain-intrinsic-size record their last remembered size.
        // NB: The sizes are recorded before any ResizeObserver callback runs, which may already make an element skip
        //     its contents.
        render_state_record_last_remembered_sizes(host, skips_rows_enrolled_since_last_record);

        // 6. If doc has active resize observations:
        // 1. Set resizeObserverDepth to the result of broadcasting active resize observations given doc.
        if let Some(depth) = (rendering_update_hooks(main_thread)
            .broadcast_active_observations
            .get(main_thread))(document.cell())
        {
            resize_observer_depth = depth;

            // 2. Continue.
            continue;
        }

        // https://drafts.csswg.org/css-anchor-position-1/#last-successful-position-option
        // At the time that ResizeObserver events are determined and delivered, the box must record the last
        // successful position option.
        render_state_record_last_successful_position_options(host);

        // 7. Otherwise, break.
        break;
    }

    // FIXME: 3. If doc has skipped resize observations, then deliver resize loop error given doc.

    // https://drafts.csswg.org/scroll-animations-1/#event-loop
    // During step 7.14.1 of the HTML Processing Model, any created scroll progress timelines or view progress
    // timelines are collected into a stale timelines set. After step 7.14 if any timelines' named timeline ranges
    // have changed, these timelines are added to the stale timelines set. If there are any stale timelines they now
    // update their current time and associated ranges, the set of stale timelines is cleared and we run an additional
    // step to recalculate styles and update layout.

    // AD-HOC: This was step 7.14.1 at the time the CSS web-animations spec was written, but it has since been
    //         moved, see https://github.com/w3c/csswg-drafts/issues/12120
    update_stale_timelines(main_thread, document);
}

/// What a rendering update knows of a document that it renders.
#[repr(C)]
pub struct RenderedDocument {
    /// Whether script of the document ran beside the update as it flew.
    script_ran_beside: bool,
    /// Whether the update flew, and the document had no view transition as it began to.
    had_no_view_transition_in_flight: bool,
}

/// How the steps after style and layout take the layout of the documents.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TakenLayout {
    /// Up to date.
    UpToDate,
    /// As the update's layout that flew left it, whatever was written since.
    AsItFlew,
}

script_calls! {
    /// Runs the scrolls of the navigable of the document that wait for a rendering update.
    fn web_html_run_scrolls_for_rendering_update(document: RawNodeRef);
    /// Runs the scrolls that a pointer held at an edge, or a press of the middle button, goes on with.
    fn web_page_run_auto_scrolls(document: RawNodeRef, frame_timestamp: f64);
    /// Updates the animations of the documents of SVG images that asked for a frame since the last update.
    fn web_html_update_animations_of_decoded_svg_documents(frame_timestamp: f64);
    /// Follows a style that the update applied to what the pointer is over.
    fn web_page_update_hover_after_rendering_update(document: RawNodeRef);
    /// Presents the next frame of the navigable of the document, if it has anything new to show.
    fn web_html_paint_in_rendering_update(document: RawNodeRef, lays_out_first: bool);
}

/// `frame_timestamp` relative to the time origin of `document`.
fn relative_frame_timestamp(document: NodeRef, frame_timestamp: f64) -> f64 {
    // INTEROP: A compositor timestamp may describe a display tick immediately before a newly created document's
    //          time origin. Keep document-relative rendering timestamps within the DOMHighResTimeStamp domain.
    relative_high_resolution_time(document, frame_timestamp).max(0.0)
}

/// Runs steps 6 to 14 of updating the rendering for `docs`, of which `last_document` is the last, in the update that
/// renders at `frame_timestamp`. Can run script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_the_rendering_before_style_and_layout(
    last_document: EntryNode<'_>,
    docs: ak::Span<'_, &LentNode>,
    frame_timestamp: f64,
) {
    let (mut main_thread, _) = last_document.enter_to_run_script();
    let main_thread = &mut main_thread;
    let hooks = rendering_update_hooks(main_thread);
    // NB: The caller roots the documents.
    let docs: Vec<NodeRef> = docs.as_slice().iter().map(|doc| doc.hold(main_thread)).collect();

    // AD-HOC: A style sheet link only holds the first rendering of its document, see
    //         stylesheet_linked_resource_fetch_setup_steps() in html/link.rs.
    for document in &docs {
        document.document_core().set_has_been_rendered();
    }

    // FIXME: 6. For each doc of docs, reveal doc.

    // 7. For each doc of docs, flush autofocus candidates for doc if its node navigable is a top-level traversable.
    for &document in &docs {
        if node_navigable(document).is_some_and(|navigable| navigable.is_top_level_traversable()) {
            flush_autofocus_candidates(main_thread, document);
        }
    }

    // 8. For each doc of docs, run the resize steps for doc. [CSSOMVIEW]
    for &document in &docs {
        run_the_resize_steps(main_thread, document);
    }

    // 9. For each doc of docs, run the scroll steps for doc. [CSSOMVIEW]
    for &document in &docs {
        // SAFETY: The document is live.
        unsafe { web_html_run_scrolls_for_rendering_update(main_thread, document) };
        // AD-HOC: A text control that script edited reveals its cursor now, once for all of the edits. See the note
        //         at reveal_cursor_if_pending() in html/text_control.rs.
        if let Some(text_control) = focused_area(document).filter(is_text_control) {
            reveal_cursor_if_pending(main_thread, text_control);
        }
        // AD-HOC: Process auto-scroll ticks before dispatching scroll events. This is tied to the rendering update to
        //         ensure exactly one auto-scroll tick per frame.
        // SAFETY: The document is live.
        unsafe { web_page_run_auto_scrolls(main_thread, document, frame_timestamp) };
        run_the_scroll_steps(main_thread, document);
    }

    // 10. For each doc of docs, evaluate media queries and report changes for doc. [CSSOMVIEW]
    for document in &docs {
        (hooks.evaluate_media_queries_and_report_changes.get(main_thread))(document.cell());
    }

    // 11. For each doc of docs, update animations and send events for doc, passing in relative high resolution time given frameTimestamp and doc's relevant global object as the timestamp [WEBANIMATIONS]
    for &document in &docs {
        let now = relative_frame_timestamp(document, frame_timestamp);
        update_animations_and_send_events(main_thread, document, now);
    }

    // AD-HOC: The documents of SVG images aren't in docs, but their animations run as the rendering updates. Running
    //         animations keep asking for frames, so only the documents that asked since the last update need it.
    // SAFETY: The call is made on the main thread.
    unsafe { web_html_update_animations_of_decoded_svg_documents(main_thread, frame_timestamp) };

    // AD-HOC: Marquee elements move their contents in each rendering update, as animations do.
    for &document in &docs {
        run_marquee_frames(
            main_thread,
            document,
            relative_frame_timestamp(document, frame_timestamp),
        );
    }

    // 12. For each doc of docs, run the fullscreen steps for doc. [FULLSCREEN]
    for &document in &docs {
        run_the_fullscreen_steps(main_thread, document);
    }

    // FIXME: 13. For each doc of docs, if the user agent detects that the backing storage associated with a CanvasRenderingContext2D or an OffscreenCanvasRenderingContext2D, context, has been lost, then it must run the context lost steps for each such context:

    // https://wicg.github.io/video-rvfc/#video-rvfc-rendering-step
    // For each fully active Document in docs, for each associated video element for that Document, run the video
    // frame request callbacks passing now as the timestamp.
    for &document in &docs {
        let now = relative_frame_timestamp(document, frame_timestamp);
        (hooks.run_the_video_frame_request_callbacks.get(main_thread))(document.cell(), now);
    }

    // 14. For each doc of docs, run the animation frame callbacks for doc, passing in the relative high resolution time given frameTimestamp and doc's relevant global object as the timestamp.
    for &document in &docs {
        let now = relative_frame_timestamp(document, frame_timestamp);
        (hooks.run_the_animation_frame_callbacks.get(main_thread))(document.cell(), now);
    }

    // AD-HOC: Captures in this update's video frame and animation frame callbacks draw the frame that the video frame
    //         callbacks' metadata described. Later captures draw whatever frame is presented then.
    for document in &docs {
        (hooks.release_video_frames_held_for_callbacks.get(main_thread))(document.cell());
    }
}

/// Observes the intersections of `document` in the rendering update with the serial number `update_serial`, which
/// renders at `frame_timestamp`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_observe_intersections(document: EntryNode<'_>, frame_timestamp: f64, update_serial: u64) {
    let (mut main_thread, document) = document.enter_to_run_script();
    observe_intersections(&mut main_thread, document, frame_timestamp, update_serial);
}

fn observe_intersections(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    frame_timestamp: f64,
    update_serial: u64,
) {
    let now = relative_frame_timestamp(document, frame_timestamp);
    (rendering_update_hooks(main_thread)
        .run_the_update_intersection_observations_steps
        .get(main_thread))(document.cell(), now, update_serial);
}

/// Tells the FontFaceSet of `document` whether it is pending on the environment, as the rendering update ends. Can run
/// script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_whether_fonts_are_pending_on_the_environment(
    document: EntryNode<'_>,
    taken_layout: TakenLayout,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    update_whether_fonts_are_pending_on_the_environment(&mut main_thread, document, taken_layout);
}

fn update_whether_fonts_are_pending_on_the_environment(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    taken_layout: TakenLayout,
) {
    with_temporary_execution_context(main_thread, document, |main_thread| {
        // https://drafts.csswg.org/css-font-loading/#fontfaceset-pending-on-the-environment
        // A FontFaceSet is pending on the environment if any of the following are true:
        // - the document is still loading
        // - the document has pending stylesheet requests
        // - the document has pending layout operations which might cause the user agent to request a font, or which depend on recently-loaded fonts
        let core = document.document_core();
        let is_pending = core.readiness() == DocumentReadyState::Loading
            || core.number_of_pending_style_sheet_requests().get() > 0
            || (taken_layout == TakenLayout::UpToDate && !layout_is_up_to_date(document));
        (rendering_update_hooks(main_thread)
            .set_fonts_are_pending_on_the_environment
            .get(main_thread))(document.cell(), is_pending);
    });
}

/// Runs steps 17 to 23 of updating the rendering, once step 16 has laid out every doc of `docs`, of which
/// `last_document` is the last. `rendered` has what the update knows of each of them. Can run script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_the_rendering_after_style_and_layout(
    last_document: EntryNode<'_>,
    docs: ak::Span<'_, &LentNode>,
    rendered: ak::Span<'_, RenderedDocument>,
    frame_timestamp: f64,
    update_serial: u64,
    taken_layout: TakenLayout,
    observed_intersections_in_flight: bool,
) {
    let (mut main_thread, _) = last_document.enter_to_run_script();
    let main_thread = &mut main_thread;
    let hooks = rendering_update_hooks(main_thread);
    let rendered = rendered.as_slice();
    // NB: The caller roots the documents.
    let docs: Vec<NodeRef> = docs.as_slice().iter().map(|doc| doc.hold(main_thread)).collect();
    assert_eq!(docs.len(), rendered.len());

    // AD-HOC: The CSS animations and transitions the style updates of step 16 began render their first frame in this
    //         update, which makes them ready (https://drafts.csswg.org/web-animations-1/#ready): their pending play
    //         tasks run at its time, and the layout of step 19 samples them from there. Left pending until the next
    //         update, they would not run in the tasks before it, beside which the render clock ticks a document's
    //         running animations, and they would start later than the ones that do by however late that update comes.
    //         A transition the compositor may run stays pending, as it keeps the time of its style change event to
    //         start at.
    for &document in &docs {
        run_pending_css_play_tasks(main_thread, document, EndsRenderingUpdate::Yes);
    }

    // 17. For each doc of docs, if the focused area of doc is not a focusable area, then run the focusing steps for doc's viewport, and set doc's relevant global object's navigation API's focus changed during ongoing navigation to false.
    for (&document, rendered) in docs.iter().zip(rendered) {
        // AD-HOC: Script that ran beside a rendering update in flight comes after the whole of it. The update holds the
        //         tasks of a doc whose focused area it may have to fix up, so what needs a fixup now is what the script
        //         focused, or made unfocusable: the next rendering update fixes that up. So it does where the layout
        //         that flew hid the focused area, as a container query may, since the fixup fires events and the
        //         document reads as that layout left it here. That update always follows then, and whether the fixup
        //         applies is not asked: the answer updates style, which takes in what the script wrote.
        if !is_fully_active(document)
            || taken_layout == TakenLayout::AsItFlew
            || !focus_fixup_rule_applies(main_thread, document)
        {
            continue;
        }
        if rendered.script_ran_beside {
            request_rendering_update(document);
            continue;
        }
        with_temporary_execution_context(main_thread, document, |main_thread| {
            run_focus_fixup_rule(main_thread, document);
        });
    }

    // 18. For each doc of docs, perform pending transition operations for doc. [CSSVIEWTRANSITIONS]
    for (&document, rendered) in docs.iter().zip(rendered) {
        // AD-HOC: Script that ran earlier in this rendering update, or beside it, may have detached document from its
        //         navigable, as in step 16. Nothing is captured of it anymore.
        if !is_active(document) {
            continue;
        }
        // AD-HOC: A view transition that a doc did not have as the update began to fly is that of script beside it, which
        //         comes after the whole of the update: the next rendering update captures the doc, with what the script
        //         wrote. The script may be that of another doc, whose tasks the update did not hold.
        if rendered.had_no_view_transition_in_flight {
            if (hooks.has_active_view_transition)(document.cell()) {
                request_rendering_update(document);
            }
            continue;
        }
        (hooks.perform_pending_transition_operations.get(main_thread))(document.cell());
    }

    // 19. For each doc of docs, run the update intersection observations steps for doc, passing in the relative high resolution time given now and doc's relevant global object as the timestamp. [INTERSECTIONOBSERVER]
    for &document in &docs {
        // AD-HOC: Script that ran earlier in this rendering update may have detached document from its navigable, as
        //         in step 16. Its layout and paint state stay behind, but nothing is rendered for it anymore.
        if !is_active(document) {
            continue;
        }

        // NB: Layout may have been invalidated by previous steps (e.g. view transitions at step 18).
        //     Re-run layout here since intersection observations need up-to-date geometry.
        update_layout(main_thread, document, UpdateLayoutReason::HTMLEventLoopRenderingUpdate);

        // NB: A layout that flew is observed as it flew, which may have been done before script's writes reached it.
        if !observed_intersections_in_flight {
            observe_intersections(main_thread, document, frame_timestamp, update_serial);
        }

        // AD-HOC: The hover and the cursor follow a style the update applied to what the pointer is over.
        if taken_layout == TakenLayout::UpToDate {
            // SAFETY: The document is live.
            unsafe { web_page_update_hover_after_rendering_update(main_thread, document) };
        }
    }

    // AD-HOC: Whether a video sink is ticked depends on whether the element would be painted, which is only known once
    //         layout is settled, so it is decided here rather than at the points that invalidate it. A page's media
    //         elements live in any of its documents, so this waits until step 19 has laid out every one of them: a task
    //         that ran beside a later document's frame in flight may have left an earlier document's layout stale.
    (hooks.sync_video_sink_ticking.get(main_thread))(&docs);

    // FIXME: 20. For each doc of docs, record rendering time for doc given unsafeStyleAndLayoutStartTime.

    // 21. For each doc of docs, mark paint timing for doc.
    for &document in &docs {
        // AD-HOC: Script that ran earlier in this rendering update may have detached document from its navigable, as
        //         in step 16. Nothing is rendered for it anymore.
        if is_active(document) {
            (hooks.mark_paint_timing.get(main_thread))(document.cell());
        }
    }

    // https://w3c.github.io/event-timing/#sec-modifications-HTML
    // For each fully active Document in docs, invoke the algorithm to dispatch pending Event Timing entries for that
    // Document.
    for &document in &docs {
        if is_fully_active(document) {
            (hooks.dispatch_pending_event_timing_entries.get(main_thread))(document.cell());
        }
    }

    // AD-HOC: Flush dirty canvas contexts in documents' pages after callbacks
    // have had a chance to update them, and before painting snapshots the frame.
    for &document in &docs {
        (hooks.prepare_canvas_contexts_for_compositing.get(main_thread))(document.cell());
    }

    // 22. For each doc of docs, update the rendering or user interface of doc and its node navigable to reflect the current state.
    for &document in docs.iter().rev() {
        // SAFETY: The document is live.
        unsafe { web_html_paint_in_rendering_update(main_thread, document, taken_layout == TakenLayout::UpToDate) };
    }

    // AD-HOC: Any scroll or layout of a document between a navigable container and its local root moves the rect the
    //         UI process routes input over the container's content navigable by. Report the rects of the containers
    //         in docs, whose layout is up to date along with that of every document above them.
    for &document in &docs {
        report_content_navigable_viewports(main_thread, document);
    }

    // 23. For each doc of docs, process top layer removals given doc.
    for &document in &docs {
        process_top_layer_removals(main_thread, document);
    }

    // AD-HOC: The CSS image resources whose last user left before this update, and that the update gave no new user,
    //         go now. See CssImageResources::note_unused() in Bindings/Rust/src/css/image_resources.rs.
    for &document in &docs {
        (hooks.remove_unused_image_resources.get(main_thread))(document.cell());
    }

    // NB: Where the update's layout flew, this runs once the docs no longer read as that layout left them: a FontFaceSet
    //     that stops being pending on the environment resolves its ready promise, whose reactions run script that may
    //     write to the docs and read their layout.
    if taken_layout == TakenLayout::UpToDate {
        for &document in &docs {
            update_whether_fonts_are_pending_on_the_environment(main_thread, document, taken_layout);
        }
    }
}
