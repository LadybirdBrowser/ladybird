/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selection replacement that pastes and insertHTML run: inserting the children of a fragment at a collapsed
//! active range, then integrating its first and last paragraphs with the paragraphs around it and completing the
//! inserted range, as the selection-replacement commands of other browsers do.

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};

use crate::css::property_metadata::property_id;
use crate::dom::editability::{editing_host, is_editable, is_editing_host};
use crate::dom::hooks::{self, ElementCreation, InlineStyleRedundancy};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point};
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::{BorrowedString, units_equal, units_equal_ascii};
use crate::editing::algorithms::{
    BoundaryPoint, CanonicalizeWhitespaceMode, active_range, block_node_of_node, canonicalize_whitespace,
    child_at_index, editing_ignores_content, end_boundary_of_node, has_visible_children, index_of, is_block_node,
    is_br, is_collapsed_block_prop, is_img, is_inline_node, is_li, is_modifiable_element,
    is_non_list_single_line_container, is_prohibited_paragraph_child, is_text, length_of, local_name,
    move_node_preserving_ranges, next_in_pre_order, previous_in_pre_order,
    remove_extraneous_line_breaks_at_the_end_of_node, unwrap_node_preserving_ranges,
};
use crate::editing::formatting::{
    boundary_points_of, child_count, fix_disallowed_ancestors_of_node, set_range_boundary,
};
use crate::editing::history;
use crate::selection::caret_navigation::{
    AdjacentContent, EditingCaretLocation, SelectionDirection, adjacent_content_for_editing,
    canonical_location_for_editing, canonical_location_for_extension_for_editing, deep_equivalent_location_for_editing,
    is_before_or_after_containing_block_for_editing, move_caret_location_by_character_for_editing,
};
use crate::selection::core as selection_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const NO_BREAK_SPACE: u16 = 0xa0;

// NB: Matches AK's is_ascii_space(), which counts U+000B LINE TABULATION as a space too.
fn is_ascii_space(code_unit: u16) -> bool {
    matches!(code_unit, 0x09..=0x0d | 0x20)
}

fn is_space_or_no_break_space(code_unit: u16) -> bool {
    is_ascii_space(code_unit) || code_unit == NO_BREAK_SPACE
}

fn data_all(main_thread: &MainThread<'_>, text: NodeRef, predicate: impl Fn(u16) -> bool) -> bool {
    let data = text.read(main_thread).data().units();
    (0..data.len()).all(|index| predicate(data.code_unit_at(index)))
}

fn data_any(main_thread: &MainThread<'_>, text: NodeRef, predicate: impl Fn(u16) -> bool) -> bool {
    let data = text.read(main_thread).data().units();
    (0..data.len()).any(|index| predicate(data.code_unit_at(index)))
}

fn data_of(main_thread: &MainThread<'_>, text: NodeRef) -> Utf16String {
    text.read(main_thread).data().to_utf16_string()
}

fn is_list(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLUListElement) || node.class_id().is_a(NodeClassId::HTMLOListElement)
}

/// Whether `node` is an element whose local name is one of `names`, in any namespace.
fn has_local_name(node: NodeRef, names: &[&str]) -> bool {
    local_name(&node).is_some_and(|name| names.iter().any(|candidate| units_equal_ascii(name, candidate)))
}

fn is_void_element(node: NodeRef) -> bool {
    has_local_name(
        node,
        &[
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
            "wbr",
        ],
    )
}

fn has_class(node: NodeRef, class_name: &str) -> bool {
    node.element_core().is_some_and(|element| {
        element
            .classes()
            .iter()
            .any(|class| units_equal_ascii(class.units(), class_name))
    })
}

fn attribute_count(node: NodeRef) -> usize {
    node.element_core().map_or(0, |element| element.attributes().len())
}

fn is_inclusive_ancestor_of(main_thread: &MainThread<'_>, ancestor: NodeRef, node: NodeRef) -> bool {
    ancestor
        .read(main_thread)
        .is_inclusive_ancestor_of(node.read(main_thread))
}

fn is_before_in_tree_order(main_thread: &MainThread<'_>, a: NodeRef, b: NodeRef) -> bool {
    a != b
        && position_of_boundary_point((a.read(main_thread), 0), (b.read(main_thread), 0))
            == RelativeBoundaryPointPosition::Before
}

fn create_html_element(main_thread: &mut MainThread<'_>, document: NodeRef, local_name: &str) -> NodeRef {
    hooks::create_element_named(
        main_thread,
        document,
        &Utf16FlyString::from_utf8(local_name),
        ElementCreation::HtmlNamespace,
    )
}

fn active_range_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NonNull<RangeCell>> {
    active_range(main_thread, node.document())
}

fn move_preserving_ranges(main_thread: &mut MainThread<'_>, node: NodeRef, new_parent: NodeRef, new_index: u32) {
    let range = active_range_of(main_thread, node);
    move_node_preserving_ranges(main_thread, range, node, new_parent, new_index);
}

fn unwrap_preserving_ranges(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let range = active_range_of(main_thread, node);
    unwrap_node_preserving_ranges(main_thread, range, node);
}

/// The block node of `node`, if it has one, as the editing specification has it.
fn block_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    block_node_of_node(main_thread, node)
}

// A rendered editing position keeps the script-visible DOM boundary separate from its canonical caret equivalent.
// Structural editing decisions use the former to retain explicit br boundaries, while caret painting can use the
// latter. This is the same distinction represented by Position and VisiblePosition in Blink and WebKit, and by
// EditorDOMPoint plus layout-aware scanners in Gecko.
#[derive(Clone, Copy)]
struct VisiblePosition {
    document: NodeRef,
    boundary: EditingCaretLocation,
    deep_equivalent: EditingCaretLocation,
}

impl VisiblePosition {
    fn create(main_thread: &mut MainThread<'_>, (node, offset): BoundaryPoint) -> Self {
        Self::create_with_affinity(main_thread, (node, offset as usize, true))
    }

    fn create_with_affinity(main_thread: &mut MainThread<'_>, boundary: EditingCaretLocation) -> Self {
        let document = boundary.0.document();
        let deep_equivalent = deep_equivalent_location_for_editing(main_thread, document, boundary);
        Self {
            document,
            boundary,
            deep_equivalent,
        }
    }

    fn deep_equivalent(&self) -> BoundaryPoint {
        (self.deep_equivalent.0, offset_u32(self.deep_equivalent.1))
    }

    fn adjacent(&self, main_thread: &mut MainThread<'_>, direction: SelectionDirection) -> Option<Self> {
        // INTEROP: Blink and WebKit find the next visually distinct position from the canonical deep equivalent.
        //          Starting at the DOM boundary instead can count another representation of the same rendered caret
        //          as a move.
        let destination =
            move_caret_location_by_character_for_editing(main_thread, self.document, self.deep_equivalent, direction)?;
        Some(Self::create_with_affinity(main_thread, destination))
    }

    fn next(&self, main_thread: &mut MainThread<'_>) -> Option<Self> {
        self.adjacent(main_thread, SelectionDirection::Forward)
    }

    fn previous(&self, main_thread: &mut MainThread<'_>) -> Option<Self> {
        self.adjacent(main_thread, SelectionDirection::Backward)
    }

    /// Where the position moves by a character in `direction`, from its DOM boundary.
    fn move_by_character(&self, main_thread: &mut MainThread<'_>, direction: SelectionDirection) -> Option<Self> {
        let mut destination =
            move_caret_location_by_character_for_editing(main_thread, self.document, self.boundary, direction)?;
        let mut deep_equivalent = deep_equivalent_location_for_editing(main_thread, self.document, destination);
        // INTEROP: A character move from a DOM boundary between elements, such as before an inline element after text,
        //          can land on another representation of the same rendered caret. Other engines move by a visible
        //          position, so move once more from there. A move to another block is never one of these, even when
        //          the equivalent of its destination is upstream across the block boundary.
        if deep_equivalent == self.deep_equivalent
            && block_of(main_thread, self.boundary.0) == block_of(main_thread, destination.0)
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

    fn adjacent_content(&self, main_thread: &mut MainThread<'_>, forward: bool) -> Option<AdjacentContent> {
        adjacent_content_for_editing(main_thread, self.document, self.boundary, forward)
    }

    fn is_start_of_paragraph(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, false)
            .is_some_and(|content| content != AdjacentContent::RenderedContent)
    }

    fn is_end_of_paragraph(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, true)
            .is_some_and(|content| content != AdjacentContent::RenderedContent)
    }

    fn is_start_of_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, false) == Some(AdjacentContent::BlockBoundary)
    }

    fn is_end_of_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.adjacent_content(main_thread, true) == Some(AdjacentContent::BlockBoundary)
    }

    fn is_before_or_after_containing_block(&self, main_thread: &mut MainThread<'_>) -> bool {
        is_before_or_after_containing_block_for_editing(main_thread, self.document, self.deep_equivalent)
    }
}

fn offset_u32(offset: usize) -> u32 {
    u32::try_from(offset).expect("an offset fits in an unsigned long")
}

// A live DOM range whose boundary points also participate in editing's preserving-ranges move operation. Script ranges
// retain normal DOM mutation behavior; editing algorithms opt in only for internal positions which must follow content
// as it is moved between containers. This corresponds to Gecko's RangeUpdater tracked points and the tracked Positions
// used by Blink and WebKit composite editing commands. The history of the document keeps the range alive while it is
// registered.
struct TrackedPoint {
    document: NodeRef,
    range: NonNull<RangeCell>,
}

impl TrackedPoint {
    fn new(main_thread: &mut MainThread<'_>, (node, offset): BoundaryPoint) -> Self {
        let range = hooks::create_range(main_thread, node, offset, node, offset);
        let document = node.document();
        history::set_range_is_mutation_tracked(document, range, true);
        Self { document, range }
    }

    fn get(&self, main_thread: &MainThread<'_>) -> BoundaryPoint {
        boundary_points_of(main_thread, self.range).0
    }

    fn set(&self, main_thread: &mut MainThread<'_>, point: BoundaryPoint) {
        set_range_boundary(main_thread, self.range, point, StartOrEnd::Start);
        set_range_boundary(main_thread, self.range, point, StartOrEnd::End);
    }
}

impl Drop for TrackedPoint {
    fn drop(&mut self) {
        history::set_range_is_mutation_tracked(self.document, self.range, false);
    }
}

// Own the semantic boundaries of inserted content independently. A DOM Range is unsuitable while completing a rich
// replacement because paragraph moves may temporarily reorder its endpoints. Blink and WebKit use independent Positions
// for these boundaries, while Gecko uses tracked DOM points. Two collapsed mutation-tracked ranges provide the same
// invariant here: each endpoint follows its content without being constrained by the other endpoint.
struct ReplacementEndpoints {
    start: TrackedPoint,
    end: TrackedPoint,
}

impl ReplacementEndpoints {
    fn relocate_for_merging_left_text_into_right(
        main_thread: &mut MainThread<'_>,
        endpoint: &TrackedPoint,
        left: NodeRef,
        right: NodeRef,
        left_length: u32,
    ) {
        let mut boundary = endpoint.get(main_thread);
        // Inserting at offset zero has already shifted live points with nonzero offsets. Offset zero itself stays put
        // and must be moved explicitly to retain its position relative to the text which used to begin the right node.
        if boundary.0 == right && boundary.1 == 0 {
            boundary.1 = left_length;
        } else if boundary.0 == left {
            boundary.0 = right;
        }
        endpoint.set(main_thread, boundary);
    }

    fn relocate_for_merging_right_text_into_left(
        main_thread: &mut MainThread<'_>,
        endpoint: &TrackedPoint,
        left: NodeRef,
        right: NodeRef,
        left_length: u32,
    ) {
        let mut boundary = endpoint.get(main_thread);
        if boundary.0 == right {
            boundary = (left, boundary.1 + left_length);
        }
        endpoint.set(main_thread, boundary);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeadingContentKind {
    Other,
    TextNode,
    UnwrappedParagraphText,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacementTopology {
    Inline,
    Block,
}

// Tracks both the structural edges of inserted content and the exact destination seam where it was inserted. These
// are intentionally distinct: paragraph integration moves the content edges, while whitespace repair still needs the
// mutation-adjusted destination seam instead of reconstructing it from the resulting tree.
//
// NB: The inserted nodes track the structural extent of the fragment while replacement preparation unwraps or replaces
//     its nodes. These nodes are not the semantic replacement range: once preparation finishes, independent
//     mutation-tracked endpoints own the inserted range just as Blink and WebKit switch from InsertedNodes to
//     Positions before paragraph integration.
struct InsertedContent<'a, 'l> {
    /// The children of the fragment, which the list roots.
    nodes: &'a RootedNodes<'l>,
    /// The Text nodes among the inclusive descendants of the children of the fragment, which the list roots.
    text_nodes: &'a RootedNodes<'l>,
    first_node: NodeRef,
    last_node: NodeRef,
    last_atomic_node: Option<NodeRef>,
    leading_content_kind: LeadingContentKind,
    replacement_range: Option<TrackedPoint>,
    insertion_range: Option<TrackedPoint>,
    endpoints: Option<ReplacementEndpoints>,
    replacement_topology: Option<ReplacementTopology>,
    start_paragraph_was_integrated: bool,
    insertion_was_inside_paragraph: bool,
    insertion_was_after_whitespace: bool,
    replacement_was_inside_inline_content: bool,
    end_paragraph_was_integrated: bool,
    normalize_end_text_seam: bool,
}

impl<'a, 'l> InsertedContent<'a, 'l> {
    /// The inserted content of `nodes`, which must not be empty, whose Text nodes `text_nodes` holds.
    fn new(nodes: &'a RootedNodes<'l>, text_nodes: &'a RootedNodes<'l>) -> Self {
        let first_node = nodes.get(0);
        let last_node = nodes.last();
        let leading_content_kind = if is_text(first_node) {
            LeadingContentKind::TextNode
        } else if first_node.first_child().is_some_and(is_text) {
            LeadingContentKind::UnwrappedParagraphText
        } else {
            LeadingContentKind::Other
        };
        let mut last_leaf = last_node;
        while let Some(last_child) = last_leaf.last_child() {
            last_leaf = last_child;
        }
        let last_atomic_node = (editing_ignores_content(last_leaf) && !is_br(last_leaf)).then_some(last_leaf);
        Self {
            nodes,
            text_nodes,
            first_node,
            last_node,
            last_atomic_node,
            leading_content_kind,
            replacement_range: None,
            insertion_range: None,
            endpoints: None,
            replacement_topology: None,
            start_paragraph_was_integrated: false,
            insertion_was_inside_paragraph: false,
            insertion_was_after_whitespace: false,
            replacement_was_inside_inline_content: false,
            end_paragraph_was_integrated: false,
            normalize_end_text_seam: false,
        }
    }

    fn endpoints(&self) -> &ReplacementEndpoints {
        self.endpoints.as_ref().expect("the content boundaries are tracked")
    }

    /// Whether `candidate` is one of the inserted Text nodes, and still has a parent.
    fn contains(&self, candidate: NodeRef) -> bool {
        candidate.parent().is_some() && self.text_nodes.as_slice().contains(&candidate)
    }

    fn start_boundary(&self, main_thread: &MainThread<'_>) -> BoundaryPoint {
        self.endpoints().start.get(main_thread)
    }

    fn completion_start_boundary(&self, main_thread: &MainThread<'_>) -> BoundaryPoint {
        let replacement_range = self
            .replacement_range
            .as_ref()
            .expect("the replacement boundary is tracked");
        let topology = self.replacement_topology.expect("the replacement boundary is tracked");

        // INTEROP: Blink completes a replacement at the mutation-adjusted replacement position when an inline fragment
        //          starts with a text node, or when a block fragment's unwrapped leading text was integrated into the
        //          destination paragraph. Wrapped inline content and non-integrated blocks retain their own text seams.
        let completion_begins_with_text = match topology {
            ReplacementTopology::Inline => self.leading_content_kind == LeadingContentKind::TextNode,
            ReplacementTopology::Block => {
                self.start_paragraph_was_integrated && self.leading_content_kind != LeadingContentKind::Other
            }
        };
        if completion_begins_with_text && self.replacement_was_inside_inline_content {
            replacement_range.get(main_thread)
        } else {
            self.start_boundary(main_thread)
        }
    }

    fn insertion_boundary(&self, main_thread: &MainThread<'_>) -> BoundaryPoint {
        self.insertion_range
            .as_ref()
            .expect("the insertion boundary is tracked")
            .get(main_thread)
    }

    fn end_boundary(&self, main_thread: &MainThread<'_>) -> BoundaryPoint {
        if let Some(atomic_boundary) = self.end_boundary_after_atomic_content(main_thread) {
            return atomic_boundary;
        }
        let boundary = self.endpoints().end.get(main_thread);
        if !is_text(boundary.0)
            && boundary.1 > 0
            && let Some(preceding_child) = child_at_index(boundary.0, boundary.1 as usize - 1)
        {
            return end_boundary_of_node(main_thread, preceding_child);
        }
        boundary
    }

    fn end_boundary_after_atomic_content(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        let last_atomic_node = self.last_atomic_node?;
        last_atomic_node.parent()?;
        Some(end_boundary_of_node(main_thread, last_atomic_node))
    }

    /// Pushes the inserted nodes that still have a parent to `list`.
    fn push_connected_nodes(&self, list: &mut RootedNodes<'_>) {
        for &node in self.nodes.as_slice() {
            if node.parent().is_some() {
                list.push(node);
            }
        }
    }

    /// Pushes the inserted Text nodes that still have a parent to `list`.
    fn push_connected_text_nodes(&self, list: &mut RootedNodes<'_>) {
        for &text in self.text_nodes.as_slice() {
            if text.parent().is_some() {
                list.push(text);
            }
        }
    }

    fn insert_before(&mut self, main_thread: &mut MainThread<'_>, parent: NodeRef, reference_node: Option<NodeRef>) {
        let insertion_offset = reference_node.map_or_else(|| child_count(parent), |node| index_of(main_thread, node));
        self.track_insertion_boundary(main_thread, (parent, insertion_offset));
        with_rooted_nodes(main_thread, |main_thread, nodes| {
            self.push_connected_nodes(nodes);
            for index in 0..nodes.len() {
                history::insert_node_before(main_thread, nodes.get(index), parent, reference_node);
            }
        });
    }

    fn insert_into_range(&mut self, main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>, fragment: NodeRef) {
        let (start, _) = boundary_points_of(main_thread, range);
        self.track_insertion_boundary(main_thread, start);
        // NB: Inserting into a collapsed range in an editable text or element node does not throw.
        // SAFETY: The selection keeps its range alive.
        let _ = history::insert_node_into_range(main_thread, unsafe { range.as_ref() }, fragment);
    }

    fn track_insertion_boundary(&mut self, main_thread: &mut MainThread<'_>, boundary: BoundaryPoint) {
        assert!(self.insertion_range.is_none(), "the insertion boundary is tracked once");
        // INTEROP: Completion treats a protected whitespace run before terminal atomic content differently inside a
        //          paragraph than at its boundary. Record that topology before insertion changes the visible positions.
        let visible_position = VisiblePosition::create(main_thread, boundary);
        self.insertion_was_inside_paragraph =
            !visible_position.is_start_of_paragraph(main_thread) && !visible_position.is_end_of_paragraph(main_thread);
        if let Some(previous_position) = visible_position.previous(main_thread) {
            let previous_boundary = previous_position.deep_equivalent();
            let length = length_of(main_thread, previous_boundary.0);
            if is_text(previous_boundary.0) && length > 0 {
                // An upstream-equivalent position can be represented by the end of the preceding text node. In that
                // case the code unit before the boundary, rather than the out-of-range code unit at the boundary, is
                // relevant.
                let code_unit_offset = previous_boundary.1.min(length - 1);
                let code_unit = previous_boundary
                    .0
                    .read(main_thread)
                    .data()
                    .units()
                    .code_unit_at(code_unit_offset as usize);
                self.insertion_was_after_whitespace = is_space_or_no_break_space(code_unit);
            }
        }
        // INTEROP: Blink retains the insertion position separately from the first inserted node. In particular, a block
        //          insertion can move or unwrap that node while the destination-side whitespace seam remains observable.
        self.insertion_range = Some(TrackedPoint::new(main_thread, boundary));
    }

    fn track_replacement_boundary(
        &mut self,
        main_thread: &mut MainThread<'_>,
        boundary: BoundaryPoint,
        topology: ReplacementTopology,
    ) {
        assert!(
            self.replacement_range.is_none(),
            "the replacement boundary is tracked once"
        );
        self.replacement_topology = Some(topology);

        // INTEROP: Blink and WebKit retain the replacement position across the topology changes made while inserting a
        //          fragment. This is distinct from both the structural insertion position and the inserted content
        //          range.
        self.replacement_range = Some(TrackedPoint::new(main_thread, boundary));
        let mut ancestor = Some(boundary.0);
        while let Some(current) = ancestor
            && !is_block_node(main_thread, current)
        {
            if current.is_element() {
                self.replacement_was_inside_inline_content = true;
                break;
            }
            ancestor = current.parent();
        }
    }

    fn begin_tracking_content_boundaries(&mut self, main_thread: &mut MainThread<'_>) {
        // INTEROP: Blink and WebKit track inserted nodes while preparing the fragment, then establish the logical
        //          content range after redundant style removal has finalized its structural edges. Subsequent paragraph
        //          movement tracks these positions through DOM mutations instead of reconstructing the final caret from
        //          nodes.
        assert!(self.endpoints.is_none(), "the content boundaries are tracked once");
        let start = start_boundary_of(self.first_node);
        let end = end_boundary_of_node(main_thread, self.last_node);
        let start = TrackedPoint::new(main_thread, start);
        let end = TrackedPoint::new(main_thread, end);
        self.endpoints = Some(ReplacementEndpoints { start, end });
    }

    fn did_replace_node(&mut self, node: NodeRef, first_replacement: NodeRef, last_replacement: NodeRef) {
        if self.first_node == node {
            self.first_node = first_replacement;
        }
        if self.last_node == node {
            self.last_node = last_replacement;
        }
    }

    fn begin_completion(&mut self, main_thread: &mut MainThread<'_>, end: BoundaryPoint) {
        // INTEROP: Blink and WebKit stop consulting their structural inserted-node tracker once replacement completion
        //          begins. Resolve the semantic start once, then carry both endpoints explicitly through every
        //          mutation.
        let start = self.completion_start_boundary(main_thread);
        self.endpoints().start.set(main_thread, start);
        self.endpoints().end.set(main_thread, end);
    }

    fn did_move_start_paragraph(&mut self, main_thread: &mut MainThread<'_>, (node, offset): BoundaryPoint) {
        self.start_paragraph_was_integrated = true;
        let document = node.document();
        let (canonical_node, canonical_offset) =
            canonical_location_for_editing(main_thread, document, (node, offset as usize, true));
        let mut location = (canonical_node, canonical_offset, true);

        // INTEROP: Blink re-establishes the start of inserted content at the most-forward equivalent caret after moving
        //          its first paragraph. The move can unwrap the original boundary container without orphaning its
        //          text.
        if let Some(canonical_location) =
            canonical_location_for_extension_for_editing(main_thread, document, location, SelectionDirection::Forward)
        {
            location = canonical_location;
        }
        self.endpoints()
            .start
            .set(main_thread, (location.0, offset_u32(location.1)));
    }

    fn will_integrate_end_paragraph(&mut self, main_thread: &MainThread<'_>, paragraph: NodeRef) {
        self.end_paragraph_was_integrated = true;

        // INTEROP: Blink and WebKit move paragraphs with a nested replacement. If start integration folded the tracked
        //          replacement start into the paragraph which is subsequently moved for end integration, that nested
        //          replacement invalidates the old start and its boundary becomes an additional completion seam.
        if self.start_paragraph_was_integrated
            && is_inclusive_ancestor_of(main_thread, paragraph, self.start_boundary(main_thread).0)
        {
            self.normalize_end_text_seam = true;
        }
    }

    /// Moves both endpoints of the inserted content as merging the Text node `left` into `right`, by prepending its
    /// data, moves the content they delimit.
    fn prepare_for_merging_left_text_into_right(
        &self,
        main_thread: &mut MainThread<'_>,
        left: NodeRef,
        right: NodeRef,
        left_length: u32,
    ) {
        let endpoints = self.endpoints();
        ReplacementEndpoints::relocate_for_merging_left_text_into_right(
            main_thread,
            &endpoints.start,
            left,
            right,
            left_length,
        );
        ReplacementEndpoints::relocate_for_merging_left_text_into_right(
            main_thread,
            &endpoints.end,
            left,
            right,
            left_length,
        );
    }

    /// Moves both endpoints of the inserted content as merging the Text node `right` into `left`, by appending its
    /// data, moves the content they delimit.
    fn prepare_for_merging_right_text_into_left(
        &self,
        main_thread: &mut MainThread<'_>,
        left: NodeRef,
        right: NodeRef,
        left_length: u32,
    ) {
        let endpoints = self.endpoints();
        ReplacementEndpoints::relocate_for_merging_right_text_into_left(
            main_thread,
            &endpoints.start,
            left,
            right,
            left_length,
        );
        ReplacementEndpoints::relocate_for_merging_right_text_into_left(
            main_thread,
            &endpoints.end,
            left,
            right,
            left_length,
        );
    }
}

fn start_boundary_of(node: NodeRef) -> BoundaryPoint {
    if is_text(node) {
        return (node, 0);
    }
    if let Some(first_child) = node.first_child() {
        return start_boundary_of(first_child);
    }
    (node, 0)
}

// --- The fragment ---

/// Whether `node` is a Text node whose data consists of ASCII whitespace only.
fn is_ascii_whitespace_text(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_text(node) && data_all(main_thread, node, is_ascii_space)
}

/// A token of the whitespace of text for interchange: text, or a protected space.
enum InterchangeWhitespaceToken {
    Text(Vec<u16>),
    ProtectedSpace,
}

// INTEROP: Blink and WebKit rebalance collapsible whitespace into ordinary text and protected spaces when moving rich
//          content between documents. Keeping that policy as representation-neutral tokens lets clipboard serialization
//          wrap protected spaces in spans while replacement can use the same policy for unprotected external HTML
//          without coupling either operation to the other's DOM shape.
fn rebalance_whitespace_for_interchange(input: Utf16StringUnits<'_>) -> Vec<InterchangeWhitespaceToken> {
    let mut tokens = Vec::new();
    let mut pending_text = Vec::new();
    let flush_text = |tokens: &mut Vec<InterchangeWhitespaceToken>, pending_text: &mut Vec<u16>| {
        if !pending_text.is_empty() {
            tokens.push(InterchangeWhitespaceToken::Text(core::mem::take(pending_text)));
        }
    };
    let append_protected_space = |tokens: &mut Vec<InterchangeWhitespaceToken>, pending_text: &mut Vec<u16>| {
        flush_text(tokens, pending_text);
        tokens.push(InterchangeWhitespaceToken::ProtectedSpace);
    };
    let is_collapsible_whitespace = |code_unit: u16| code_unit == u16::from(b' ') || code_unit == u16::from(b'\n');
    let space = u16::from(b' ');
    let length = input.len();

    let mut index = 0;
    while index < length {
        if !is_collapsible_whitespace(input.code_unit_at(index)) {
            pending_text.push(input.code_unit_at(index));
            index += 1;
            continue;
        }

        let start = index;
        while index < length && is_collapsible_whitespace(input.code_unit_at(index)) {
            index += 1;
        }
        let mut count = index - start;
        while count > 0 {
            let mut add = count % 3;
            if add == 0 {
                append_protected_space(&mut tokens, &mut pending_text);
                pending_text.push(space);
                append_protected_space(&mut tokens, &mut pending_text);
                add = 3;
            } else if add == 1 {
                if start == 0 || start + 1 == length {
                    append_protected_space(&mut tokens, &mut pending_text);
                } else {
                    pending_text.push(space);
                }
            } else if start == 0 {
                append_protected_space(&mut tokens, &mut pending_text);
                pending_text.push(space);
            } else if start + 2 == length {
                append_protected_space(&mut tokens, &mut pending_text);
                append_protected_space(&mut tokens, &mut pending_text);
            } else {
                append_protected_space(&mut tokens, &mut pending_text);
                pending_text.push(space);
            }
            count -= add;
        }
    }
    flush_text(&mut tokens, &mut pending_text);
    tokens
}

/// Calls `callback` with the kind and the text of each token of the whitespace of the string `input` for interchange,
/// for the C++ clipboard serialization: true and the text for a text token, false and an empty string for a protected
/// space.
///
/// # Safety
///
/// The string must be live, and the callback must be callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_rebalance_whitespace_for_interchange(
    input: usize,
    context: *mut core::ffi::c_void,
    callback: unsafe extern "C" fn(context: *mut core::ffi::c_void, is_text: bool, text: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let input = unsafe { BorrowedString::from_raw(input) };
    for token in rebalance_whitespace_for_interchange(input.units()) {
        match token {
            InterchangeWhitespaceToken::Text(text) => {
                let text = history::string_of_units(Utf16StringUnits::Utf16(&text));
                // SAFETY: Guaranteed by the caller; the callback reads the string during the call.
                unsafe { callback(context, true, text.raw_identity()) };
            }
            // SAFETY: Guaranteed by the caller.
            InterchangeWhitespaceToken::ProtectedSpace => unsafe { callback(context, false, 0) },
        }
    }
}

/// A clipboard fragment together with the structural information that is lost once its children are inserted.
/// Keeping that information here lets replacement decisions remain independent from parsing and serialization quirks.
struct ReplacementFragment {
    fragment: NodeRef,
    contains_block_content: bool,
    contains_only_text: bool,
    has_interchange_newline_at_start: bool,
    has_interchange_newline_at_end: bool,
}

fn remove_formatting_whitespace_between_blocks(main_thread: &mut MainThread<'_>, fragment: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, whitespace_nodes| {
        let mut child = fragment.first_child();
        while let Some(current) = child {
            if is_ascii_whitespace_text(main_thread, current) {
                whitespace_nodes.push(current);
            }
            child = current.next_sibling();
        }
        for index in 0..whitespace_nodes.len() {
            history::remove_staging_node(main_thread, whitespace_nodes.get(index));
        }
    });
}

fn make_whitespace_round_trippable(main_thread: &mut MainThread<'_>, fragment: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, text_nodes| {
        let mut node = next_in_pre_order(fragment, Some(fragment));
        while let Some(current) = node {
            if is_text(current) {
                text_nodes.push(current);
            }
            node = next_in_pre_order(current, Some(fragment));
        }

        let document = fragment.document();
        for index in 0..text_nodes.len() {
            let text = text_nodes.get(index);
            let Some(parent) = text.parent() else {
                continue;
            };
            let data = data_of(main_thread, text);
            let units = data.as_units();
            if units.is_empty()
                || (!is_ascii_space(units.code_unit_at(0)) && !is_ascii_space(units.code_unit_at(units.len() - 1)))
            {
                continue;
            }

            for token in rebalance_whitespace_for_interchange(units) {
                let token_text = match token {
                    InterchangeWhitespaceToken::Text(text) => history::string_of_units(Utf16StringUnits::Utf16(&text)),
                    InterchangeWhitespaceToken::ProtectedSpace => {
                        history::string_of_units(Utf16StringUnits::Utf16(&[NO_BREAK_SPACE]))
                    }
                };
                let token_node = create_text(main_thread, document, token_text);
                history::insert_staging_node_before(main_thread, token_node, parent, Some(text));
            }
            history::remove_staging_node(main_thread, text);
        }
    });
}

fn unwrap_interchange_whitespace_spans(main_thread: &mut MainThread<'_>, fragment: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, spans| {
        let mut node = next_in_pre_order(fragment, Some(fragment));
        while let Some(current) = node {
            if current.is_element()
                && has_local_name(current, &["span"])
                && attribute_count(current) == 0
                && child_count(current) == 1
                && let Some(text) = current.first_child()
                && is_text(text)
            {
                let data = text.read(main_thread).data().units();
                if data.len() == 1 && data.code_unit_at(0) == NO_BREAK_SPACE {
                    spans.push(current);
                }
            }
            node = next_in_pre_order(current, Some(fragment));
        }
        for index in 0..spans.len() {
            let span = spans.get(index);
            let Some(parent) = span.parent() else {
                continue;
            };
            while let Some(child) = span.first_child() {
                history::insert_staging_node_before(main_thread, child, parent, Some(span));
            }
            history::remove_staging_node(main_thread, span);
        }
    });
}

fn has_renderable_descendant(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let mut node = next_in_pre_order(element, Some(element));
    while let Some(descendant) = node {
        if is_text(descendant) && length_of(main_thread, descendant) > 0 {
            return true;
        }
        if descendant.is_element() && is_void_element(descendant) {
            return true;
        }
        node = next_in_pre_order(descendant, Some(element));
    }
    false
}

fn remove_empty_inline_staging_wrappers(main_thread: &mut MainThread<'_>, fragment: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, empty_wrappers| {
        let mut node = next_in_pre_order(fragment, Some(fragment));
        while let Some(current) = node {
            if current.is_element()
                && !is_void_element(current)
                && !is_prohibited_paragraph_child(current)
                && !has_renderable_descendant(main_thread, current)
            {
                empty_wrappers.push(current);
            }
            node = next_in_pre_order(current, Some(fragment));
        }

        // INTEROP: Blink and WebKit render parsed replacement fragments in a staging container and remove nodes which
        //          do not produce content. Range serialization can create empty partial formatting ancestors at either
        //          edge; pruning them here keeps those transport wrappers out of paragraph and style integration.
        for index in (0..empty_wrappers.len()).rev() {
            let wrapper = empty_wrappers.get(index);
            if wrapper.parent().is_some() {
                history::remove_staging_node(main_thread, wrapper);
            }
        }
    });
}

impl ReplacementFragment {
    fn new(main_thread: &mut MainThread<'_>, fragment: NodeRef) -> Self {
        remove_formatting_whitespace_between_blocks(main_thread, fragment);

        let mut first_leaf = fragment.first_child();
        while let Some(leaf) = first_leaf
            && let Some(first_child) = leaf.first_child()
        {
            first_leaf = Some(first_child);
        }
        let has_interchange_newline_at_start =
            first_leaf.is_some_and(|leaf| is_br(leaf) && has_class(leaf, "Apple-interchange-newline"));

        // INTEROP: Chromium preserves a leading interchange newline as inserted content. A trailing interchange newline
        //          remains transport metadata and is consumed below. Keeping those representations distinct avoids
        //          applying the leading paragraph boundary twice, once as a br and once as replacement state.
        let mut has_interchange_newline_at_end = false;
        if let Some(line_break) = fragment.last_child()
            && is_br(line_break)
            && has_class(line_break, "Apple-interchange-newline")
        {
            has_interchange_newline_at_end = true;
            history::remove_staging_node(main_thread, line_break);
        }

        // INTEROP: Blink and WebKit wrap serialized protected spaces in otherwise empty spans. Their replacement
        //          commands discard those implementation wrappers while retaining the text-node seam for whitespace
        //          cleanup.
        unwrap_interchange_whitespace_spans(main_thread, fragment);
        remove_empty_inline_staging_wrappers(main_thread, fragment);

        // INTEROP: Blink and WebKit make collapsible whitespace at serialized text-run boundaries round-trippable with
        //          non-breaking spaces. Preserve their node seams here so the replacement cleanup can normalize only the
        //          spaces which are surrounded by ordinary text. The conversion also serves as a fallback for HTML from
        //          external producers which did not protect its edge whitespace while serializing.
        make_whitespace_round_trippable(main_thread, fragment);

        let mut contains_only_text = fragment.first_child().is_some();
        let mut contains_block_content = false;
        let mut child = fragment.first_child();
        while let Some(current) = child {
            if !is_text(current) {
                contains_only_text = false;
            }
            // INTEROP: Detached fragments have no computed display. Blink classifies block paste content using the HTML
            //          elements which cannot be paragraph children instead of consulting layout.
            if is_prohibited_paragraph_child(current) {
                contains_block_content = true;
                break;
            }
            child = current.next_sibling();
        }

        Self {
            fragment,
            contains_block_content,
            contains_only_text,
            has_interchange_newline_at_start,
            has_interchange_newline_at_end,
        }
    }
}

// --- Paragraph operations ---

fn boundary_outside_text(main_thread: &mut MainThread<'_>, boundary: BoundaryPoint) -> BoundaryPoint {
    let (text, offset) = boundary;
    if !is_text(text) {
        return boundary;
    }
    let parent = text.parent().expect("a boundary text node has a parent");
    if offset == 0 {
        return (parent, index_of(main_thread, text));
    }
    if offset == length_of(main_thread, text) {
        return (parent, index_of(main_thread, text) + 1);
    }
    let right_text = history::split_text(main_thread, text, offset as usize).expect("the offset is inside the text");
    (parent, index_of(main_thread, right_text))
}

// Expose a boundary directly in its containing block, cloning inline ancestors so content on either side retains its
// wrappers. All mutations use editing commands and therefore participate in undo and redo.
fn split_inline_ancestors_at_boundary(
    main_thread: &mut MainThread<'_>,
    boundary: BoundaryPoint,
    containing_block: NodeRef,
) -> BoundaryPoint {
    assert!(
        is_inclusive_ancestor_of(main_thread, containing_block, boundary.0),
        "the boundary is in the containing block"
    );
    let mut boundary = boundary_outside_text(main_thread, boundary);

    // INTEROP: Blink and WebKit split each inline ancestor at a paragraph-movement boundary. Keeping wrappers on both
    //          sides preserves the inline style of the content without cloning the containing block prematurely.
    while boundary.0 != containing_block {
        let container = boundary.0;
        let parent = container.parent().expect("an inline ancestor has a parent");

        // A boundary at either edge already has an equivalent representation outside the inline ancestor. Hoist it
        // instead of manufacturing an empty clone which replacement completion would immediately remove.
        if boundary.1 == 0 {
            boundary = (parent, index_of(main_thread, container));
            continue;
        }
        if boundary.1 == child_count(container) {
            boundary = (parent, index_of(main_thread, container) + 1);
            continue;
        }

        let container_clone = history::clone_node(main_thread, container);
        history::insert_node_before(main_thread, container_clone, parent, container.next_sibling());
        while let Some(child) = child_at_index(container, boundary.1 as usize) {
            let new_index = child_count(container_clone);
            move_preserving_ranges(main_thread, child, container_clone, new_index);
        }
        boundary = (parent, index_of(main_thread, container_clone));
    }
    boundary
}

// Split the containing block at a paragraph position and return the block holding the paragraph suffix.
fn split_containing_block_at_boundary(
    main_thread: &mut MainThread<'_>,
    boundary: BoundaryPoint,
    containing_block: NodeRef,
) -> NodeRef {
    let boundary = split_inline_ancestors_at_boundary(main_thread, boundary, containing_block);
    let right_block = history::clone_node(main_thread, containing_block);
    let parent = containing_block
        .parent()
        .expect("a containing block below the editing host has a parent");
    history::insert_node_before(main_thread, right_block, parent, containing_block.next_sibling());
    while let Some(child) = child_at_index(containing_block, boundary.1 as usize) {
        let new_index = child_count(right_block);
        move_preserving_ranges(main_thread, child, right_block, new_index);
    }
    right_block
}

struct InlineInsertionBoundary {
    boundary: BoundaryPoint,
    split_destination_style: bool,
}

fn prepare_inline_insertion_boundary(
    main_thread: &mut MainThread<'_>,
    mut boundary: BoundaryPoint,
    containing_block: NodeRef,
) -> InlineInsertionBoundary {
    assert!(
        is_inclusive_ancestor_of(main_thread, containing_block, boundary.0),
        "the boundary is in the containing block"
    );

    // INTEROP: Blink first advances through preceding inline nodes while the resulting DOM boundary represents the
    //          same caret. Inserting after a styled run then occurs beside that run instead of creating an empty style
    //          clone on its trailing edge.
    while boundary.0 != containing_block {
        let node = boundary.0;
        let Some(parent) = node.parent() else {
            break;
        };
        if boundary.1 != length_of(main_thread, node) {
            break;
        }
        boundary = (parent, index_of(main_thread, node) + 1);
    }

    let mut highest_styled_inline_ancestor = None;
    let mut ancestor = Some(boundary.0);
    while let Some(current) = ancestor
        && current != containing_block
    {
        // INTEROP: Blink leaves list insertion to its dedicated list-item path instead of splitting the list's inline
        //          destination style here.
        if is_li(current) || is_list(current) {
            return InlineInsertionBoundary {
                boundary,
                split_destination_style: false,
            };
        }
        if is_inline_node(main_thread, current) && is_modifiable_element(main_thread, current) {
            highest_styled_inline_ancestor = Some(current);
        }
        ancestor = current.parent();
    }
    let Some(parent) = highest_styled_inline_ancestor.and_then(|ancestor| ancestor.parent()) else {
        return InlineInsertionBoundary {
            boundary,
            split_destination_style: false,
        };
    };

    // INTEROP: Blink splits the tree to the parent of the highest styled inline ancestor before rich insertion. This
    //          keeps pasted source styling independent from formatting supplied only by the destination caret.
    InlineInsertionBoundary {
        boundary: split_inline_ancestors_at_boundary(main_thread, boundary, parent),
        split_destination_style: true,
    }
}

// --- Legacy font style ---

// Convert between a single legacy <font> run and the inline style form used while moving rendered editing content.
// Styled serialization and paragraph transfer share this compatibility policy, independently of paste cleanup.

fn single_legacy_font_run(node: NodeRef) -> Option<NodeRef> {
    if child_count(node) != 1 {
        return None;
    }
    node.last_child()
        .filter(|child| child.class_id().is_a(NodeClassId::HTMLFontElement))
}

fn remove_single_run_legacy_font_style(main_thread: &mut MainThread<'_>, node: NodeRef) {
    if let Some(font) = single_legacy_font_run(node) {
        unwrap_preserving_ranges(main_thread, font);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildRunMaterialization {
    PreserveTextNodeSeams,
    PreserveAllChildRuns,
}

fn materialize_legacy_font_run(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    font: NodeRef,
    materialized_color: &Utf16String,
    child_run_materialization: ChildRunMaterialization,
) {
    // INTEROP: Blink and WebKit traverse a rendered range when serializing editing content. If that traversal contains
    //          one presentational wrapper, the wrapper is omitted and supplies CSS to the serialized content. A range
    //          which crosses multiple inline runs includes their elements directly, so their legacy markup remains.
    if font.first_child().is_none() {
        history::remove_node(main_thread, font);
        return;
    }

    // INTEROP: Serialized paragraph moves protect trailing collapsible whitespace as a separate text run. Blink and
    //          WebKit materialize each resulting run in its own style span, and later whitespace cleanup decides
    //          whether the protected space becomes ordinary without erasing that observable node seam.
    let mut preserve_child_runs = child_count(font) > 1;
    if child_run_materialization == ChildRunMaterialization::PreserveTextNodeSeams {
        let mut child = font.first_child();
        while let Some(current) = child
            && preserve_child_runs
        {
            preserve_child_runs = is_text(current);
            child = current.next_sibling();
        }
    }

    if let Some(text) = font.first_child()
        && is_text(text)
        && text.next_sibling().is_none()
    {
        let data = text.read(main_thread).data().units();
        let length = data.len();
        let mut trailing_whitespace_start = length;
        while trailing_whitespace_start > 0
            && is_space_or_no_break_space(data.code_unit_at(trailing_whitespace_start - 1))
        {
            trailing_whitespace_start -= 1;
        }
        if trailing_whitespace_start > 0 && trailing_whitespace_start < length {
            history::split_text(main_thread, text, trailing_whitespace_start);
            preserve_child_runs = true;
        }
    }

    let document = node.document();
    loop {
        let span = create_html_element(main_thread, document, "span");
        // NB: The span is detached staging content. Its eventual insertion is recorded as a whole, so construction of
        //     its inline style must not be diagnosed as an unrecorded mutation of the edited document.
        history::set_staging_inline_style_property(main_thread, span, property_id::COLOR, materialized_color);
        history::insert_node_before(main_thread, span, node, Some(font));
        let first_child = font.first_child().expect("the font element has children");
        move_preserving_ranges(main_thread, first_child, span, 0);
        if !preserve_child_runs {
            while let Some(child) = font.first_child() {
                let new_index = child_count(span);
                move_preserving_ranges(main_thread, child, span, new_index);
            }
        }
        if font.first_child().is_none() {
            break;
        }
    }
    history::remove_node(main_thread, font);
}

fn materialize_single_run_legacy_font_style(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let Some(font) = single_legacy_font_run(node) else {
        return;
    };
    let Some(materialized_color) = hooks::materialized_legacy_font_color(main_thread, font) else {
        return;
    };
    materialize_legacy_font_run(
        main_thread,
        node,
        font,
        &materialized_color,
        ChildRunMaterialization::PreserveTextNodeSeams,
    );
}

/// Materializes the single legacy font run of `node`, if it has one, in the color `color`, keeping each child of the
/// font element a run of its own, for the C++ styled markup serialization.
///
/// # Safety
///
/// The node and the string must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_materialize_single_run_legacy_font_style(node: &NodeCell, color: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    let Some(font) = single_legacy_font_run(node) else {
        return;
    };
    // SAFETY: The string is live for the call.
    let color = unsafe { BorrowedString::from_raw(color) }.to_utf16_string();
    // The serializer has already isolated protected whitespace in child wrappers. Materializing each child as its own
    // styled run lets fragment cleanup discard those transport wrappers without erasing the inherited style seam.
    materialize_legacy_font_run(
        &mut main_thread,
        node,
        font,
        &color,
        ChildRunMaterialization::PreserveAllChildRuns,
    );
}

// --- Paragraph transfer ---

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParagraphTransferStyle {
    MatchDestination,
    PreserveMarkup,
    PreserveVisualAppearance,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParagraphTransferSeam {
    Preserve,
    CoalesceDestinationText,
}

#[derive(Clone, Copy)]
struct ParagraphTransferOptions {
    // INTEROP: A paragraph merge can preserve the visual style of either the paragraph being moved or the paragraph
    //          receiving it. Blink and WebKit get this distinction from the direction of their serialize-and-replace
    //          operation; direct transfer must carry it explicitly so style preparation remains part of the move.
    source_style: ParagraphTransferStyle,
    destination_style: ParagraphTransferStyle,
    seam: ParagraphTransferSeam,
}

impl Default for ParagraphTransferOptions {
    fn default() -> Self {
        Self {
            source_style: ParagraphTransferStyle::PreserveMarkup,
            destination_style: ParagraphTransferStyle::PreserveMarkup,
            seam: ParagraphTransferSeam::Preserve,
        }
    }
}

struct ParagraphTransferResult {
    first_node: NodeRef,
    last_node: NodeRef,
    start: BoundaryPoint,
    end: BoundaryPoint,
    destination_text_seam: Option<BoundaryPoint>,
}

// Move one rendered paragraph's inline contents to another caret position. Blink and WebKit implement this as a
// composite serialize-and-replace command. Ladybird preserves node identity instead because its editing history is a
// flat sequence of reversible mutations, while applying the same visual-style normalization before moving the nodes.
// The returned range is the semantic selection produced by the move: it starts at the destination seam rather than at
// the first moved leaf, which may be preceded by content in the same text node after completion.
fn transfer_paragraph_contents(
    main_thread: &mut MainThread<'_>,
    source_paragraph: NodeRef,
    destination: BoundaryPoint,
    options: ParagraphTransferOptions,
) -> ParagraphTransferResult {
    assert!(source_paragraph.parent().is_some(), "the source paragraph has a parent");

    // Style preparation can replace one legacy wrapper with several inline runs. Track the semantic destination before
    // that topology change so the transfer remains on the same side of all replacement nodes.
    let tracked_destination = TrackedPoint::new(main_thread, destination);

    match options.source_style {
        // INTEROP: Blink's nested replacement for a paragraph move applies the destination paragraph's style when
        //          moving a single partial presentational run into a list item. Model that as an explicit transfer
        //          policy instead of coupling paragraph movement to legacy font markup.
        ParagraphTransferStyle::MatchDestination => remove_single_run_legacy_font_style(main_thread, source_paragraph),
        ParagraphTransferStyle::PreserveVisualAppearance => {
            materialize_single_run_legacy_font_style(main_thread, source_paragraph);
        }
        ParagraphTransferStyle::PreserveMarkup => {}
    }
    if options.destination_style == ParagraphTransferStyle::PreserveVisualAppearance
        && let Some(destination_paragraph) = block_of(main_thread, destination.0)
    {
        materialize_single_run_legacy_font_style(main_thread, destination_paragraph);
    }

    let (Some(first_moved_node), Some(last_moved_node)) =
        (source_paragraph.first_child(), source_paragraph.last_child())
    else {
        history::remove_node(main_thread, source_paragraph);
        let insertion_point = tracked_destination.get(main_thread);
        return ParagraphTransferResult {
            first_node: insertion_point.0,
            last_node: insertion_point.0,
            start: insertion_point,
            end: insertion_point,
            destination_text_seam: Some(insertion_point),
        };
    };

    let insertion_point = tracked_destination.get(main_thread);
    if source_paragraph.parent() == Some(insertion_point.0)
        && index_of(main_thread, source_paragraph) == insertion_point.1
    {
        unwrap_preserving_ranges(main_thread, source_paragraph);
    } else {
        let mut insertion_offset = insertion_point.1;
        while let Some(child) = source_paragraph.first_child() {
            move_preserving_ranges(main_thread, child, insertion_point.0, insertion_offset);
            insertion_offset += 1;
        }
        history::remove_node(main_thread, source_paragraph);
    }

    let mut start = tracked_destination.get(main_thread);
    let mut end = end_boundary_of_node(main_thread, last_moved_node);
    let mut destination_text_seam = None;
    if options.seam == ParagraphTransferSeam::CoalesceDestinationText
        && is_text(first_moved_node)
        && let Some(inserted_text) = first_moved_node.previous_sibling()
        && is_text(inserted_text)
    {
        let destination_text = first_moved_node;
        let inserted_length = length_of(main_thread, inserted_text);
        let inserted_data = data_of(main_thread, inserted_text);
        history::replace_data(main_thread, destination_text, 0, 0, inserted_data.as_units());
        history::remove_node(main_thread, inserted_text);
        destination_text_seam = Some((destination_text, inserted_length));
        start = (destination_text, inserted_length);
        end = end_boundary_of_node(main_thread, last_moved_node);
    }

    ParagraphTransferResult {
        first_node: first_moved_node,
        last_node: last_moved_node,
        start,
        end,
        destination_text_seam,
    }
}

// --- Paragraph integration ---

struct ParagraphIntegrationDecision {
    merge_start: bool,
    merge_end: bool,
}

fn nearest_inclusive_ancestor_with_local_name(node: NodeRef, names: &[&str]) -> Option<NodeRef> {
    core::iter::successors(Some(node), |ancestor| ancestor.parent()).find(|&ancestor| has_local_name(ancestor, names))
}

fn is_heading(node: NodeRef) -> bool {
    has_local_name(node, &["h1", "h2", "h3", "h4", "h5", "h6"])
}

fn can_merge_paragraphs(
    main_thread: &mut MainThread<'_>,
    source: &VisiblePosition,
    destination: &VisiblePosition,
) -> bool {
    let source_position = source.deep_equivalent();
    let destination_position = destination.deep_equivalent();
    let (Some(source_block), Some(destination_block)) = (
        block_of(main_thread, source_position.0),
        block_of(main_thread, destination_position.0),
    ) else {
        return false;
    };

    if has_local_name(source_block, &["blockquote"]) {
        return false;
    }

    // INTEROP: Blink and WebKit intentionally compare the source block's list child with the destination position's
    //          list child. The asymmetry preserves a destination caret's list context when its enclosing block is a
    //          container outside that list. Table cells, in contrast, are compared from both exact positions.
    if nearest_inclusive_ancestor_with_local_name(source_block, &["li"])
        != nearest_inclusive_ancestor_with_local_name(destination_position.0, &["li"])
    {
        return false;
    }
    if nearest_inclusive_ancestor_with_local_name(source_position.0, &["td", "th"])
        != nearest_inclusive_ancestor_with_local_name(destination_position.0, &["td", "th"])
    {
        return false;
    }

    if is_heading(source_block)
        && !local_name(&source_block)
            .zip(local_name(&destination_block))
            .is_some_and(|(source_name, destination_name)| units_equal(source_name, destination_name))
    {
        return false;
    }

    // A position before or after a block is not a paragraph move. A block-owned position adjacent to atomic inline
    // content is an interior caret whose anchor type was lost when represented as a DOM boundary.
    !source.is_before_or_after_containing_block(main_thread)
        && !destination.is_before_or_after_containing_block(main_thread)
}

// Decide how an inserted paragraph range joins the surrounding document after insertion. This deliberately consumes
// rendered positions derived from the mutation-tracked range: wrapper cleanup and list integration may have changed the
// DOM representation, while the logical first and last inserted paragraphs remain stable.
fn should_merge_start(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    selection_start_was_start_of_paragraph: bool,
) -> bool {
    if selection_start_was_start_of_paragraph {
        return false;
    }

    let start = VisiblePosition::create(main_thread, inserted_content.start_boundary(main_thread));
    let previous = start.move_by_character(main_thread, SelectionDirection::Backward);
    let Some(previous) = previous else {
        return false;
    };
    if !start.is_start_of_paragraph(main_thread) {
        return false;
    }
    let start_node = start.deep_equivalent().0;
    if is_br(start_node) {
        return false;
    }

    if let Some(source_block) = block_of(main_thread, start_node)
        && start_node == source_block
        && is_non_list_single_line_container(source_block)
        && !has_visible_children(main_thread, source_block)
    {
        // INTEROP: A boundary-only clipboard paragraph may be represented by an empty block with no rendered caret
        //          inside it. Blink folds that transport wrapper into the preceding paragraph instead of leaving an
        //          empty nested block behind.
        return true;
    }
    can_merge_paragraphs(main_thread, &start, &previous)
}

fn should_merge_end(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    selection_end_was_end_of_paragraph: bool,
) -> bool {
    if selection_end_was_end_of_paragraph {
        return false;
    }

    let end = VisiblePosition::create(main_thread, inserted_content.end_boundary(main_thread));
    let next = end.move_by_character(main_thread, SelectionDirection::Forward);
    let Some(next) = next else {
        return false;
    };
    if !end.is_end_of_paragraph(main_thread) {
        return false;
    }
    if is_br(end.deep_equivalent().0) {
        return false;
    }
    can_merge_paragraphs(main_thread, &end, &next)
}

fn decide_paragraph_integration(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    plan: &BlockReplacementPlan,
) -> ParagraphIntegrationDecision {
    // INTEROP: Determine both seams before moving either paragraph. A start merge can change the visible block at the
    //          other end of a one-paragraph insertion, but it must not change whether the original end seam merges.
    ParagraphIntegrationDecision {
        merge_start: should_merge_start(
            main_thread,
            inserted_content,
            plan.selection_start_was_start_of_paragraph,
        ),
        merge_end: should_merge_end(main_thread, inserted_content, plan.selection_end_was_end_of_paragraph),
    }
}

// --- Completion of the inserted range ---

// Blink passes the replacement endpoints through every text-node join, while Gecko relies on tracked DOM points. Keep
// the equivalent invariant in one place: every join relocates the final caret before removing either node. The caller
// remains responsible only for deciding which semantic seam should be coalesced.
fn merge_left_into_right(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    left: NodeRef,
    right: NodeRef,
) {
    let left_length = length_of(main_thread, left);
    let left_data = data_of(main_thread, left);
    history::replace_data(main_thread, right, 0, 0, left_data.as_units());
    inserted_content.prepare_for_merging_left_text_into_right(main_thread, left, right, left_length);
    history::remove_node(main_thread, left);
}

fn merge_right_into_left(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    left: NodeRef,
    right: NodeRef,
) {
    let left_length = length_of(main_thread, left);
    let right_data = data_of(main_thread, right);
    history::replace_data(main_thread, left, left_length as usize, 0, right_data.as_units());
    inserted_content.prepare_for_merging_right_text_into_left(main_thread, left, right, left_length);
    history::remove_node(main_thread, right);
}

fn adjacent_text_character(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: usize,
    forward: bool,
) -> Option<u16> {
    let length = length_of(main_thread, text) as usize;
    if forward && offset < length {
        return Some(text.read(main_thread).data().units().code_unit_at(offset));
    }
    if !forward && offset > 0 {
        return Some(text.read(main_thread).data().units().code_unit_at(offset - 1));
    }

    let block = block_of(main_thread, text);
    let step = |node: NodeRef| {
        if forward {
            next_in_pre_order(node, block)
        } else {
            previous_in_pre_order(node)
        }
    };
    let mut node = step(text);
    while let Some(current) = node
        && Some(current) != block
    {
        if is_br(current) || is_img(current) || is_prohibited_paragraph_child(current) {
            return None;
        }
        if is_text(current) {
            let data = current.read(main_thread).data().units();
            if !data.is_empty() {
                return Some(if forward {
                    data.code_unit_at(0)
                } else {
                    data.code_unit_at(data.len() - 1)
                });
            }
        }
        node = step(current);
    }
    None
}

/// Pushes the inserted Text nodes whose data normalizing their protected spaces left all ASCII whitespace to `list`.
fn normalize_inserted_nbsp(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    normalized_whitespace: &mut RootedNodes<'_>,
) {
    // INTEROP: Chromium normalizes protected clipboard spaces only when ordinary text surrounds them on both sides.
    with_rooted_nodes(main_thread, |main_thread, text_nodes| {
        inserted_content.push_connected_text_nodes(text_nodes);
        for index in 0..text_nodes.len() {
            let text = text_nodes.get(index);
            if !data_any(main_thread, text, |code_unit| code_unit == NO_BREAK_SPACE) {
                continue;
            }

            let length = length_of(main_thread, text) as usize;
            let mut replacement = Vec::with_capacity(length);
            let mut changed = false;
            for offset in 0..length {
                let mut code_unit = text.read(main_thread).data().units().code_unit_at(offset);
                if code_unit == NO_BREAK_SPACE {
                    let previous = adjacent_text_character(main_thread, text, offset, false);
                    let next = adjacent_text_character(main_thread, text, offset + 1, true);
                    if let (Some(previous), Some(next)) = (previous, next)
                        && !is_space_or_no_break_space(previous)
                        && !is_space_or_no_break_space(next)
                    {
                        code_unit = u16::from(b' ');
                        changed = true;
                    }
                }
                replacement.push(code_unit);
            }
            if changed {
                history::replace_data(main_thread, text, 0, length, Utf16StringUnits::Utf16(&replacement));
                if data_all(main_thread, text, is_ascii_space) {
                    normalized_whitespace.push(text);
                }
            }
        }
    });
}

fn coalesce_normalized_whitespace_in_integrated_end_paragraph(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
    normalized_whitespace: &RootedNodes<'_>,
) {
    if !inserted_content.end_paragraph_was_integrated {
        return;
    }
    let end_node = inserted_content.end_boundary(main_thread).0;
    let integrated_end_block = block_of(main_thread, end_node);

    // INTEROP: Integrating the final pasted paragraph removes a redundant whitespace wrapper in Blink and WebKit.
    //          Coalesce only that newly exposed seam; unrelated clipboard whitespace remains split.
    for index in 0..normalized_whitespace.len() {
        let text = normalized_whitespace.get(index);
        if text.parent().is_none() || integrated_end_block != block_of(main_thread, text) {
            continue;
        }
        // Chromium keeps normalized clipboard whitespace as a separate replacement endpoint after a noninitial text run
        // in a complex paragraph. Its node identity is observable through Selection even though coalescing would
        // serialize to the same HTML. A simple leading text run absorbs its trailing transport whitespace instead.
        let previous_text = text.previous_sibling().filter(|&sibling| is_text(sibling));
        let endpoint_follows_noninitial_text_run = inserted_content.endpoints().end.get(main_thread).0 == text
            && previous_text.is_some_and(|previous| previous.previous_sibling().is_some());
        if endpoint_follows_noninitial_text_run {
            continue;
        }
        if let Some(previous_text) = previous_text {
            merge_right_into_left(main_thread, inserted_content, previous_text, text);
        } else if let Some(next_text) = text.next_sibling().filter(|&sibling| is_text(sibling)) {
            merge_left_into_right(main_thread, inserted_content, text, next_text);
        }
    }
}

fn merge_text_nodes_at_start_of_inserted_content(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
) {
    // INTEROP: Blink completes a replacement by choosing the text node at, immediately before, or immediately after
    //          the inserted range's start, then merging its adjacent text siblings into it. Both replacement endpoints
    //          are relocated by each join so the final selection continues to delimit the inserted content.
    let start = inserted_content.endpoints().start.get(main_thread);
    let mut start_text = Some(start.0).filter(|&node| is_text(node));
    if start_text.is_none() && start.1 > 0 {
        start_text = child_at_index(start.0, start.1 as usize - 1).filter(|&node| is_text(node));
    }
    if start_text.is_none() {
        start_text = child_at_index(start.0, start.1 as usize).filter(|&node| is_text(node));
    }
    let Some(mut start_text) = start_text else {
        return;
    };

    // A protected space can represent the same rendered caret as the start of the following text. Blink resolves that
    // interior position forward before completing the replacement, so retain the following text node and fold the
    // protected-space node into it. At a paragraph boundary the positions are distinct and the space stays put.
    let start_is_interior_protected_whitespace = inserted_content.contains(start_text)
        && !VisiblePosition::create(main_thread, start).is_start_of_paragraph(main_thread)
        && data_all(main_thread, start_text, is_space_or_no_break_space);
    if !start_text.previous_sibling().is_some_and(is_text)
        && start_is_interior_protected_whitespace
        && let Some(next_text) = start_text.next_sibling()
        && is_text(next_text)
        && inserted_content.contains(next_text)
        && data_any(main_thread, next_text, |code_unit| {
            !is_space_or_no_break_space(code_unit)
        })
    {
        start_text = next_text;
    }

    if let Some(previous_text) = start_text.previous_sibling().filter(|&sibling| is_text(sibling)) {
        merge_left_into_right(main_thread, inserted_content, previous_text, start_text);
    }

    if let Some(next_text) = start_text.next_sibling().filter(|&sibling| is_text(sibling)) {
        let following_atomic_content = next_text
            .next_sibling()
            .filter(|&sibling| editing_ignores_content(sibling));
        let mut atomic_run_has_following_inserted_text = false;
        if let Some(following_atomic_content) = following_atomic_content {
            atomic_run_has_following_inserted_text = with_rooted_nodes(main_thread, |main_thread, text_nodes| {
                inserted_content.push_connected_text_nodes(text_nodes);
                text_nodes.as_slice().iter().any(|&text| {
                    is_before_in_tree_order(main_thread, following_atomic_content, text)
                        && data_any(main_thread, text, |code_unit| !is_space_or_no_break_space(code_unit))
                })
            });
        }
        let next_text_is_protected_inserted_whitespace = inserted_content.contains(next_text)
            && inserted_content.replacement_topology == Some(ReplacementTopology::Inline)
            && data_all(main_thread, next_text, is_space_or_no_break_space)
            && following_atomic_content.is_some()
            && !atomic_run_has_following_inserted_text
            && inserted_content.insertion_was_inside_paragraph
            && !inserted_content.insertion_was_after_whitespace;
        if !next_text_is_protected_inserted_whitespace {
            merge_right_into_left(main_thread, inserted_content, start_text, next_text);
        }
    }
}

fn merge_text_nodes_at_end_of_inserted_content(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
) {
    let last_text = with_rooted_nodes(main_thread, |_, text_nodes| {
        inserted_content.push_connected_text_nodes(text_nodes);
        (!text_nodes.is_empty()).then(|| text_nodes.last())
    });
    let Some(last_text) = last_text else {
        return;
    };
    let Some(next_text) = last_text.next_sibling().filter(|&sibling| is_text(sibling)) else {
        return;
    };

    // INTEROP: Blink completes an integrated end paragraph by retaining the endpoint text node and folding both of its
    //          adjacent text siblings into it. The replacement endpoint continues to delimit the inserted content
    //          rather than moving past a prepended protected-space node.
    if let Some(previous_text) = last_text.previous_sibling().filter(|&sibling| is_text(sibling)) {
        let end = inserted_content.endpoints().end.get(main_thread);
        let end_was_in_last_text = end.0 == last_text;
        merge_left_into_right(main_thread, inserted_content, previous_text, last_text);
        if end_was_in_last_text {
            inserted_content.endpoints().end.set(main_thread, (last_text, end.1));
        }
    }
    merge_right_into_left(main_thread, inserted_content, last_text, next_text);
}

fn remove_empty_modifiable_containers(main_thread: &mut MainThread<'_>, inserted_content: &InsertedContent<'_, '_>) {
    with_rooted_nodes(main_thread, |main_thread, empty_containers| {
        with_rooted_nodes(main_thread, |main_thread, inserted_nodes| {
            inserted_content.push_connected_nodes(inserted_nodes);
            for index in 0..inserted_nodes.len() {
                let inserted_node = inserted_nodes.get(index);
                let mut node = Some(inserted_node);
                while let Some(current) = node {
                    if current.is_element()
                        && current.first_child().is_none()
                        && is_modifiable_element(main_thread, current)
                    {
                        empty_containers.push(current);
                    }
                    node = next_in_pre_order(current, Some(inserted_node));
                }
            }
        });

        // INTEROP: Paragraph integration can move every selected child out of a partial formatting ancestor. Blink and
        //          WebKit do not retain those now-unrendered wrappers after replacement completion; block containers
        //          and atomic inline content remain meaningful even without ordinary children.
        for index in 0..empty_containers.len() {
            let container = empty_containers.get(index);
            if container.parent().is_some() {
                history::remove_node(main_thread, container);
            }
        }
    });
}

fn move_end_past_empty_terminal_container(
    main_thread: &mut MainThread<'_>,
    inserted_content: &InsertedContent<'_, '_>,
) {
    let caret = inserted_content.endpoints().end.get(main_thread);
    let end = inserted_content.end_boundary(main_thread);
    if caret != end
        || caret.1 != 0
        || !caret.0.is_element()
        || is_li(caret.0)
        || is_non_list_single_line_container(caret.0)
        || has_visible_children(main_thread, caret.0)
    {
        return;
    }

    // INTEROP: Blink exposes the next visible position when replacement ends in an empty transport container. Empty
    //          paragraph containers and list items remain genuine editable paragraphs and continue to own the caret.
    if let Some(position) = VisiblePosition::create(main_thread, caret).next(main_thread) {
        inserted_content
            .endpoints()
            .end
            .set(main_thread, position.deep_equivalent());
    }
}

// Finalize the mutation-tracked inserted range after its paragraphs have been integrated. Whitespace normalization and
// text-node coalescing are deliberately ordered here so every insertion topology repairs the same logical seams.
fn finalize_inserted_content(
    main_thread: &mut MainThread<'_>,
    inserted_content: &mut InsertedContent<'_, '_>,
    end: BoundaryPoint,
) -> BoundaryPoint {
    inserted_content.begin_completion(main_thread, end);
    // INTEROP: Blink completes structural replacement before normalizing protected clipboard spaces. In particular,
    //          text seams are coalesced while the protected spaces still retain their own observable node identities.
    merge_text_nodes_at_start_of_inserted_content(main_thread, inserted_content);
    if inserted_content.normalize_end_text_seam {
        merge_text_nodes_at_end_of_inserted_content(main_thread, inserted_content);
    }
    let end_before_whitespace_normalization = inserted_content.endpoints().end.get(main_thread);
    with_rooted_nodes(main_thread, |main_thread, normalized_whitespace| {
        normalize_inserted_nbsp(main_thread, inserted_content, normalized_whitespace);
        // INTEROP: Blink stores replacement endpoints as Positions rather than live ranges. Replacing an NBSP with an
        //          ordinary space must therefore leave the already completed endpoint unchanged.
        inserted_content
            .endpoints()
            .end
            .set(main_thread, end_before_whitespace_normalization);
        coalesce_normalized_whitespace_in_integrated_end_paragraph(
            main_thread,
            inserted_content,
            normalized_whitespace,
        );
    });
    remove_empty_modifiable_containers(main_thread, inserted_content);
    move_end_past_empty_terminal_container(main_thread, inserted_content);

    // INTEROP: An atomic inline owns the caret boundary after it. Recompute that boundary after text seam cleanup,
    //          since removing an earlier sibling changes the parent offset while the atomic node itself stays stable.
    if let Some(atomic_boundary) = inserted_content.end_boundary_after_atomic_content(main_thread) {
        inserted_content.endpoints().end.set(main_thread, atomic_boundary);
    }
    inserted_content.endpoints().end.get(main_thread)
}

// --- Redundant style cleanup ---

// Remove inline declarations which merely repeat the inserted element's cascade context. Clipboard serializers use such
// declarations to transport rendered appearance between documents, but retaining them after insertion would make the
// pasted content unnecessarily override its new document.
fn remove_redundant_styles_from_inserted_content(
    main_thread: &mut MainThread<'_>,
    inserted_content: &mut InsertedContent<'_, '_>,
) {
    let style = Utf16FlyString::from_utf8("style");
    with_rooted_nodes(main_thread, |main_thread, styled_elements| {
        with_rooted_nodes(main_thread, |main_thread, inserted_nodes| {
            inserted_content.push_connected_nodes(inserted_nodes);
            for index in 0..inserted_nodes.len() {
                let inserted_node = inserted_nodes.get(index);
                let mut node = Some(inserted_node);
                while let Some(current) = node {
                    if current.is_element() && crate::editing::formatting::has_attribute(main_thread, current, &style) {
                        styled_elements.push(current);
                    }
                    node = next_in_pre_order(current, Some(inserted_node));
                }
            }
        });

        // INTEROP: Blink and WebKit remove styles supplied by matched rules and the insertion context after inserting
        //          the fragment. Comparing the two cascades directly gives us the same property-level decision without
        //          making speculative live DOM mutations, which would be observable and would create bogus undo
        //          commands.
        for index in 0..styled_elements.len() {
            let element = styled_elements.get(index);
            if element.parent().is_none() {
                continue;
            }
            match hooks::inline_style_without_redundant_declarations(main_thread, element) {
                InlineStyleRedundancy::Retained(None) => {}
                InlineStyleRedundancy::Retained(Some(serialized_style)) => {
                    history::set_attribute_value(main_thread, element, &style, serialized_style);
                }
                InlineStyleRedundancy::AllRedundant => {
                    let should_unwrap = element.class_id().is_a(NodeClassId::HTMLSpanElement)
                        && attribute_count(element) == 1
                        && element.first_child().is_some();
                    history::remove_attribute(main_thread, element, &style);
                    if !should_unwrap {
                        continue;
                    }
                    let first_child = element.first_child().expect("the span has children");
                    let last_child = element.last_child().expect("the span has children");
                    unwrap_preserving_ranges(main_thread, element);
                    inserted_content.did_replace_node(element, first_child, last_child);
                }
            }
        }
    });
}

// --- The replacement ---

fn begins_with_list_content(node: NodeRef) -> bool {
    if is_li(node) || is_list(node) {
        return true;
    }
    node.first_child().is_some_and(is_list)
}

fn can_merge_paragraph_contents(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement) && is_non_list_single_line_container(node)
}

fn are_same_list_type(first: NodeRef, second: NodeRef) -> bool {
    (first.class_id().is_a(NodeClassId::HTMLUListElement) && second.class_id().is_a(NodeClassId::HTMLUListElement))
        || (first.class_id().is_a(NodeClassId::HTMLOListElement)
            && second.class_id().is_a(NodeClassId::HTMLOListElement))
}

fn integrate_first_pasted_list(
    main_thread: &mut MainThread<'_>,
    inserted_content: &mut InsertedContent<'_, '_>,
    destination_block: NodeRef,
) {
    let Some(destination_parent) = destination_block.parent() else {
        return;
    };
    if !is_li(destination_block) {
        return;
    }

    let pasted_list = inserted_content.first_node;
    let (Some(first_item), Some(last_item)) = (pasted_list.first_child(), pasted_list.last_child()) else {
        return;
    };
    if !are_same_list_type(pasted_list, destination_parent) {
        return;
    }

    while let Some(child) = pasted_list.first_child() {
        let parent = pasted_list.parent().expect("the pasted list is inserted");
        let index = index_of(main_thread, pasted_list);
        move_preserving_ranges(main_thread, child, parent, index);
    }
    history::remove_node(main_thread, pasted_list);
    inserted_content.did_replace_node(pasted_list, first_item, last_item);
}

fn is_at_end_of(main_thread: &MainThread<'_>, (node, offset): BoundaryPoint, ancestor: NodeRef) -> bool {
    if is_text(node) {
        if offset != length_of(main_thread, node) {
            return false;
        }
    } else {
        // INTEROP: A trailing br is a placeholder for the caret, not content after the rendered paragraph.
        let mut child = child_at_index(node, offset as usize);
        while let Some(current) = child {
            if !is_br(current) {
                return false;
            }
            child = current.next_sibling();
        }
    }

    let mut current = node;
    while current != ancestor {
        let Some(parent) = current.parent() else {
            return false;
        };
        let mut sibling = current.next_sibling();
        while let Some(next) = sibling {
            if !is_br(next) {
                return false;
            }
            sibling = next.next_sibling();
        }
        current = parent;
    }
    true
}

fn has_mergeable_visible_children(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    if child_count(node) == 1 && node.first_child().is_some_and(is_br) {
        return false;
    }
    has_visible_children(main_thread, node)
}

fn restore_trailing_break(main_thread: &mut MainThread<'_>, block: NodeRef, trailing_break: NodeRef) {
    if block.last_child() == Some(trailing_break) {
        return;
    }
    if trailing_break.parent().is_some() {
        let new_index = child_count(block);
        move_preserving_ranges(main_thread, trailing_break, block, new_index);
    } else {
        history::insert_node_before(main_thread, trailing_break, block, None);
    }
}

fn first_text_descendant(node: NodeRef) -> Option<NodeRef> {
    let mut current = Some(node);
    while let Some(descendant) = current {
        if is_text(descendant) {
            return Some(descendant);
        }
        current = next_in_pre_order(descendant, Some(node));
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockInsertionMode {
    SplitDestination,
    InsertAfterContainingBlock,
    InsertAtInternalParagraphBoundary,
    InsertInsideListItem,
    InsertInsideEmptyBlock,
}

// Capture the immutable facts needed to choose the initial insertion topology. Paragraph merging is intentionally not
// part of this plan: it is decided from the rendered, mutation-tracked inserted range after insertion and cleanup.
struct BlockReplacementPlan {
    selection_start_was_start_of_paragraph: bool,
    selection_end_was_end_of_paragraph: bool,
    fragment_begins_with_list: bool,
    insertion_mode: BlockInsertionMode,
}

fn make_block_replacement_plan(
    main_thread: &mut MainThread<'_>,
    insertion_boundary: BoundaryPoint,
    destination_block: NodeRef,
    inserted_content: &InsertedContent<'_, '_>,
) -> BlockReplacementPlan {
    let visible_insertion_position = VisiblePosition::create(main_thread, insertion_boundary);
    let selection_start_was_start_of_paragraph = visible_insertion_position.is_start_of_paragraph(main_thread);
    let selection_end_was_end_of_paragraph = visible_insertion_position.is_end_of_paragraph(main_thread);
    let selection_start_was_start_of_block = visible_insertion_position.is_start_of_containing_block(main_thread);
    let selection_end_was_end_of_block = visible_insertion_position.is_end_of_containing_block(main_thread);
    let destination_is_list_item = is_li(destination_block);
    let fragment_begins_with_list = begins_with_list_content(inserted_content.first_node);

    let insertion_mode = if destination_is_list_item && !fragment_begins_with_list {
        BlockInsertionMode::InsertInsideListItem
    } else if !destination_is_list_item && !has_mergeable_visible_children(main_thread, destination_block) {
        BlockInsertionMode::InsertInsideEmptyBlock
    } else if selection_end_was_end_of_paragraph && selection_end_was_end_of_block {
        BlockInsertionMode::InsertAfterContainingBlock
    } else if (selection_start_was_start_of_paragraph && !selection_start_was_start_of_block)
        || (selection_end_was_end_of_paragraph && !selection_end_was_end_of_block)
    {
        // INTEROP: Blink and WebKit keep a flow container intact when inserting at a br-delimited paragraph boundary.
        //          The fragment is inserted between its paragraphs; only an insertion inside paragraph contents
        //          requires splitting the containing block.
        BlockInsertionMode::InsertAtInternalParagraphBoundary
    } else {
        BlockInsertionMode::SplitDestination
    };
    BlockReplacementPlan {
        selection_start_was_start_of_paragraph,
        selection_end_was_end_of_paragraph,
        fragment_begins_with_list,
        insertion_mode,
    }
}

fn canonicalize_inserted_content_end(
    main_thread: &mut MainThread<'_>,
    boundary: BoundaryPoint,
    fragment: &ReplacementFragment,
    plan: &BlockReplacementPlan,
) -> BoundaryPoint {
    // INTEROP: When paste splits a paragraph, Blink's end interchange newline advances the visible end through an
    //          empty transport paragraph into the destination suffix. At the original paragraph end, the empty
    //          paragraph is genuine inserted content and continues to own the caret.
    if !fragment.has_interchange_newline_at_end {
        return boundary;
    }

    let visible_end = VisiblePosition::create(main_thread, boundary);
    let next = visible_end.next(main_thread);
    let end_block = block_of(main_thread, visible_end.deep_equivalent().0);
    if let Some(end_block) = end_block
        && is_li(end_block)
        && let Some(next) = next
        && let Some(next_block) = block_of(main_thread, next.deep_equivalent().0)
        && is_li(next_block)
        && next_block != end_block
        && next_block.parent() == end_block.parent()
    {
        return next.deep_equivalent();
    }
    if (plan.selection_end_was_end_of_paragraph || !visible_end.is_end_of_paragraph(main_thread) || next.is_none())
        && !visible_end.is_start_of_paragraph(main_thread)
        && let Some(end_block) = end_block
        && is_li(end_block)
        && let Some(end_block_parent) = end_block.parent()
    {
        // INTEROP: Blink materializes a terminal interchange newline after list content as a new empty item when
        //          there is no following paragraph to receive it. Clipboard serialization removes the empty transport
        //          item, so this is the phase which restores the rendered paragraph it represented.
        let new_list_item = create_html_element(main_thread, boundary.0.document(), "li");
        history::insert_node_before(main_thread, new_list_item, end_block_parent, end_block.next_sibling());
        return (new_list_item, 0);
    }

    let mut traversal_start = boundary.0;
    let is_empty_placeholder = boundary.1 == 0
        && boundary.0.class_id().is_a(NodeClassId::HTMLElement)
        && !is_li(boundary.0)
        && boundary.0.first_child().is_some_and(is_br);
    if is_empty_placeholder && plan.selection_end_was_end_of_paragraph {
        return boundary;
    }
    if !is_empty_placeholder {
        let Some(block) = block_of(main_thread, boundary.0) else {
            return boundary;
        };
        if !is_at_end_of(main_thread, boundary, block) {
            return boundary;
        }
        traversal_start = block;
    }

    let mut ancestor = Some(traversal_start);
    while let Some(current) = ancestor
        && current.parent().is_some()
    {
        if is_editing_host(main_thread, current) {
            break;
        }
        let mut sibling = current.next_sibling();
        while let Some(next_sibling) = sibling {
            if let Some(text) = first_text_descendant(next_sibling) {
                return (text, 0);
            }
            sibling = next_sibling.next_sibling();
        }
        ancestor = current.parent();
    }
    boundary
}

fn replace_selection_with_block_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    range_start: BoundaryPoint,
    destination_block: NodeRef,
    replacement_fragment: &ReplacementFragment,
    inserted_content: &mut InsertedContent<'_, '_>,
) {
    inserted_content.track_replacement_boundary(main_thread, range_start, ReplacementTopology::Block);
    let plan = make_block_replacement_plan(main_thread, range_start, destination_block, inserted_content);
    let destination_trailing_break = destination_block.last_child().filter(|&child| is_br(child));
    let mut right_block = None;
    match plan.insertion_mode {
        BlockInsertionMode::InsertInsideListItem | BlockInsertionMode::InsertAtInternalParagraphBoundary => {
            // INTEROP: Blink reserves its list-item insertion path for fragments which begin with list content.
            //          Ordinary block fragments remain inside the destination list item and participate in paragraph
            //          merging there.
            let insertion_boundary = split_inline_ancestors_at_boundary(main_thread, range_start, destination_block);
            let reference = child_at_index(destination_block, insertion_boundary.1 as usize);
            inserted_content.insert_before(main_thread, destination_block, reference);
        }
        BlockInsertionMode::InsertInsideEmptyBlock => {
            // INTEROP: Blink replaces an empty paragraph's placeholder with block content inside that paragraph instead
            //          of splitting the paragraph and placing the inserted blocks beside it.
            if child_count(destination_block) == 1
                && let Some(placeholder) = destination_block.first_child()
                && is_br(placeholder)
            {
                history::remove_node(main_thread, placeholder);
            } else {
                remove_extraneous_line_breaks_at_the_end_of_node(main_thread, destination_block);
            }
            inserted_content.insert_before(main_thread, destination_block, None);
        }
        BlockInsertionMode::InsertAfterContainingBlock => {
            let parent = destination_block.parent().expect("the destination block has a parent");
            inserted_content.insert_before(main_thread, parent, destination_block.next_sibling());
        }
        BlockInsertionMode::SplitDestination => {
            let split = split_containing_block_at_boundary(main_thread, range_start, destination_block);
            right_block = Some(split);
            let parent = destination_block.parent().expect("the destination block has a parent");
            inserted_content.insert_before(main_thread, parent, Some(split));
        }
    }
    remove_redundant_styles_from_inserted_content(main_thread, inserted_content);

    // INTEROP: Blink integrates a pasted list with a destination list of the same type. Leaving the list wrapper in
    //          place would create a nested list between the two halves of the destination list item.
    integrate_first_pasted_list(main_thread, inserted_content, destination_block);
    inserted_content.begin_tracking_content_boundaries(main_thread);
    let paragraph_integration = decide_paragraph_integration(main_thread, inserted_content, &plan);
    // INTEROP: A trailing br remains a list-item terminator when insertion splits an existing paragraph. At the
    //          paragraph's visible end it is only a caret placeholder, and the inserted block content supersedes it.
    if plan.insertion_mode == BlockInsertionMode::InsertInsideListItem
        && plan.selection_end_was_end_of_paragraph
        && !replacement_fragment.has_interchange_newline_at_end
        && let Some(trailing_break) = destination_trailing_break
    {
        history::remove_node(main_thread, trailing_break);
    }
    let first_inserted = inserted_content.first_node;
    if !paragraph_integration.merge_start {
        // INTEROP: Splitting a block before a fragment whose first paragraph cannot merge can leave collapsible
        //          whitespace at the end of the destination prefix. Blink protects that rendered space.
        let insertion_boundary = inserted_content.insertion_boundary(main_thread);
        canonicalize_whitespace(
            main_thread,
            insertion_boundary,
            CanonicalizeWhitespaceMode::AfterNodeInsertion,
        );
    }

    if paragraph_integration.merge_start {
        if plan.insertion_mode == BlockInsertionMode::InsertAfterContainingBlock
            && let Some(trailing_break) = destination_trailing_break
        {
            history::remove_node(main_thread, trailing_break);
        }
        let merge_offset = child_count(destination_block);
        if has_visible_children(main_thread, destination_block) {
            remove_extraneous_line_breaks_at_the_end_of_node(main_thread, first_inserted);
        }
        let destination = match plan.insertion_mode {
            BlockInsertionMode::InsertInsideListItem | BlockInsertionMode::InsertAtInternalParagraphBoundary => {
                (destination_block, index_of(main_thread, first_inserted))
            }
            _ => (destination_block, merge_offset),
        };
        let transfer_options = ParagraphTransferOptions {
            source_style: if is_li(destination_block) {
                ParagraphTransferStyle::MatchDestination
            } else {
                ParagraphTransferStyle::PreserveVisualAppearance
            },
            ..ParagraphTransferOptions::default()
        };
        let transferred_paragraph =
            transfer_paragraph_contents(main_thread, first_inserted, destination, transfer_options);
        canonicalize_whitespace(
            main_thread,
            (destination_block, merge_offset),
            CanonicalizeWhitespaceMode::AfterNodeInsertion,
        );
        inserted_content.did_replace_node(first_inserted, destination_block, destination_block);
        inserted_content.did_move_start_paragraph(main_thread, transferred_paragraph.start);
        if plan.insertion_mode == BlockInsertionMode::InsertAfterContainingBlock
            && let Some(trailing_break) = destination_trailing_break
        {
            restore_trailing_break(main_thread, destination_block, trailing_break);
        }
    } else if !has_visible_children(main_thread, destination_block) {
        history::remove_node(main_thread, destination_block);
    }

    let last_inserted = inserted_content.last_node;
    let can_merge_end_with_destination_suffix = matches!(
        plan.insertion_mode,
        BlockInsertionMode::SplitDestination | BlockInsertionMode::InsertAtInternalParagraphBoundary
    );
    let can_merge_last_inserted = |main_thread: &mut MainThread<'_>| {
        last_inserted.parent().is_some()
            && can_merge_paragraph_contents(last_inserted)
            && has_mergeable_visible_children(main_thread, last_inserted)
    };
    if plan.insertion_mode == BlockInsertionMode::InsertInsideListItem
        && paragraph_integration.merge_end
        && can_merge_last_inserted(main_thread)
    {
        if has_visible_children(main_thread, destination_block) {
            remove_extraneous_line_breaks_at_the_end_of_node(main_thread, last_inserted);
        }
        inserted_content.will_integrate_end_paragraph(main_thread, last_inserted);
        let destination = (destination_block, index_of(main_thread, last_inserted));
        let transferred_paragraph = transfer_paragraph_contents(
            main_thread,
            last_inserted,
            destination,
            ParagraphTransferOptions::default(),
        );
        inserted_content.did_replace_node(last_inserted, destination_block, destination_block);
        let caret = finalize_inserted_content(main_thread, inserted_content, transferred_paragraph.end);
        if let Some(trailing_break) = destination_trailing_break {
            restore_trailing_break(main_thread, destination_block, trailing_break);
        }
        selection_core::collapse_selection(main_thread, document, caret);
    } else if can_merge_end_with_destination_suffix
        && paragraph_integration.merge_end
        && can_merge_last_inserted(main_thread)
    {
        // INTEROP: Blink also coalesces the end seam when list-leading content ends in a plain single-text paragraph.
        //          More complex final paragraphs retain their source and destination text-node boundary.
        let merge_end_text_seam = plan.fragment_begins_with_list
            && child_count(last_inserted) == 1
            && last_inserted.first_child().is_some_and(is_text);
        if merge_end_text_seam {
            inserted_content.normalize_end_text_seam = true;
        }
        let mut caret = inserted_content.end_boundary(main_thread);
        let merge_offset = child_count(last_inserted);
        let mut whitespace_boundary = None;
        inserted_content.will_integrate_end_paragraph(main_thread, last_inserted);
        if plan.insertion_mode == BlockInsertionMode::InsertAtInternalParagraphBoundary {
            let insertion_offset = index_of(main_thread, last_inserted);
            let transfer_options = ParagraphTransferOptions {
                source_style: ParagraphTransferStyle::PreserveVisualAppearance,
                ..ParagraphTransferOptions::default()
            };
            let transferred_paragraph = transfer_paragraph_contents(
                main_thread,
                last_inserted,
                (destination_block, insertion_offset),
                transfer_options,
            );
            inserted_content.did_replace_node(
                last_inserted,
                transferred_paragraph.first_node,
                transferred_paragraph.last_node,
            );
            caret = transferred_paragraph.end;
            whitespace_boundary = Some((destination_block, insertion_offset + merge_offset));
        } else {
            let transfer_seam = if child_count(last_inserted) == 1 && last_inserted.first_child().is_some_and(is_text) {
                ParagraphTransferSeam::CoalesceDestinationText
            } else {
                ParagraphTransferSeam::Preserve
            };
            let transfer_options = ParagraphTransferOptions {
                destination_style: ParagraphTransferStyle::PreserveVisualAppearance,
                seam: transfer_seam,
                ..ParagraphTransferOptions::default()
            };
            let right_block = right_block.expect("splitting the destination made a right block");
            let transferred_paragraph = transfer_paragraph_contents(
                main_thread,
                right_block,
                (last_inserted, merge_offset),
                transfer_options,
            );
            if let Some(seam) = transferred_paragraph.destination_text_seam {
                caret = seam;
                whitespace_boundary = Some(seam);
            }
        }
        canonicalize_whitespace(
            main_thread,
            whitespace_boundary.unwrap_or((last_inserted, merge_offset)),
            CanonicalizeWhitespaceMode::AfterNodeInsertion,
        );
        let caret = finalize_inserted_content(main_thread, inserted_content, caret);
        let caret = canonicalize_inserted_content_end(main_thread, caret, replacement_fragment, &plan);
        selection_core::collapse_selection(main_thread, document, caret);
    } else {
        let caret = inserted_content.end_boundary(main_thread);
        if plan.insertion_mode != BlockInsertionMode::SplitDestination {
            // The insertion remained inside its destination block, so there is no separate right block to merge.
        } else if let Some(right_block) = right_block {
            if !has_visible_children(main_thread, right_block) {
                history::remove_node(main_thread, right_block);
            } else if let Some(leading_text) = first_text_descendant(right_block)
                && length_of(main_thread, leading_text) > 0
                && is_ascii_space(leading_text.read(main_thread).data().units().code_unit_at(0))
            {
                // INTEROP: Chromium protects an ordinary leading space in place. If the split leaves a whitespace-only
                //          text node before inline content, it instead adds a protected space and retains that node.
                let count = if data_all(main_thread, leading_text, is_ascii_space) {
                    0
                } else {
                    1
                };
                history::replace_data(
                    main_thread,
                    leading_text,
                    0,
                    count,
                    Utf16StringUnits::Utf16(&[NO_BREAK_SPACE]),
                );
            } else {
                canonicalize_whitespace(
                    main_thread,
                    (right_block, 0),
                    CanonicalizeWhitespaceMode::AfterNodeInsertion,
                );
            }
        }
        let caret = finalize_inserted_content(main_thread, inserted_content, caret);
        let caret = canonicalize_inserted_content_end(main_thread, caret, replacement_fragment, &plan);
        selection_core::collapse_selection(main_thread, document, caret);
    }
}

fn replace_selection_with_inline_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    range: NonNull<RangeCell>,
    replacement_fragment: &ReplacementFragment,
    inserted_content: &mut InsertedContent<'_, '_>,
) {
    let (range_start, _) = boundary_points_of(main_thread, range);
    inserted_content.track_replacement_boundary(main_thread, range_start, ReplacementTopology::Inline);

    with_rooted_nodes(main_thread, |main_thread, descendants| {
        let fragment = replacement_fragment.fragment;
        let mut node = next_in_pre_order(fragment, Some(fragment));
        while let Some(descendant) = node {
            descendants.push(descendant);
            node = next_in_pre_order(descendant, Some(fragment));
        }

        let (range_start, _) = boundary_points_of(main_thread, range);
        let start_container = range_start.0;
        if is_block_node(main_thread, start_container) {
            with_rooted_nodes(main_thread, |main_thread, collapsed_block_props| {
                let mut child = start_container.first_child();
                while let Some(current) = child {
                    if is_editable(main_thread, current)
                        && is_collapsed_block_prop(main_thread, current)
                        && index_of(main_thread, current) >= range_start.1
                    {
                        collapsed_block_props.push(current);
                    }
                    child = current.next_sibling();
                }
                for index in 0..collapsed_block_props.len() {
                    history::remove_node(main_thread, collapsed_block_props.get(index));
                }
            });
        }

        let (range_start, _) = boundary_points_of(main_thread, range);
        let containing_block = block_of(main_thread, range_start.0).expect("an editable node has a block node");
        let insertion = prepare_inline_insertion_boundary(main_thread, range_start, containing_block);
        set_range_boundary(main_thread, range, insertion.boundary, StartOrEnd::Start);
        // SAFETY: The selection keeps its range alive.
        crate::dom::range::collapse(unsafe { range.as_ref() }.core(), true);
        hooks::range_collapsed(main_thread, range);

        inserted_content.insert_into_range(main_thread, range, fragment);
        remove_redundant_styles_from_inserted_content(main_thread, inserted_content);
        inserted_content.begin_tracking_content_boundaries(main_thread);

        let first_inserted = inserted_content.first_node;
        if insertion.split_destination_style {
            canonicalize_whitespace(
                main_thread,
                (first_inserted, 0),
                CanonicalizeWhitespaceMode::AfterNodeInsertion,
            );
        }

        // INTEROP: Clipboard serialization has already protected whitespace adjacent to atomic inline content. Chromium
        //          only rebalances the outer replacement boundary here; re-canonicalizing each inserted atomic node can
        //          turn the protected space after it back into collapsible whitespace.
        if !is_text(first_inserted) {
            canonicalize_whitespace(
                main_thread,
                (first_inserted, 0),
                CanonicalizeWhitespaceMode::AfterNodeInsertion,
            );
        }
        let end_boundary = inserted_content.end_boundary(main_thread);
        canonicalize_whitespace(
            main_thread,
            end_boundary,
            CanonicalizeWhitespaceMode::AfterNodeInsertion,
        );

        let caret = inserted_content.end_boundary(main_thread);
        let last_inserted = inserted_content.last_node;
        if is_text(last_inserted) && !replacement_fragment.has_interchange_newline_at_start {
            let ends_in_protected_whitespace = data_all(main_thread, last_inserted, is_space_or_no_break_space);
            if !ends_in_protected_whitespace || replacement_fragment.contains_only_text {
                inserted_content.normalize_end_text_seam = true;
            }
        }
        let caret = finalize_inserted_content(main_thread, inserted_content, caret);

        if let Some(current_range) = active_range(main_thread, document) {
            let (current_start, _) = boundary_points_of(main_thread, current_range);
            if is_block_node(main_thread, current_start.0) && !has_visible_children(main_thread, current_start.0) {
                let line_break = create_html_element(main_thread, document, "br");
                history::insert_node_before(main_thread, line_break, current_start.0, None);
            }
        }

        selection_core::collapse_selection(main_thread, document, caret);
        for index in 0..descendants.len() {
            fix_disallowed_ancestors_of_node(main_thread, descendants.get(index));
        }
    });
}

/// Replaces the collapsed active range of `document` with the children of `fragment`, as the selection-replacement
/// command of other browsers does for pastes and insertHTML.
pub(crate) fn replace_selection_with_fragment(main_thread: &mut MainThread<'_>, document: NodeRef, fragment: NodeRef) {
    let Some(range) = active_range(main_thread, document) else {
        return;
    };
    let (range_start, range_end) = boundary_points_of(main_thread, range);
    assert!(range_start == range_end, "the active range is collapsed");

    with_rooted_nodes(main_thread, |main_thread, nodes| {
        // NB: The fragment stays alive for as long as the list holds it.
        nodes.push(fragment);
        let replacement_fragment = ReplacementFragment::new(main_thread, fragment);
        let mut child = fragment.first_child();
        while let Some(current) = child {
            nodes.push(current);
            child = current.next_sibling();
        }
        if nodes.len() == 1 {
            return;
        }

        with_rooted_nodes(main_thread, |main_thread, children| {
            for index in 1..nodes.len() {
                children.push(nodes.get(index));
            }
            with_rooted_nodes(main_thread, |main_thread, text_nodes| {
                for index in 0..children.len() {
                    let child = children.get(index);
                    let mut node = Some(child);
                    while let Some(current) = node {
                        if is_text(current) {
                            text_nodes.push(current);
                        }
                        node = next_in_pre_order(current, Some(child));
                    }
                }
                let mut inserted_content = InsertedContent::new(children, text_nodes);

                let (range_start, _) = boundary_points_of(main_thread, range);
                let destination_block = block_of(main_thread, range_start.0);
                if replacement_fragment.contains_block_content
                    && let Some(destination_block) = destination_block
                    && Some(destination_block) != editing_host(main_thread, range_start.0)
                {
                    replace_selection_with_block_fragment(
                        main_thread,
                        document,
                        range_start,
                        destination_block,
                        &replacement_fragment,
                        &mut inserted_content,
                    );
                    return;
                }

                replace_selection_with_inline_fragment(
                    main_thread,
                    document,
                    range,
                    &replacement_fragment,
                    &mut inserted_content,
                );
            });
        });
    });
}
