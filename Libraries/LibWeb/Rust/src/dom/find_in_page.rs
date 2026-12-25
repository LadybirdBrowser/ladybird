/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Searching a document for text, for find-in-page and for Window.find(), and the find-in-page matches it highlights.
//! https://html.spec.whatwg.org/multipage/interaction.html#find-in-page
//!
//! The page keeps the query and which match is the active one, see page/find_in_page.rs of libweb_bindings_rust.

use core::ptr::NonNull;

use libgc_api::ForeignCellRoot;

use super::bindings::{main_thread, main_thread_and_node};
use super::cssom_view::host_of;
use super::document::{UpdateLayoutReason, is_fully_active, update_layout};
use super::document_highlights;
use super::hooks;
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::range::{
    RangeCell, RelativeBoundaryPointPosition, position_of_boundary_point_in_flat_tree, range_boundary_points,
};
use super::slots::assign_slottables_of_document_if_needed;
use crate::html::text_control::{self, SelectionSource};
use crate::layout::script_entries;
use crate::selection::core::{get_selection, remove_all_ranges_of, selection_range_of};
use crate::stage::{MainThread, OnMainThread};

type BoundaryPoint = (NodeRef, u32);

/// A live range that a search made or goes on from, which this keeps alive.
pub struct FoundRange(ForeignCellRoot);

impl FoundRange {
    pub(crate) fn new(range: NonNull<RangeCell>) -> Self {
        // SAFETY: The callers hold live ranges, on the main thread.
        Self(unsafe { ForeignCellRoot::new(range.cast()) })
    }

    pub fn range(&self) -> &RangeCell {
        // SAFETY: The root keeps the range alive.
        unsafe { self.0.cell().cast().as_ref() }
    }

    pub fn is(&self, other: &Self) -> bool {
        self.0.cell() == other.0.cell()
    }

    fn boundary_points(&self, main_thread: &MainThread<'_>) -> (BoundaryPoint, BoundaryPoint) {
        let (start, end) = range_boundary_points(main_thread, self.range());
        ((NodeRef::from(start.0), start.1), (NodeRef::from(end.0), end.1))
    }

    /// The node document of the range's start node.
    pub fn document(&self, cx: impl OnMainThread) -> NonNull<NodeCell> {
        let main_thread = main_thread(cx);
        NonNull::from(self.boundary_points(&main_thread).0.0.document().cell())
    }

    pub fn has_boundary_points_of(&self, cx: impl OnMainThread, other: &Self) -> bool {
        let main_thread = main_thread(cx);
        self.boundary_points(&main_thread) == other.boundary_points(&main_thread)
    }
}

/// Which boundary point of a range a search goes on from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchFrom {
    Start,
    End,
}

fn find(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    query: &[u16],
    case_sensitive: bool,
    search_start: Option<BoundaryPoint>,
    first_match_only: bool,
) -> Vec<script_entries::TextMatch> {
    // Ensure the layout tree exists before searching for text matches.
    // NB: The search compares positions in the flat tree, which reads the assigned nodes of slots.
    update_layout(main_thread, document, UpdateLayoutReason::DocumentFindMatchingText);
    assign_slottables_of_document_if_needed(main_thread, document);
    let Some(host) = host_of(main_thread, document) else {
        return Vec::new();
    };
    script_entries::find_matching_text(
        main_thread,
        host,
        document,
        query,
        case_sensitive,
        search_start,
        first_match_only,
    )
}

/// The matches of `query` in `document`, in tree order.
pub fn find_matching_text(
    cx: impl OnMainThread,
    document: &NodeCell,
    query: &[u16],
    case_sensitive: bool,
) -> Vec<FoundRange> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    // NB: The matches are between connected nodes, which their document keeps alive as the ranges are made.
    find(&mut main_thread, document, query, case_sensitive, None, false)
        .into_iter()
        .map(|found| {
            FoundRange::new(hooks::create_range(
                &mut main_thread,
                found.start.0,
                found.start.1,
                found.end.0,
                found.end.1,
            ))
        })
        .collect()
}

/// The index of the first of `matches`, the matches in one document that find_matching_text() just answered, that does
/// not start before the boundary point of `range` that `from` names in the flat tree.
pub fn first_match_not_before(
    cx: impl OnMainThread,
    matches: &[FoundRange],
    range: &FoundRange,
    from: SearchFrom,
) -> Option<usize> {
    let main_thread = main_thread(cx);
    let (start, end) = range.boundary_points(&main_thread);
    let (node, offset) = if from == SearchFrom::Start { start } else { end };
    matches.iter().position(|found| {
        let (match_start, _) = found.boundary_points(&main_thread);
        position_of_boundary_point_in_flat_tree(match_start.0, match_start.1, node, offset)
            .is_some_and(|position| position != RelativeBoundaryPointPosition::Before)
    })
}

/// The range of the selection of `document`, if there is one.
pub fn selected_range(cx: impl OnMainThread, document: &NodeCell) -> Option<FoundRange> {
    let (_, document) = main_thread_and_node(cx, document);
    selection_range_of(document).map(FoundRange::new)
}

/// Removes the range of the selection of `document`, if there is one.
pub fn clear_selection(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    remove_all_ranges_of(&mut main_thread, document);
}

/// The active find-in-page match of `document`. A match whose text changed is collapsed first.
/// https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
pub fn active_match(cx: impl OnMainThread, document: &NodeCell) -> Option<FoundRange> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    document_highlights::current_find_in_page_active_match(&mut main_thread, document).map(FoundRange::new)
}

/// Makes `active_match` the active find-in-page match of `document`, or leaves it without one.
pub fn set_active_match(cx: impl OnMainThread, document: &NodeCell, active_match: Option<&FoundRange>) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    document_highlights::set_find_in_page_active_match(&mut main_thread, document, active_match.map(FoundRange::range));
}

/// Makes `matches` the find-in-page matches that `document` highlights.
pub fn set_highlighted_matches(cx: impl OnMainThread, document: &NodeCell, matches: &[FoundRange]) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    document_highlights::set_find_in_page_highlighted_matches(
        &mut main_thread,
        document,
        matches.iter().map(FoundRange::range),
    );
}

pub fn has_highlighted_matches(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (_, document) = main_thread_and_node(cx, document);
    document_highlights::has_find_in_page_highlighted_matches(document)
}

/// Notes whether the page dims `document` around its find-in-page matches.
pub fn set_is_dimmed(cx: impl OnMainThread, document: &NodeCell, is_dimmed: bool) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    document_highlights::set_is_dimmed_for_find_in_page(&mut main_thread, document, is_dimmed);
}

/// Selects `active_match`, which was the active match of a find-in-page session that ended.
/// https://html.spec.whatwg.org/multipage/interaction.html#interaction-with-selection
pub fn select_former_active_match(cx: impl OnMainThread, active_match: &FoundRange) {
    let mut main_thread = main_thread(cx);
    let (start, end) = active_match.boundary_points(&main_thread);
    if start == end {
        return;
    }

    // A match in the value of a text control that has a selection becomes the control's selection, which its caret
    // follows, rather than the document's.
    let host = Some(start.0.root())
        .filter(|root| root.is_shadow_root())
        .and_then(NodeRef::host);
    if let Some(control) = host.filter(text_control::is_text_control)
        && text_control::has_selection(control)
        && text_control::text_node(&control).is_some_and(|text| start.0 == text && end.0 == text)
    {
        text_control::set_the_selection_range(
            &mut main_thread,
            control,
            Some(start.1),
            Some(end.1),
            text_control::SELECTION_DIRECTION_NONE,
            SelectionSource::Dom,
        );
        return;
    }

    let Some(selection) = get_selection(start.0.document()).filter(|selection| selection.is_empty()) else {
        return;
    };
    let result = selection.set_base_and_extent(&mut main_thread, start, end);
    assert!(result.is_ok(), "the boundary points of a range are in their nodes");
}

/// AD-HOC: Window.find() of the window of `document`, which other browsers implement: selects the first match of
///         `query` after the selection, and answers whether there is one.
pub fn window_find(cx: impl OnMainThread, document: &NodeCell, query: &[u16]) -> bool {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    if query.is_empty() || !is_fully_active(document) {
        return false;
    }
    let Some(selection) = get_selection(document) else {
        return false;
    };

    let search_start = selection.points(&main_thread).map(|(_, end)| end);
    let matches = find(&mut main_thread, document, query, false, search_start, true);
    let Some(found) = matches.first() else {
        return false;
    };

    let result = selection.set_base_and_extent(&mut main_thread, found.start, found.end);
    assert!(result.is_ok(), "a match is in its nodes");
    hooks::selection_moved_by_user(&mut main_thread, document, false);
    true
}
