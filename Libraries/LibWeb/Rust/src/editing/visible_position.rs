/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Visible positions: DOM boundary points together with the caret position they render at, which the selection
//! replacement and the clipboard serialization reason about.

use crate::dom::node_ref::NodeRef;
use crate::editing::algorithms::{BoundaryPoint, block_node_of_node};
use crate::selection::caret_navigation::{
    AdjacentContent, EditingCaretLocation, SelectionDirection, adjacent_content_for_editing,
    deep_equivalent_location_for_editing, is_before_or_after_containing_block_for_editing,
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
        let document = boundary.0.document();
        let deep_equivalent = deep_equivalent_location_for_editing(main_thread, document, boundary);
        Self {
            document,
            boundary,
            deep_equivalent,
        }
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
        let mut destination =
            move_caret_location_by_character_for_editing(main_thread, self.document, self.boundary, direction)?;
        let mut deep_equivalent = deep_equivalent_location_for_editing(main_thread, self.document, destination);
        // INTEROP: A character move from a DOM boundary between elements, such as before an inline element after text,
        //          can land on another representation of the same rendered caret. Other engines move by a visible
        //          position, so move once more from there. A move to another block is never one of these, even when
        //          the equivalent of its destination is upstream across the block boundary.
        if deep_equivalent == self.deep_equivalent
            && block_node_of_node(main_thread, self.boundary.0) == block_node_of_node(main_thread, destination.0)
            && let Some(next_destination) =
                move_caret_location_by_character_for_editing(main_thread, self.document, destination, direction)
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
