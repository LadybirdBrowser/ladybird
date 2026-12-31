/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a change of the selection of a document changes in the rest of the engine.

use core::ptr::NonNull;

use crate::dom::document_highlights::selection_changed as repaint_selection;
use crate::dom::editability::editing_host;
use crate::dom::element_visibility::update_relevance_to_the_user_of_selection;
use crate::dom::node_core::DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, range_boundary_points, set_is_associated_with_selection};
use crate::dom::selectionchange_event_dispatching::schedule_a_selectionchange_event;
use crate::dom::text_cursor::{cursor_moved, cursor_moved_and_blinks_anew, scroll_selection_focus_into_view};
use crate::editing::{document_editing, history};
use crate::html::focus::{focused_area, run_focusing_steps_for};
use crate::html::key_input::editing_follows_caret;
use crate::page;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// Has the selection of `document` be painted as it is now, and tells the editing state that follows it of the change.
fn note_selection_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    repaint_selection(main_thread, document);
    if editing_follows_caret(document) {
        page::queue_editing_tasks(document, document_editing::did_change_selection(document));
    }
}

fn selected_range_changed_steps(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    note_selection_changed(main_thread, document);
    cursor_moved_and_blinks_anew(main_thread, document);

    // https://w3c.github.io/selection-api/#selectionchange-event
    // When the selection is dissociated with its range, associated with a new range, or the associated range's boundary
    // point is mutated either by the user or the content script, the user agent must schedule a selectionchange event
    // on document.
    schedule_a_selectionchange_event(main_thread, document);

    // NB: A selection change ends typing coalescence in the editing history, like Blink closing its open typing
    //     command whenever the frame selection is set.
    history::selection_changed(main_thread, document);
}

/// Tells `document` that the boundary points of the range of its selection changed.
///
/// Allocates. Can update style and layout, and leaves the tree as it is.
pub(crate) fn selected_range_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    selected_range_changed_steps(main_thread, document);
    update_relevance_to_the_user_of_selection(main_thread, document, None);
}

/// Tells `document` that its selection left a shadow tree of the user agent for where script saw it all along, which is
/// why no selectionchange event is due.
///
/// Allocates. Can update style and layout, and leaves the tree as it is.
pub(crate) fn selection_left_user_agent_shadow_tree(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    document
        .document_core()
        .add_highlight_flags(DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE);
    note_selection_changed(main_thread, document);
    cursor_moved_and_blinks_anew(main_thread, document);
    history::selection_changed(main_thread, document);
    update_relevance_to_the_user_of_selection(main_thread, document, None);
}

/// Tells the rest of the engine that the range of the selection of `document` changed from `old_range` to `new_range`,
/// either of which may be none: the old range is no longer the selection's, and the new one is. This invalidates the
/// painted selection, schedules a selectionchange event, unsets the state and value overrides where a boundary point
/// changed, ends typing coalescence in the editing history, and focuses an editing host that the new range starts in.
///
/// Allocates, and can run script, as focusing an editing host fires events.
///
/// # Safety
///
/// The ranges must be live ones, which the caller keeps alive for the call.
pub(super) unsafe fn selection_range_changed(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    old_range: Option<NonNull<RangeCell>>,
    new_range: Option<NonNull<RangeCell>>,
) {
    // SAFETY: Guaranteed by the caller.
    let (old_range, new_range) = unsafe {
        (
            old_range.map(|range| range.as_ref()),
            new_range.map(|range| range.as_ref()),
        )
    };

    if let Some(range) = old_range
        && set_is_associated_with_selection(range, false)
    {
        // The range this selection painted through is no longer its range; take the highlight back.
        let ((start_node, _), _) = range_boundary_points(main_thread, range);
        let document = NodeRef::from(start_node).document();
        note_selection_changed(main_thread, document);

        // https://w3c.github.io/selection-api/#selectionchange-event
        // When the selection is dissociated with its range, the user agent must schedule a selectionchange event on
        // document. Association with a new range schedules it through that range's update.
        schedule_a_selectionchange_event(main_thread, document);
    }

    page::clear_active_find_in_page_match(main_thread, document);

    if let Some(range) = new_range {
        set_is_associated_with_selection(range, true);
        let ((start_node, _), _) = range_boundary_points(main_thread, range);
        let document = NodeRef::from(start_node).document();
        selected_range_changed_steps(main_thread, document);
    }

    // https://w3c.github.io/editing/docs/execCommand/#state-override
    // Whenever the number of ranges in the selection changes to something different, and whenever a boundary point of
    // the range at a given index in the selection changes to something different, the state override and value override
    // must be unset for every command.
    let points = |range: Option<&RangeCell>| {
        range.map(|range| {
            let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
            (
                (NodeRef::from(start_node), start_offset),
                (NodeRef::from(end_node), end_offset),
            )
        })
    };
    if points(old_range) != points(new_range) {
        history::reset_overrides(document);
    }

    let Some(new_range) = new_range else {
        // NB: Removing the selection ends typing coalescence in the editing history; changes to an associated range are
        //     handled in selected_range_changed_steps().
        history::selection_changed(main_thread, document);
        return;
    };

    // https://developer.mozilla.org/en-US/docs/Web/API/Selection#behavior_of_selection_api_in_terms_of_editing_host_focus_changes
    // AD-HOC: Focus editing host if the previous selection was outside of it. There seems to be no spec for this.
    let ((start_node, _), _) = range_boundary_points(main_thread, new_range);
    let new_editing_host = editing_host(main_thread, NodeRef::from(start_node));
    if let Some(new_editing_host) = new_editing_host.filter(|&host| focused_area(document) != Some(host)) {
        // FIXME: Determine and propagate the right focus trigger.
        run_focusing_steps_for(main_thread, new_editing_host);
    }
}

/// Tells the rest of the engine that the user moved or extended the selection of `document`: it restarts the blinking
/// of the cursor where `reset_cursor_blink_cycle` holds, repaints the cursor, and scrolls the focus of the selection
/// into view.
///
/// Brings layout up to date where that focus is in text. Runs no script, and leaves the tree as it is.
pub(crate) fn selection_moved_by_user(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    reset_cursor_blink_cycle: bool,
) {
    if reset_cursor_blink_cycle {
        cursor_moved_and_blinks_anew(main_thread, document);
    } else {
        cursor_moved(main_thread, document);
    }
    scroll_selection_focus_into_view(main_thread, document);
}
