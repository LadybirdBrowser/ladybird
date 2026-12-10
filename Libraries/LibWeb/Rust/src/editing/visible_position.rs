/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Visible positions: DOM boundary points together with the caret position they render at, which the selection
//! replacement, the clipboard serialization and the movement of the selection reason about.

use crate::css::css_pixels::CssPixels;
use crate::dom::hooks;
use crate::dom::node_ref::NodeRef;
use crate::editing::algorithms::{BoundaryPoint, block_node_of_node};
use crate::selection::caret_navigation::{
    AdjacentContent, EditingCaretLocation, SelectionAlteration, SelectionDirection, SelectionGranularity,
    adjacent_content_for_editing, canonical_location_for_extension_for_editing, deep_equivalent_location_for_editing,
    inline_coordinate_for_editing, is_before_or_after_containing_block_for_editing, move_caret_for_editing,
    move_caret_location_by_character_for_editing,
};
use crate::stage::MainThread;

fn offset_u32(offset: usize) -> u32 {
    u32::try_from(offset).expect("an offset fits in an unsigned long")
}

// A rendered editing position keeps the script-visible DOM boundary separate from its canonical caret equivalent.
// Structural editing decisions use the former to retain explicit br boundaries, while caret painting can use the
// latter. This is the same distinction represented by Position and VisiblePosition in Blink and WebKit, and by
// EditorDOMPoint plus layout-aware scanners in Gecko.
#[derive(Clone, Copy)]
pub(crate) struct VisiblePosition {
    pub(crate) document: NodeRef,
    pub(crate) boundary: EditingCaretLocation,
    pub(crate) deep_equivalent: EditingCaretLocation,
}

impl VisiblePosition {
    pub(crate) fn create(main_thread: &mut MainThread<'_>, (node, offset): BoundaryPoint) -> Self {
        Self::create_with_affinity(main_thread, (node, offset as usize, true))
    }

    pub(crate) fn create_with_affinity(main_thread: &mut MainThread<'_>, boundary: EditingCaretLocation) -> Self {
        Self::create_in_document(main_thread, boundary.0.document(), boundary)
    }

    /// The visible position at `boundary` in `document`, whose layout it reads.
    pub(crate) fn create_in_document(
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        boundary: EditingCaretLocation,
    ) -> Self {
        let deep_equivalent = deep_equivalent_location_for_editing(main_thread, document, boundary);
        Self {
            document,
            boundary,
            deep_equivalent,
        }
    }

    pub(crate) fn boundary(&self) -> BoundaryPoint {
        (self.boundary.0, offset_u32(self.boundary.1))
    }

    /// Whether the position has a downstream affinity.
    pub(crate) fn is_downstream(&self) -> bool {
        self.boundary.2
    }

    pub(crate) fn deep_equivalent(&self) -> BoundaryPoint {
        (self.deep_equivalent.0, offset_u32(self.deep_equivalent.1))
    }

    pub(crate) fn adjacent(&self, main_thread: &mut MainThread<'_>, direction: SelectionDirection) -> Option<Self> {
        // INTEROP: Blink and WebKit find the next visually distinct position from the canonical deep equivalent.
        //          Starting at the DOM boundary instead can count another representation of the same rendered caret
        //          as a move.
        let destination =
            move_caret_location_by_character_for_editing(main_thread, self.document, self.deep_equivalent, direction)?;
        Some(Self::create_with_affinity(main_thread, destination))
    }

    pub(crate) fn next(&self, main_thread: &mut MainThread<'_>) -> Option<Self> {
        self.adjacent(main_thread, SelectionDirection::Forward)
    }

    pub(crate) fn previous(&self, main_thread: &mut MainThread<'_>) -> Option<Self> {
        self.adjacent(main_thread, SelectionDirection::Backward)
    }

    /// Where the position moves by a character in `direction`, from its DOM boundary.
    pub(crate) fn move_by_character(
        &self,
        main_thread: &mut MainThread<'_>,
        direction: SelectionDirection,
    ) -> Option<Self> {
        self.move_(
            main_thread,
            SelectionAlteration::Move,
            direction,
            SelectionGranularity::Character,
            None,
        )
    }

    /// Where the position moves from its DOM boundary, as `alteration`, `direction` and `granularity` say. A move by
    /// line or page keeps to `preferred_inline_coordinate`.
    pub(crate) fn move_(
        &self,
        main_thread: &mut MainThread<'_>,
        alteration: SelectionAlteration,
        direction: SelectionDirection,
        granularity: SelectionGranularity,
        preferred_inline_coordinate: Option<CssPixels>,
    ) -> Option<Self> {
        // NB: A move by page is at most as tall as the viewport.
        let viewport_height = if granularity == SelectionGranularity::Page {
            hooks::window_inner_height(main_thread, self.document)
        } else {
            0
        };
        let move_caret = |main_thread: &mut MainThread<'_>, location| {
            move_caret_for_editing(
                main_thread,
                self.document,
                location,
                alteration,
                direction,
                granularity,
                preferred_inline_coordinate,
                viewport_height,
            )
        };
        let mut destination = move_caret(main_thread, self.boundary)?;
        let mut deep_equivalent = deep_equivalent_location_for_editing(main_thread, self.document, destination);
        // INTEROP: A character move from a DOM boundary between elements, such as before an inline element after text,
        //          can land on another representation of the same rendered caret. Other engines move by a visible
        //          position, so move once more from there. A move to another block is never one of these, even when
        //          the equivalent of its destination is upstream across the block boundary.
        if granularity == SelectionGranularity::Character
            && deep_equivalent == self.deep_equivalent
            && block_node_of_node(main_thread, self.boundary.0) == block_node_of_node(main_thread, destination.0)
            && let Some(next_destination) = move_caret(main_thread, destination)
        {
            destination = next_destination;
            deep_equivalent = deep_equivalent_location_for_editing(main_thread, self.document, destination);
        }
        Some(Self {
            document: self.document,
            boundary: destination,
            deep_equivalent,
        })
    }

    /// The inline-axis coordinate of the caret at the position's DOM boundary, if it has one.
    pub(crate) fn inline_coordinate(&self, main_thread: &mut MainThread<'_>) -> Option<CssPixels> {
        inline_coordinate_for_editing(main_thread, self.document, self.boundary)
    }

    /// The location a selection that starts extending from the position's DOM boundary in `direction` takes, if
    /// there is one.
    pub(crate) fn canonical_boundary_for_extension(
        &self,
        main_thread: &mut MainThread<'_>,
        direction: SelectionDirection,
    ) -> Option<BoundaryPoint> {
        canonical_location_for_extension_for_editing(main_thread, self.document, self.boundary, direction)
            .map(|(node, offset, _)| (node, offset_u32(offset)))
    }

    pub(crate) fn adjacent_content(&self, main_thread: &mut MainThread<'_>, forward: bool) -> Option<AdjacentContent> {
        adjacent_content_for_editing(main_thread, self.document, self.boundary, forward)
    }

    pub(crate) fn is_start_of_paragraph(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, false)
            .is_some_and(|content| content != AdjacentContent::RenderedContent)
    }

    pub(crate) fn is_end_of_paragraph(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, true)
            .is_some_and(|content| content != AdjacentContent::RenderedContent)
    }

    pub(crate) fn is_start_of_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, false) == Some(AdjacentContent::BlockBoundary)
    }

    pub(crate) fn is_end_of_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, true) == Some(AdjacentContent::BlockBoundary)
    }

    pub(crate) fn is_before_or_after_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        is_before_or_after_containing_block_for_editing(main_thread, self.document, self.deep_equivalent)
    }
}
