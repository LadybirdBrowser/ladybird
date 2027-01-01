/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Step 16 of updating the rendering, for one doc of docs: its style and layout, and the resize observations they
//! answer.
//! https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering

use crate::animations::timeline_host::update_stale_timelines;
use crate::bindings_hooks::bindings_hooks;
use crate::css::scroll_state::snapshot_post_layout_state;
use crate::dom::document::{UpdateLayoutReason, begin_layout_read, is_active, update_layout};
use crate::dom::element_visibility::determine_content_visibility;
use crate::dom::entry_node::EntryNode;
use crate::dom::flown_layout::clamp_viewport_scroll_offset;
use crate::dom::node::NodeCell;
use crate::dom::scroll_hooks;
use crate::layout::layout_changes::{
    render_state_record_last_remembered_sizes, render_state_record_last_successful_position_options,
};
use crate::stage::MainThread;

/// What the resize observers of a document do in its rendering update.
pub struct ResizeObserverHooks {
    /// Gather active resize observations at the depth for the document. Runs no script.
    /// https://drafts.csswg.org/resize-observer-1/#gather-active-observations-h
    pub gather_active_observations_at_depth: fn(document: &NodeCell, depth: usize, rendering_update_serial: u64),
    /// Broadcast active resize observations given the document, if it has any, and answers the depth of the shallowest
    /// target.
    /// https://drafts.csswg.org/resize-observer-1/#broadcast-active-resize-observations
    pub broadcast_active_observations: fn(document: &NodeCell) -> Option<usize>,
}

fn resize_observer_hooks(_: &mut MainThread<'_>) -> &'static ResizeObserverHooks {
    &bindings_hooks().resize_observers
}

/// Runs step 16 for `document`, in the rendering update with the serial number `update_serial`. Can run script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_style_and_layout_for_rendering(
    document: EntryNode<'_>,
    update_serial: u64,
    skips_rows_enrolled_since_last_record: bool,
) {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;

    // 1. Let resizeObserverDepth be 0.
    let mut resize_observer_depth = 0;

    // https://github.com/whatwg/html/pull/11613
    // AD-HOC: Let didRunSnapshotPostLayoutStateSteps be false.
    let mut did_run_snapshot_post_layout_state_steps = false;

    // AD-HOC: Whether the update lays out again for contents that start to show, which it does once.
    let mut lays_out_shown_contents = true;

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
        clamp_viewport_scroll_offset(document);

        // AD-HOC: A user scroll gesture that ended while layout was out of date could not select the snap
        //         position it ends at, so it does now.
        (scroll_hooks::hooks().snap_user_scroll_gestures_that_awaited_layout)(document.cell());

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

        // 5. Gather active resize observations at depth resizeObserverDepth for doc.
        (resize_observer_hooks(main_thread).gather_active_observations_at_depth)(
            document.cell(),
            resize_observer_depth,
            update_serial,
        );

        // https://drafts.csswg.org/css-sizing-4/#last-remembered
        // At the time that ResizeObserver events are determined and delivered, elements with auto in
        // contain-intrinsic-size record their last remembered size.
        // NB: The sizes are recorded before any ResizeObserver callback runs, which may already make an element skip
        //     its contents.
        render_state_record_last_remembered_sizes(host, skips_rows_enrolled_since_last_record);

        // 6. If doc has active resize observations:
        // 1. Set resizeObserverDepth to the result of broadcasting active resize observations given doc.
        if let Some(depth) = (resize_observer_hooks(main_thread).broadcast_active_observations)(document.cell()) {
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
