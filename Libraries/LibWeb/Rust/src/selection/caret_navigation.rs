/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Caret navigation: the caret positions a caret moves to by character, word, line, page, paragraph or to the edge of
//! its editing host, worked out over the DOM and the facts the render state publishes about the document's layout,
//! without changing the selection. Editing operations use it to share the same model of rendered text, atomic inline
//! content, empty lines, and editing-host boundaries as keyboard navigation.
//!
//! INTEROP: The web editing specifications do not define caret navigation in enough detail to implement it directly.
//!          This follows the architecture used by other engines: compute a visual caret destination without changing
//!          the selection, then apply that result as a single selection mutation.
//!
//! NB: Nothing here runs script or changes the tree. Every node the navigation holds is in the tree of the node it
//!     starts from, which its caller keeps alive, or is connected to the document, so the layout updates it asks for
//!     on the way, which can allocate, keep every node it holds alive.

use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::css::css_enums::{keyword, white_space_collapse};
use crate::css::css_pixels::CssPixels;
use crate::css::property_metadata::property_id;
use crate::dom::editability;
use crate::dom::hooks::{self, TextSegmenterGranularity};

use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_slice;
use crate::editing::algorithms::{
    BoundaryPoint, child_at_index, editing_ignores_content, is_block_display, is_br, is_prohibited_paragraph_child,
    is_text, next_in_pre_order, previous_in_pre_order, resolved_keyword,
};
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts::kind_is_replaced_box;
use crate::layout::query::inline_cursor::{LineEdge, OppositeRun, RunExtent};
use crate::layout::script_entries::{
    FfiCaretPosition, layout_script_forced_break_ends_empty_line, layout_script_paintable_absolute_padding_box_rect,
};
use crate::layout::shell_reads::layout_row_containing_block_if_live;
use crate::painting::ffi::{
    FfiInlineCaretPosition, FfiInlineCaretPositionKind, FfiInlineLine, FfiOptionalCssPixels,
    render_state_adjacent_caret_line, render_state_caret_inline_coordinate, render_state_caret_line,
    render_state_caret_line_block_coordinate, render_state_caret_line_outside_atomic_inlines,
    render_state_caret_position_at_inline_coordinate, render_state_caret_position_at_line_edge,
    render_state_has_paintable_row, render_state_text_character_step, render_state_text_edge,
    render_state_text_has_rendered_text, render_state_text_has_rendered_text_after,
    render_state_text_has_rendered_text_before, render_state_text_rendered_edge_line,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use ak::character_types::is_ascii_space;

unsafe extern "C" {
    fn unicode_segmenter_previous_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_next_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_is_current_boundary_word_like(segmenter: *const c_void) -> bool;
    safe fn unicode_code_point_has_punctuation_general_category(code_point: u32) -> bool;
    safe fn unicode_code_point_has_separator_general_category(code_point: u32) -> bool;
    safe fn unicode_code_point_has_symbol_general_category(code_point: u32) -> bool;
    safe fn unicode_code_point_extends_grapheme_cluster(code_point: u32) -> bool;
    pub(crate) safe fn unicode_code_point_has_mark_general_category(code_point: u32) -> bool;
}

/// Whether a selection modification moves the caret, collapsing the selection, or extends the selection.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionAlteration {
    Move,
    Extend,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionDirection {
    Forward,
    Backward,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionGranularity {
    Character,
    Word,
    Line,
    Page,
    LineBoundary,
    ParagraphBoundary,
    PhysicalLineBoundary,
    /// The boundary of the active editing host, which is the effective document for contenteditable navigation.
    DocumentBoundary,
}

/// What comes first next to a visible position, within the block that holds it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjacentContent {
    BlockBoundary,
    ParagraphBoundary,
    RenderedContent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Location {
    node: NodeRef,
    offset: usize,
    downstream: bool,
}

impl Location {
    fn downstream(node: NodeRef, offset: usize) -> Self {
        Self {
            node,
            offset,
            downstream: true,
        }
    }
}

// Unicode word boundaries provide candidate stops, while browser editing behavior decides which candidates a command
// crosses. Separators, punctuation, and word content therefore remain distinct through navigation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WordSegmentKind {
    Word,
    Punctuation,
    Separator,
}

fn code_point_has_separator_general_category(code_point: u32) -> bool {
    match code_point {
        0x20 => true,
        0..0x80 => false,
        _ => unicode_code_point_has_separator_general_category(code_point),
    }
}

fn code_point_has_punctuation_or_symbol_general_category(code_point: u32) -> bool {
    if code_point < 0x80 {
        // NB: The ASCII code points in the punctuation and symbol general categories.
        return b"!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~".contains(&(code_point as u8));
    }
    unicode_code_point_has_punctuation_general_category(code_point)
        || unicode_code_point_has_symbol_general_category(code_point)
}

fn code_point_extends_grapheme_cluster(code_point: u32) -> bool {
    code_point >= 0x80 && unicode_code_point_extends_grapheme_cluster(code_point)
}

/// Whether moving or deleting by words goes on past `word`, a segment that a word segmenter found: a segment of
/// punctuation, symbols or separators, along with what extends their grapheme clusters, as LibUnicode's
/// Segmenter::should_continue_beyond_word() decides.
pub(crate) fn should_continue_beyond_word(word: Utf16StringUnits<'_>) -> bool {
    let mut has_base = false;
    for code_point in char::decode_utf16((0..word.len()).map(|index| word.code_unit_at(index)))
        .map(|code_point| code_point.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from))
    {
        if code_point_has_punctuation_or_symbol_general_category(code_point)
            || code_point_has_separator_general_category(code_point)
        {
            has_base = true;
        } else if !code_point_extends_grapheme_cluster(code_point) {
            return false;
        }
    }
    has_base
}

fn word_segment_kind(segment: Utf16StringUnits<'_>) -> WordSegmentKind {
    let code_points = || {
        char::decode_utf16((0..segment.len()).map(|index| segment.code_unit_at(index)))
            .map(|code_point| code_point.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from))
    };
    if code_points().all(code_point_has_separator_general_category) {
        return WordSegmentKind::Separator;
    }
    // Symbols, such as ">", "+" or an emoji, stop word movement as punctuation does, and so does a symbol written with
    // what attaches to it, such as the variation selector of an emoji.
    let mut has_punctuation_or_symbol = false;
    for code_point in code_points() {
        if code_point_has_punctuation_or_symbol_general_category(code_point) {
            has_punctuation_or_symbol = true;
        } else if !code_point_extends_grapheme_cluster(code_point) {
            return WordSegmentKind::Word;
        }
    }
    if has_punctuation_or_symbol {
        WordSegmentKind::Punctuation
    } else {
        WordSegmentKind::Word
    }
}

/// A segmenter that a text node keeps of its data, see hooks::cached_text_segmenter(), which nothing can change while
/// the main thread token is borrowed.
pub(crate) struct CachedSegmenter<'a> {
    segmenter: NonNull<c_void>,
    _main_thread: PhantomData<&'a MainThread<'a>>,
}

impl<'a> CachedSegmenter<'a> {
    /// # Safety
    ///
    /// `segmenter` must be a segmenter that hooks::cached_text_segmenter() gave for a node that is live for `'a`.
    pub(crate) unsafe fn new(segmenter: NonNull<c_void>, _main_thread: &'a MainThread<'_>) -> Self {
        Self {
            segmenter,
            _main_thread: PhantomData,
        }
    }

    /// The boundary after `offset` (`forward`), or before it.
    fn boundary(&self, offset: usize, forward: bool) -> Option<usize> {
        if forward {
            self.next_boundary(offset, false)
        } else {
            self.previous_boundary(offset, false)
        }
    }

    /// The boundary before `offset`, or at it where `inclusive` is set.
    pub(crate) fn previous_boundary(&self, offset: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: The node keeps the segmenter, and segments its data with it, while it lives. Nothing changes the node
        //         or its data while the main thread token is borrowed, and only the main thread uses the segmenter.
        let found = unsafe {
            unicode_segmenter_previous_boundary(self.segmenter.as_ptr(), offset, inclusive, &raw mut boundary)
        };
        found.then_some(boundary)
    }

    /// The boundary after `offset`, or at it where `inclusive` is set.
    pub(crate) fn next_boundary(&self, offset: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: As for previous_boundary().
        let found =
            unsafe { unicode_segmenter_next_boundary(self.segmenter.as_ptr(), offset, inclusive, &raw mut boundary) };
        found.then_some(boundary)
    }

    /// Whether the segment that ends at the boundary the segmenter found last is word-like.
    pub(crate) fn is_current_boundary_word_like(&self) -> bool {
        // SAFETY: As for previous_boundary().
        unsafe { unicode_segmenter_is_current_boundary_word_like(self.segmenter.as_ptr()) }
    }
}

/// The grapheme cluster boundary after `offset` in the data of the Text node `text` (`forward`), or before it.
pub(crate) fn grapheme_boundary(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: usize,
    forward: bool,
) -> Option<usize> {
    match grapheme_boundary_without_segmenter(&text.read(main_thread).data().units(), offset, forward) {
        Ok(boundary) => boundary,
        Err(()) => {
            let segmenter = hooks::cached_text_segmenter(main_thread, text, TextSegmenterGranularity::Grapheme);
            // SAFETY: The segmenter is the one the text node keeps, which is live.
            unsafe { CachedSegmenter::new(segmenter, main_thread) }.boundary(offset, forward)
        }
    }
}

/// The grapheme cluster boundary after `offset` in `units` (`forward`), or before it, where it can be found without
/// asking ICU, or an error where the text's grapheme segmenter has to find it.
fn grapheme_boundary_without_segmenter(
    units: &Utf16StringUnits<'_>,
    offset: usize,
    forward: bool,
) -> Result<Option<usize>, ()> {
    let length = units.len();
    // OPTIMIZATION: A code point below U+0300 joins no grapheme cluster, but for CR LF, so text of such code points is
    //               segmented without asking ICU, and so is the boundary next to such a code point in any text.
    if forward {
        if offset >= length {
            return Ok(None);
        }
        let at = units.code_unit_at(offset);
        let next = (offset + 1 < length).then(|| units.code_unit_at(offset + 1));
        if at == 0x0d && next == Some(0x0a) {
            return Ok(Some(offset + 2));
        }
        if at < 0x300 && next.is_none_or(|next| next < 0x300) {
            return Ok(Some(offset + 1));
        }
    } else {
        if offset == 0 || offset > length {
            return Ok(None);
        }
        let before = units.code_unit_at(offset - 1);
        let before_that = (offset >= 2).then(|| units.code_unit_at(offset - 2));
        if before == 0x0a && before_that == Some(0x0d) {
            return Ok(Some(offset - 2));
        }
        if before < 0x300 && before_that.is_none_or(|before_that| before_that < 0x300) {
            return Ok(Some(offset - 1));
        }
    }
    Err(())
}

/// The state of one caret navigation over a document whose layout `host` holds, which reads the layout in `read`.
struct Navigator<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    document: NodeRef,
    host: &'a DocumentHost,
    read: &'a BegunRead,
    /// The node whose layout the navigation last brought up to date, which brought that of its subtree up to date too.
    layout_updated_for: Option<NodeRef>,
}

impl<'m> Navigator<'_, 'm> {
    fn main_thread(&self) -> &MainThread<'m> {
        self.main_thread
    }

    fn length(&self, node: NodeRef) -> usize {
        node.read(self.main_thread()).length()
    }

    fn index(&self, node: NodeRef) -> usize {
        node.read(self.main_thread()).index()
    }

    fn is_editable(&self, node: NodeRef) -> bool {
        editability::is_editable(self.main_thread(), node)
    }

    fn editing_host(&self, node: NodeRef) -> Option<NodeRef> {
        editability::editing_host(self.main_thread(), node)
    }

    fn text_is_ascii_whitespace(&self, text: NodeRef) -> bool {
        let units = text.read(self.main_thread()).data().units();
        (0..units.len()).all(|index| is_ascii_space(units.code_unit_at(index)))
    }

    /// Brings the layout up to date for `node`, as DOM::Document::update_layout_if_needed_for_node() does.
    fn update_layout_for(&mut self, node: NodeRef) {
        // OPTIMIZATION: Nothing changes the tree or the style during the navigation, so the layout that is up to date
        //               for a node stays up to date for its subtree.
        if self
            .layout_updated_for
            .is_some_and(|updated| updated.is_inclusive_ancestor_of(node))
        {
            return;
        }
        hooks::update_layout_for_caret_navigation(self.main_thread, node);
        self.layout_updated_for = Some(node);
    }

    /// The row of the layout node of `node`, if it has one.
    fn layout_row(&self, node: NodeRef) -> Option<NodeSlotId> {
        let identities = self.host.row_identities(self.read);
        let row = if node.node_type() == NodeType::DOCUMENT_NODE {
            identities.bound_viewport_row()
        } else {
            identities.bound_row(node.read(self.main_thread()).core().style_node_id()?)
        };
        row.filter(|&row| identities.shell_facts(row).is_some())
    }

    fn row_kind(&self, row: NodeSlotId) -> NodeKind {
        self.host
            .row_identities(self.read)
            .shell_facts(row)
            .map_or(NodeKind::Unset, |facts| facts.kind)
    }

    fn row_is_atomic_inline(&self, row: NodeSlotId) -> bool {
        self.host.fresh_rows(self.read).is_atomic_inline(row)
    }

    fn row_is_replaced_box(&self, row: NodeSlotId) -> bool {
        kind_is_replaced_box(self.row_kind(row))
    }

    /// Whether the row's layout node is painted with the lines it lays out.
    fn row_is_paintable_with_lines(&self, row: NodeSlotId) -> bool {
        if !render_state_has_paintable_row(self.host, row) {
            return false;
        }
        match self.row_kind(row) {
            NodeKind::Viewport
            | NodeKind::BlockContainer
            | NodeKind::LegendBox
            | NodeKind::TableWrapper
            | NodeKind::TextAreaBox
            | NodeKind::TextInputBox
            | NodeKind::RangeInputBox
            | NodeKind::ListItemMarkerBox
            | NodeKind::SVGForeignObjectBox => true,
            NodeKind::ListItemBox => !self.host.fresh_rows(self.read).is_fragmented_inline(row),
            _ => false,
        }
    }

    /// Whether the display of the row's box is inline-level.
    fn row_is_inline_outside(&self, row: NodeSlotId) -> bool {
        let rows = self.host.fresh_rows(self.read);
        rows.node(row).and_then(|node| node.style).is_some_and(|style| {
            // SAFETY: The rows keep the style of each row alive.
            unsafe { style.view() }.display().is_inline_outside()
        })
    }

    /// The DOM node the row stands for, which is `hint` where it stands for `hint`.
    fn dom_node_of_row(&mut self, row: NodeSlotId, hint: Option<NodeRef>) -> Option<NodeRef> {
        let identities = self.host.row_identities(self.read);
        let facts = identities.shell_facts(row)?;
        if identities.identity_flags(row) & NodeFlag::Anonymous as u32 != 0 {
            return None;
        }
        // The document has no StyleNodeID; its row is the viewport.
        if facts.kind == NodeKind::Viewport {
            return Some(self.document);
        }
        let style_node = identities.style_node(row)?;
        if let Some(hint) = hint
            && hint.read(self.main_thread()).core().style_node_id() == Some(style_node)
        {
            return Some(hint);
        }
        crate::css::style::style_nodes::node_for_style_node(self.document, style_node.raw())
    }

    fn text_node_has_rendered_text(&self, text: NodeRef) -> bool {
        self.layout_row(text)
            .is_some_and(|row| render_state_text_has_rendered_text(self.host, row))
    }

    // A <br> that renders an empty line hosts a caret position on its parent, at its child index. This covers a leading
    // <br> in a paragraph with text after it, and the lines between consecutive <br>s.
    fn is_empty_line_break(&self, node: NodeRef) -> bool {
        if !is_br(node) || !self.is_editable(node) {
            return false;
        }
        // NB: Nothing else renders between the start of the line of such a <br> and the <br> itself.
        let Some(row) = self.layout_row(node) else {
            return false;
        };
        let containing_block = layout_row_containing_block_if_live(self.host, row);
        if containing_block.is_invalid() {
            return false;
        }
        layout_script_forced_break_ends_empty_line(self.host, containing_block, row)
    }

    // A block-level element that renders no text but hosts an empty line where the caret can sit, such as `<p><br></p>`.
    fn is_empty_line_host(&self, node: NodeRef) -> bool {
        if !node.is_element() || !self.is_editable(node) {
            return false;
        }
        let Some(row) = self.layout_row(node) else {
            return false;
        };
        if !self.row_is_paintable_with_lines(row) || self.row_is_inline_outside(row) {
            return false;
        }

        let mut descendant = node.first_child();
        while let Some(current) = descendant {
            if is_text(current) && self.text_node_has_rendered_text(current) {
                return false;
            }
            // An atomic inline with caret positions of its own, such as an image, is the line's content.
            if self.is_atomic_inline_caret_host(current) {
                return false;
            }
            descendant = next_in_pre_order(current, Some(node));
        }
        true
    }

    // The caret on an empty line sits before the line's <br> — past anything ahead of it that renders nothing, such as a
    // comment, which would otherwise be a second caret position on the same line.
    fn location_on_empty_line(&self, empty_line_host: NodeRef) -> Location {
        let mut descendant = empty_line_host.first_child();
        while let Some(current) = descendant {
            if self.is_empty_line_break(current) {
                let parent = current.parent().expect("a descendant has a parent");
                return Location::downstream(parent, self.index(current));
            }
            descendant = next_in_pre_order(current, Some(empty_line_host));
        }
        Location::downstream(empty_line_host, 0)
    }

    // Atomic inline content, such as an image, has no caret positions inside it. Its two caret positions are represented
    // as DOM boundaries in the parent, immediately before and after the atomic node.
    fn is_atomic_inline_caret_host(&self, node: NodeRef) -> bool {
        if is_br(node) {
            return false;
        }
        let Some(parent) = node.parent() else {
            return false;
        };
        let Some(row) = self.layout_row(node) else {
            return false;
        };
        if !self.row_is_atomic_inline(row) {
            return false;
        }
        // Replaced content in editable content, such as an image, has a caret position on each side of it, even where it
        // isn't editable itself.
        self.is_editable(node) || (self.is_editable(parent) && self.row_is_replaced_box(row))
    }

    // An atomic inline box with no content, such as an empty inline-block, holds a caret position inside it, on no line.
    fn is_empty_inline_block(&self, node: NodeRef) -> bool {
        self.is_atomic_inline_caret_host(node)
            && node.first_child().is_none()
            && self.layout_row(node).is_some_and(|row| !self.row_is_replaced_box(row))
    }

    // The line the rendered text of `text` starts on, or ends on, where that line holds rendered text of it.
    fn rendered_text_edge_line(&self, text: NodeRef, end: bool) -> Option<FfiInlineLine> {
        let row = self.layout_row(text)?;
        let line = render_state_text_rendered_edge_line(self.host, row, end);
        (!line.root.is_invalid()).then_some(line)
    }

    fn boundary_visual_lines_share_line(&self, before: NodeRef, after: NodeRef) -> bool {
        let before_line = self.rendered_text_edge_line(before, true);
        let after_line = self.rendered_text_edge_line(after, false);
        match (before_line, after_line) {
            (Some(before_line), Some(after_line)) => {
                before_line.root == after_line.root && before_line.index == after_line.index
            }
            _ => false,
        }
    }

    // The end of one text node and the start of a later one are a single caret position only when both are on the same
    // line, and nothing between them renders or bounds the editable content: No rendered text, no non-editable element,
    // even an empty one, and no replaced or atomic inline box.
    fn text_boundaries_are_one_position(&self, before: NodeRef, after: NodeRef) -> bool {
        if !self.boundary_visual_lines_share_line(before, after) {
            return false;
        }
        let mut node = next_in_pre_order(before, None);
        while let Some(current) = node
            && current != after
        {
            node = next_in_pre_order(current, None);
            if current.is_inclusive_ancestor_of(after) {
                continue;
            }
            if is_text(current) {
                if self.text_node_has_rendered_text(current) {
                    return false;
                }
                continue;
            }
            if let Some(row) = self.layout_row(current)
                && (!self.is_editable(current) || self.row_is_atomic_inline(row) || self.row_is_replaced_box(row))
            {
                return false;
            }
        }
        true
    }

    fn boundary_visual_lines_share_inline_context(&self, before: NodeRef, after: NodeRef) -> bool {
        let before_line = self.rendered_text_edge_line(before, true);
        let after_line = self.rendered_text_edge_line(after, false);
        match (before_line, after_line) {
            (Some(before_line), Some(after_line)) => before_line.root == after_line.root,
            _ => false,
        }
    }

    // INTEROP: A forward vertical extension that ends at the start of text in another block ends at the equivalent
    //          boundary at the start of that block, which keeps the selected DOM range aligned with the rendered block
    //          contents.
    fn canonical_location_at_start_of_inline_content(&self, text: NodeRef, block: NodeRef) -> Location {
        let mut node = text;
        while let Some(parent) = node.parent() {
            if parent == block {
                return Location::downstream(parent, self.index(node));
            }
            node = parent;
        }
        Location::downstream(text, 0)
    }

    // Lines inside an atomic inline box are on the line that holds the box, as a move between lines in tree order sees
    // them.
    fn is_same_line(&self, a: FfiInlineLine, b: FfiInlineLine) -> bool {
        let outer_a = render_state_caret_line_outside_atomic_inlines(self.host, a);
        let outer_b = render_state_caret_line_outside_atomic_inlines(self.host, b);
        outer_a.root == outer_b.root && outer_a.index == outer_b.index
    }

    /// The caret position the layout has for `offset` in `node`, as Painting::layout_caret_position() names it.
    fn layout_caret_position(&self, node: NodeRef, offset: usize, downstream: bool) -> Option<FfiCaretPosition> {
        let row = self.layout_row(node)?;
        let row_of = |child: Option<NodeRef>| {
            child
                .and_then(|child| self.layout_row(child))
                .unwrap_or(NodeSlotId::INVALID)
        };
        let child_before = offset.checked_sub(1).and_then(|index| child_at_index(node, index));
        Some(FfiCaretPosition {
            node: row,
            offset,
            downstream,
            child_before: row_of(child_before),
            child_before_length: child_before.map_or(0, |child| self.length(child)),
            child_after: row_of(child_at_index(node, offset)),
        })
    }

    // A boundary before an element with content is at the start of that content, which is what layout has a caret for.
    fn layout_caret_position_of(&self, location: Location) -> Option<FfiCaretPosition> {
        let mut node = location.node;
        let mut offset = location.offset;
        while !is_text(node) {
            let Some(child) = child_at_index(node, offset) else {
                break;
            };
            if child.first_child().is_none() || self.is_atomic_inline_caret_host(child) {
                break;
            }
            node = child;
            offset = 0;
        }
        self.layout_caret_position(node, offset, location.downstream)
    }

    fn caret_line(&self, location: Location) -> Option<FfiInlineLine> {
        let position = self.layout_caret_position_of(location)?;
        let line = render_state_caret_line(self.host, position);
        (!line.root.is_invalid()).then_some(line)
    }

    /// The caret location of `position`, which is in `hint` where its node stands for `hint`.
    fn caret_location_of(&mut self, position: FfiInlineCaretPosition, hint: Option<NodeRef>) -> Option<Location> {
        if position.kind == FfiInlineCaretPositionKind::None {
            return None;
        }
        let dom_node = self.dom_node_of_row(position.node, hint)?;
        match position.kind {
            FfiInlineCaretPositionKind::Text => Some(Location {
                node: dom_node,
                offset: position.offset,
                downstream: position.downstream,
            }),
            FfiInlineCaretPositionKind::StartOfBox => Some(Location::downstream(dom_node, 0)),
            FfiInlineCaretPositionKind::BesideAtomicInline | FfiInlineCaretPositionKind::BeforeForcedBreak => {
                let parent = dom_node.parent()?;
                Some(Location::downstream(
                    parent,
                    self.index(dom_node) + usize::from(position.after),
                ))
            }
            FfiInlineCaretPositionKind::None => unreachable!(),
        }
    }

    // The caret location at the start of the first line of `text`, or at the end of its last line.
    fn text_edge_location(&mut self, text: NodeRef, end: bool) -> Option<Location> {
        self.update_layout_for(text);
        let row = self.layout_row(text)?;
        let position = render_state_text_edge(self.host, row, end);
        self.caret_location_of(position, Some(text))
    }

    // One grapheme step in the text. At a soft wrap, the offset has a caret position at the end of the earlier line and
    // at the start of the next, and a step visits both.
    fn location_after_character_step(
        &mut self,
        text: NodeRef,
        offset: usize,
        downstream: bool,
        direction: SelectionDirection,
    ) -> Option<Location> {
        self.update_layout_for(text);
        let forward = direction == SelectionDirection::Forward;
        let boundary = grapheme_boundary(self.main_thread, text, offset, forward);
        let Some(row) = self.layout_row(text) else {
            return boundary.map(|boundary| Location::downstream(text, boundary));
        };
        let position = render_state_text_character_step(
            self.host,
            row,
            offset,
            downstream,
            forward,
            boundary.is_some(),
            boundary.unwrap_or(0),
        );
        self.caret_location_of(position, Some(text))
    }

    fn opposite_run(
        &mut self,
        (text, offset, downstream): EditingCaretLocation,
        rtl: bool,
        forward: bool,
    ) -> Option<OppositeRun> {
        if !is_text(text) {
            return None;
        }
        self.update_layout_for(text);
        crate::painting::ffi::render_state_opposite_run(
            self.host,
            self.layout_row(text)?,
            offset,
            downstream,
            rtl,
            forward,
        )
    }

    fn adjacent_caret_host(&self, from: NodeRef, scope: NodeRef, direction: SelectionDirection) -> Option<NodeRef> {
        let editable = editability::is_in_editable_subtree(self.main_thread(), scope);
        let mut node = from;
        loop {
            node = match direction {
                SelectionDirection::Forward => next_in_pre_order(node, Some(scope))?,
                SelectionDirection::Backward => previous_in_pre_order(node)?,
            };
            if node == scope || !scope.is_inclusive_ancestor_of(node) {
                return None;
            }
            // Walking backwards visits ancestors of the origin; the caret is already inside those.
            if node.is_inclusive_ancestor_of(from) {
                continue;
            }
            if editable {
                if self.is_caret_host_child(node) {
                    return Some(node);
                }
            } else if editability::is_in_editable_subtree(self.main_thread(), node) {
                return None;
            } else if is_text(node) && self.text_node_has_rendered_text(node) {
                return Some(node);
            }
        }
    }

    fn navigation_origin(location: Location, direction: SelectionDirection) -> NodeRef {
        match direction {
            SelectionDirection::Forward if location.offset > 0 => {
                child_at_index(location.node, location.offset - 1).unwrap_or(location.node)
            }
            SelectionDirection::Forward => location.node,
            SelectionDirection::Backward => child_at_index(location.node, location.offset).unwrap_or(location.node),
        }
    }

    fn inline_coordinate(&mut self, location: Location) -> Option<CssPixels> {
        self.update_layout_for(location.node);
        // A parent boundary after an atomic inline keeps the coordinate of the end of the text before the atomic
        // inline, so that a vertical round trip comes back in front of it.
        let mut origin = location;
        if let Some(child_before) = location
            .offset
            .checked_sub(1)
            .and_then(|index| child_at_index(location.node, index))
            && self.is_atomic_inline_caret_host(child_before)
        {
            let previous = self.editing_host(location.node).and_then(|editing_host| {
                self.adjacent_caret_host(child_before, editing_host, SelectionDirection::Backward)
            });
            if let Some(previous_text) = previous.filter(|&previous| is_text(previous)) {
                origin = Location::downstream(previous_text, self.length(previous_text));
            }
        }
        let position = self.layout_caret_position_of(origin)?;
        let mut coordinate = FfiOptionalCssPixels {
            has_value: false,
            value: CssPixels::from_raw(0),
        };
        render_state_caret_inline_coordinate(self.host, position, &mut coordinate);
        coordinate.has_value.then_some(coordinate.value)
    }

    fn is_caret_host_child(&self, node: NodeRef) -> bool {
        (is_text(node) && self.is_editable(node) && self.text_node_has_rendered_text(node))
            || self.is_atomic_inline_caret_host(node)
            || self.is_empty_line_host(node)
            || self.is_empty_line_break(node)
    }

    fn move_to_adjacent_caret_host(&mut self, location: Location, direction: SelectionDirection) -> Option<Location> {
        let editing_host = self.editing_host(location.node)?;

        self.update_layout_for(editing_host);

        let forward = direction == SelectionDirection::Forward;
        let origin = Self::navigation_origin(location, direction);
        let adjacent_child = if forward {
            child_at_index(location.node, location.offset)
        } else {
            location
                .offset
                .checked_sub(1)
                .and_then(|index| child_at_index(location.node, index))
        };
        let mut target = None;
        let mut target_is_adjacent_child = false;
        // INTEROP: An empty-line <br> contributes a single caret position at its parent boundary. Once the caret is
        //          already at that boundary, forward movement must start after the <br> instead of rediscovering the
        //          same position.
        if let Some(adjacent_child) = adjacent_child {
            if forward && self.is_empty_line_break(adjacent_child) {
                target = self.adjacent_caret_host(adjacent_child, editing_host, direction);
            } else if self.is_caret_host_child(adjacent_child) {
                target = Some(adjacent_child);
                target_is_adjacent_child = true;
            }
        }
        let mut target = match target {
            Some(target) => target,
            None => self.adjacent_caret_host(origin, editing_host, direction)?,
        };

        let mut offset = 0;

        if self.is_atomic_inline_caret_host(target)
            && let Some(parent) = target.parent()
        {
            let target_is_in_origin_parent = Some(parent) == origin.parent();
            if !forward
                && target_is_in_origin_parent
                && let Some(previous_target) = self.adjacent_caret_host(target, editing_host, direction)
                && is_text(previous_target)
            {
                target = previous_target;
            }
            if self.is_atomic_inline_caret_host(target)
                && let Some(parent) = target.parent()
            {
                // INTEROP: Enter an atomic-only line at its near edge, but cross an atomic child adjacent to the
                //          current parent boundary. Other browsers expose both edges in the former case and one visual
                //          step in the latter.
                let use_boundary_after_target = if target_is_adjacent_child {
                    forward
                } else {
                    forward == target_is_in_origin_parent
                };
                offset = self.index(target) + usize::from(use_boundary_after_target);
                target = parent;
            }
        } else if is_br(target)
            && let Some(parent) = target.parent()
        {
            offset = self.index(target);
            target = parent;
        } else if self.is_empty_line_host(target) {
            return Some(self.location_on_empty_line(target));
        }

        if is_text(target) {
            return self.text_edge_location(target, !forward);
        }

        Some(Location::downstream(target, offset))
    }

    fn is_formatting_whitespace(&self, candidate: NodeRef) -> bool {
        if !is_text(candidate) || !self.text_is_ascii_whitespace(candidate) {
            return false;
        }
        candidate.previous_sibling().is_some_and(is_prohibited_paragraph_child)
            || candidate.next_sibling().is_some_and(is_prohibited_paragraph_child)
    }

    fn canonical_location_for_editing(&self, location: Location) -> Location {
        let mut node = location.node;
        let mut offset = location.offset;

        let class = node.class_id();
        if class.is_a(NodeClassId::Comment) || class.is_a(NodeClassId::ProcessingInstruction) {
            // INTEROP: Comments and processing instructions cannot contain rendered carets, and DOM range insertion
            //          rejects them. Normalize the caret to the parent boundary immediately before the node, matching
            //          the insertParagraph command's comment handling and giving insertion commands a valid boundary.
            let Some(parent) = node.parent() else {
                return location;
            };
            offset = self.index(node);
            node = parent;
        } else if self.is_formatting_whitespace(node) {
            // INTEROP: Source indentation between block children of an editing host is not a rendered caret position.
            //          Other browsers associate it with the following paragraph, or the preceding paragraph when the
            //          whitespace trails the final block.
            if let Some(next_sibling) = node.next_sibling() {
                node = next_sibling;
                offset = 0;
            } else if let Some(previous_sibling) = node.previous_sibling() {
                node = previous_sibling;
                offset = self.length(node);
            }
        } else if !node.is_element() {
            return location;
        }
        let can_descend_into = |candidate: NodeRef| {
            if !self.is_editable(candidate) {
                return false;
            }
            if is_text(candidate) {
                // INTEROP: Source formatting whitespace between blocks is not a rendered caret position. Other browsers
                //          keep an adjacent editing-host boundary at the element level instead of descending into that
                //          text.
                return !self.is_formatting_whitespace(candidate);
            }
            candidate.is_element() && candidate.first_child().is_some()
        };
        let is_trailing_placeholder = |candidate: NodeRef| {
            if !is_br(candidate) {
                return false;
            }
            core::iter::successors(candidate.next_sibling(), |sibling| sibling.next_sibling())
                .all(|sibling| is_text(sibling) && self.text_is_ascii_whitespace(sibling))
        };

        while node.is_element() {
            // INTEROP: A trailing br is the block's caret placeholder. An element boundary after it canonicalizes to
            //          the preceding editable content, rather than remaining after the placeholder itself.
            let mut before = offset.checked_sub(1).and_then(|index| child_at_index(node, index));
            while let Some(candidate) = before
                && (is_trailing_placeholder(candidate) || self.is_formatting_whitespace(candidate))
            {
                offset -= 1;
                before = candidate.previous_sibling();
            }

            let mut after = child_at_index(node, offset);
            while let Some(candidate) = after
                && self.is_formatting_whitespace(candidate)
            {
                after = candidate.next_sibling();
            }

            // INTEROP: A boundary between rendered blocks belongs to the following block. Descending backward would
            //          cross a paragraph boundary and expose the end of the preceding block as the same caret.
            if let Some(after) = after
                && is_prohibited_paragraph_child(after)
                && can_descend_into(after)
            {
                node = after;
                offset = 0;
            }
            // INTEROP: A br that follows a block starts a line of its own. A boundary before it is on that line, and
            //          not at the end of the preceding block.
            else if let Some(before) = before
                && can_descend_into(before)
                && !(is_prohibited_paragraph_child(before) && after.is_some_and(is_br))
            {
                node = before;
                offset = self.length(before);
            } else if before.is_none_or(|before| self.is_formatting_whitespace(before) || is_br(before))
                && let Some(after) = after
                && can_descend_into(after)
            {
                node = after;
                offset = 0;
            } else {
                break;
            }
        }
        Location {
            node,
            offset,
            downstream: location.downstream,
        }
    }

    fn upstream_equivalent_location(&mut self, location: Location) -> Location {
        // Other browsers represent a visible position by its most-upstream candidate when one exists. Keep this
        // non-mutating: callers which need a stable snapshot can use the equivalent point without changing the DOM
        // Selection that an editing algorithm will act on.
        self.canonical_location_for_extension(location, SelectionDirection::Backward)
            .unwrap_or(location)
    }

    fn canonical_location_for_extension(
        &mut self,
        location: Location,
        direction: SelectionDirection,
    ) -> Option<Location> {
        // INTEROP: A rendered caret boundary can have several equivalent DOM representations, especially between styled
        //          text nodes and beside atomic inline content. Other browsers canonicalize the anchor when selection
        //          first extends so subsequent movement includes the same rendered content regardless of which
        //          equivalent boundary held the caret.
        let text = location.node;
        if !is_text(text) {
            return None;
        }
        let forward = direction == SelectionDirection::Forward;
        if (forward && location.offset != self.length(text)) || (!forward && location.offset != 0) {
            return None;
        }

        let editing_host = self.editing_host(text)?;
        self.update_layout_for(editing_host);
        let target = self.adjacent_caret_host(text, editing_host, direction)?;
        if self.is_atomic_inline_caret_host(target)
            && let Some(parent) = target.parent()
        {
            return Some(Location::downstream(parent, self.index(target) + usize::from(!forward)));
        }
        if !is_text(target) {
            return None;
        }
        let is_one_position = if forward {
            self.text_boundaries_are_one_position(text, target)
        } else {
            self.text_boundaries_are_one_position(target, text)
        };
        if !is_one_position {
            return None;
        }
        Some(Location::downstream(
            target,
            if forward { 0 } else { self.length(target) },
        ))
    }

    fn location_after_atomic_inline(&self, atomic_inline: NodeRef) -> Option<Location> {
        let parent = atomic_inline.parent()?;
        Some(Location::downstream(parent, self.index(atomic_inline) + 1))
    }

    fn location_before_atomic_inline(
        &mut self,
        atomic_inline: NodeRef,
        alteration: SelectionAlteration,
    ) -> Option<Location> {
        let parent = atomic_inline.parent()?;
        // INTEROP: Other browsers expose the parent boundary when extending a range, but canonicalize a collapsed
        //          caret to the preceding text end when possible. This prevents Right from visiting two visually
        //          identical positions before the atomic inline while retaining the range boundary needed to include
        //          it during selection.
        let before = Location::downstream(parent, self.index(atomic_inline));
        if alteration == SelectionAlteration::Extend {
            return Some(before);
        }

        // A non-editable atomic inline, such as an image, isn't inside its parent's editing host, but its caret
        // positions are.
        let editing_host = self.editing_host(atomic_inline).or_else(|| self.editing_host(parent))?;
        let previous = self.adjacent_caret_host(atomic_inline, editing_host, SelectionDirection::Backward);
        if let Some(previous_text) = previous.filter(|&previous| is_text(previous))
            // Only the end of text on the atomic inline's own line is the same caret position as the boundary before
            // it.
            && let Some(position) = self.text_edge_location(previous_text, true)
        {
            let text_line = self.caret_line(position);
            let atomic_line = self.caret_line(before);
            match (text_line, atomic_line) {
                (Some(text_line), Some(atomic_line)) if !self.is_same_line(text_line, atomic_line) => {}
                _ => return Some(position),
            }
        }
        Some(before)
    }

    fn canonicalize_backward_word_location(&self, location: Location, alteration: SelectionAlteration) -> Location {
        // A backward word move can land at the start of a styled text node, which is visually identical to the end of
        // the preceding node in the same inline context. Use that preceding end for a collapsed caret so another Left
        // command advances instead of revisiting the same painted position.
        if alteration == SelectionAlteration::Extend || location.offset != 0 {
            return location;
        }
        let text = location.node;
        if !is_text(text) {
            return location;
        }
        let Some(editing_host) = self.editing_host(text) else {
            return location;
        };
        let previous = self.adjacent_caret_host(text, editing_host, SelectionDirection::Backward);
        let Some(previous_text) = previous.filter(|&previous| is_text(previous)) else {
            return location;
        };
        if !self.boundary_visual_lines_share_inline_context(previous_text, text) {
            return location;
        }
        Location::downstream(previous_text, self.length(previous_text))
    }

    fn word_stop(
        &self,
        location: Location,
        alteration: SelectionAlteration,
        direction: SelectionDirection,
    ) -> Location {
        match direction {
            SelectionDirection::Backward => self.canonicalize_backward_word_location(location, alteration),
            SelectionDirection::Forward => location,
        }
    }

    fn move_by_word(
        &mut self,
        initial_location: Location,
        alteration: SelectionAlteration,
        direction: SelectionDirection,
    ) -> Option<Location> {
        // INTEROP: Other browsers' word movement skips separators and can continue through DOM-split text when the
        //          fragments share a rendered inline context. Punctuation and atomic inline content remain observable
        //          stops. This is editing behavior rather than a direct application of the Unicode segmentation
        //          algorithm.
        let editing_host = self.editing_host(initial_location.node);
        self.update_layout_for(initial_location.node);

        let forward = direction == SelectionDirection::Forward;
        let mut location = initial_location;
        let mut text = location.node;
        if !is_text(text) {
            let adjacent_child = if forward {
                child_at_index(location.node, location.offset)
            } else {
                location
                    .offset
                    .checked_sub(1)
                    .and_then(|index| child_at_index(location.node, index))
            };
            if let Some(adjacent_child) = adjacent_child
                && self.is_atomic_inline_caret_host(adjacent_child)
            {
                return if forward {
                    self.location_after_atomic_inline(adjacent_child)
                } else {
                    self.location_before_atomic_inline(adjacent_child, alteration)
                };
            }
            let Some(adjacent_text) = adjacent_child.filter(|&child| is_text(child)) else {
                return self.move_to_adjacent_caret_host(location, direction);
            };
            text = adjacent_text;
            location = Location::downstream(text, if forward { 0 } else { self.length(text) });
        }

        let mut moved = false;
        let mut punctuation_end: Option<Location> = None;
        loop {
            let segmenter = hooks::cached_text_segmenter(self.main_thread, text, TextSegmenterGranularity::Word);
            // SAFETY: The segmenter is the one the text node keeps, which is live.
            let segmenter = unsafe { CachedSegmenter::new(segmenter, self.main_thread()) };
            let units = text.read(self.main_thread()).data().units();
            while let Some(next_offset) = segmenter.boundary(location.offset, forward) {
                let segment = if forward {
                    units_slice(units, location.offset, next_offset)
                } else {
                    units_slice(units, next_offset, location.offset)
                };
                location.offset = next_offset;
                let kind = word_segment_kind(segment);
                if let Some(punctuation_end) = punctuation_end
                    && kind != WordSegmentKind::Punctuation
                {
                    return Some(self.word_stop(punctuation_end, alteration, direction));
                }
                moved = true;
                match kind {
                    WordSegmentKind::Separator => continue,
                    WordSegmentKind::Word => return Some(self.word_stop(location, alteration, direction)),
                    // A run of punctuation, such as ">>>", is one stop, which ends where the run does.
                    WordSegmentKind::Punctuation => punctuation_end = Some(location),
                }
            }

            let moved_location = moved.then_some(location);
            let Some(editing_host) = editing_host else {
                return moved_location;
            };
            let Some(adjacent) = self.adjacent_caret_host(text, editing_host, direction) else {
                return moved_location;
            };
            if self.is_atomic_inline_caret_host(adjacent) {
                if let Some(punctuation_end) = punctuation_end {
                    return Some(self.word_stop(punctuation_end, alteration, direction));
                }
                return if forward {
                    self.location_after_atomic_inline(adjacent)
                } else {
                    self.location_before_atomic_inline(adjacent, alteration)
                };
            }

            let shares_inline_context = is_text(adjacent)
                && if forward {
                    self.boundary_visual_lines_share_inline_context(text, adjacent)
                } else {
                    self.boundary_visual_lines_share_inline_context(adjacent, text)
                };
            if !shares_inline_context {
                if moved {
                    return moved_location;
                }
                return self.move_to_adjacent_caret_host(location, direction);
            }

            text = adjacent;
            location = Location::downstream(text, if forward { 0 } else { self.length(text) });
        }
    }

    fn move_to_editing_host_boundary(&mut self, location: Location, direction: SelectionDirection) -> Option<Location> {
        // INTEROP: Other browsers constrain "start/end of document" commands to the active editing host. Letting the
        //          traversal escape the host can create a caret before the first editable position or in unrelated
        //          page content.
        let editing_host = self.editing_host(location.node)?;

        self.update_layout_for(editing_host);

        let forward = direction == SelectionDirection::Forward;
        let mut target = self.adjacent_caret_host(editing_host, editing_host, SelectionDirection::Forward)?;
        if forward {
            while let Some(next_target) = self.adjacent_caret_host(target, editing_host, SelectionDirection::Forward) {
                target = next_target;
            }
        }

        if is_text(target) {
            return self.text_edge_location(target, forward);
        }

        if self.is_atomic_inline_caret_host(target)
            && let Some(parent) = target.parent()
        {
            return Some(Location::downstream(parent, self.index(target) + usize::from(forward)));
        }
        if is_br(target)
            && let Some(parent) = target.parent()
        {
            return Some(Location::downstream(parent, self.index(target)));
        }
        Some(Location::downstream(target, 0))
    }

    fn first_position_on_another_line(
        &mut self,
        location: Location,
        editing_host: NodeRef,
        direction: SelectionDirection,
        line: Option<FfiInlineLine>,
    ) -> Option<Location> {
        let backward = direction == SelectionDirection::Backward;
        let mut host = self.adjacent_caret_host(Self::navigation_origin(location, direction), editing_host, direction);
        while let Some(current) = host {
            let candidate = if is_text(current) {
                self.text_edge_location(current, backward)
            } else if self.is_empty_inline_block(current) {
                Some(Location::downstream(current, 0))
            } else if self.is_atomic_inline_caret_host(current) {
                let parent = current.parent().expect("an atomic inline caret host has a parent");
                Some(Location::downstream(
                    parent,
                    self.index(current) + usize::from(backward),
                ))
            } else if is_br(current)
                && let Some(parent) = current.parent()
            {
                Some(Location::downstream(parent, self.index(current)))
            } else {
                Some(self.location_on_empty_line(current))
            };
            if let Some(candidate) = candidate {
                let is_on_line = line.is_some_and(|line| {
                    self.caret_line(candidate)
                        .is_some_and(|candidate_line| self.is_same_line(candidate_line, line))
                });
                if !is_on_line {
                    return Some(candidate);
                }
            }
            host = self.adjacent_caret_host(current, editing_host, direction);
        }
        None
    }

    fn position_on_adjacent_line(
        &mut self,
        location: Location,
        direction: SelectionDirection,
        inline_coordinate: CssPixels,
    ) -> Option<Location> {
        let editing_host = self.editing_host(location.node)?;
        self.update_layout_for(editing_host);

        // The next line in the line root of the caret's line, which runs on through the fragmentainers the root spans,
        // or else the line of the next caret position in tree order, as editing navigates lines.
        let line = self.caret_line(location);
        let mut target_line = line
            .map(|line| render_state_adjacent_caret_line(self.host, line, direction == SelectionDirection::Forward))
            .filter(|adjacent_line| !adjacent_line.root.is_invalid());
        if target_line.is_none() {
            let candidate = self.first_position_on_another_line(location, editing_host, direction, line)?;
            target_line = self.caret_line(candidate);
            if target_line.is_none() {
                return Some(candidate);
            }
        }
        let target_line = target_line.expect("a target line was found");
        let position = render_state_caret_position_at_inline_coordinate(self.host, target_line, inline_coordinate);
        let position = self.caret_location_of(position, None)?;
        if !editing_host.is_inclusive_ancestor_of(position.node) {
            return None;
        }
        Some(position)
    }

    fn caret_line_block_coordinate(&self, line: FfiInlineLine) -> CssPixels {
        let mut coordinate = CssPixels::from_raw(0);
        render_state_caret_line_block_coordinate(self.host, line, &mut coordinate);
        coordinate
    }

    fn move_by_page(
        &mut self,
        location: Location,
        direction: SelectionDirection,
        inline_coordinate: CssPixels,
        viewport_height: i32,
    ) -> Option<Location> {
        let editing_host = self.editing_host(location.node)?;

        self.update_layout_for(editing_host);
        let editing_host_row = self.layout_row(editing_host)?;
        if !render_state_has_paintable_row(self.host, editing_host_row) {
            return None;
        }

        // INTEROP: A page is the smaller of the editing host and viewport heights, less 12.5% (or on macOS, at least 40
        //          CSS pixels) of overlap. A page move walks lines until the next one would be farther away than that.
        let mut padding_box_rect = Default::default();
        layout_script_paintable_absolute_padding_box_rect(self.host, editing_host_row, &mut padding_box_rect);
        let page_height = padding_box_rect.height.to_int().min(viewport_height);
        if page_height <= 0 {
            return None;
        }
        let mut page_distance = (f64::from(page_height) * 0.875) as i32;
        if cfg!(target_os = "macos") {
            page_distance = page_distance.max(page_height - 40);
        }
        page_distance = page_distance.max(1);

        let start_line = self.caret_line(location)?;
        let start_block_coordinate = self.caret_line_block_coordinate(start_line);

        let mut current = location;
        let mut result = None;
        for _ in 0..1024 {
            let mut next = self.position_on_adjacent_line(current, direction, inline_coordinate);
            if next.is_none() {
                next = self.move_to_editing_host_boundary(current, direction);
            }
            let Some(next) = next else {
                break;
            };
            if next.node == current.node && next.offset == current.offset {
                break;
            }
            let Some(next_line) = self.caret_line(next) else {
                break;
            };
            let next_block_coordinate = self.caret_line_block_coordinate(next_line);
            let block_distance = if next_block_coordinate > start_block_coordinate {
                next_block_coordinate - start_block_coordinate
            } else {
                start_block_coordinate - next_block_coordinate
            };
            if block_distance > CssPixels::from_integer(i64::from(page_distance)) {
                break;
            }
            current = next;
            result = Some(next);
        }
        result
    }

    /// Whether the nearest inclusive ancestor of `node` that is an element preserves newlines, as its resolved
    /// 'white-space-collapse' says.
    fn preserves_newlines(&mut self, node: NodeRef) -> bool {
        let Some(element) =
            core::iter::successors(Some(node), |ancestor| ancestor.parent()).find(|ancestor| ancestor.is_element())
        else {
            return false;
        };
        // NB: Only an element with a box is known to hold a current computed style, see is_block_node().
        let white_space_collapse = self
            .layout_row(element)
            .and_then(|_| element.read(self.main_thread()).as_element()?.installed_style())
            .map(|style| style.computed_values().white_space_collapse());
        match white_space_collapse {
            Some(white_space_collapse) => matches!(
                white_space_collapse,
                white_space_collapse::PRESERVE
                    | white_space_collapse::PRESERVE_BREAKS
                    | white_space_collapse::BREAK_SPACES
            ),
            None => resolved_keyword(self.main_thread, element, property_id::WHITE_SPACE_COLLAPSE).is_some_and(
                |white_space_collapse| {
                    matches!(
                        white_space_collapse,
                        keyword::PRESERVE | keyword::PRESERVE_BREAKS | keyword::BREAK_SPACES
                    )
                },
            ),
        }
    }

    fn mouse_paragraph_edge(&mut self, text: NodeRef, offset: u32, forward: bool) -> BoundaryPoint {
        let host = self.editing_host(text);
        let mut node = text;
        let mut edge = (text, offset);
        let mut past_block = false;
        loop {
            if let Some(row) = self.layout_row(node) {
                if past_block && (!is_text(node) || self.text_node_has_rendered_text(node)) {
                    return (node, 0);
                }
                if is_br(node)
                    && let Some(parent) = node.parent()
                {
                    return (parent, self.index(node) as u32 + 1);
                }
                if node.is_element() && !self.row_is_inline_outside(row) {
                    return if forward { (node, 0) } else { edge };
                }
                if is_text(node) && !past_block {
                    let length = self.length(node);
                    let from = if node == text {
                        offset as usize
                    } else if forward {
                        0
                    } else {
                        length
                    };
                    if self.preserves_newlines(node) {
                        let units = node.read(self.main_thread()).data().units();
                        let newline = |&i: &usize| units.code_unit_at(i) == u16::from(b'\n');
                        let found = if forward {
                            (from..length).find(newline)
                        } else {
                            (0..from.min(length)).rfind(newline)
                        };
                        if let Some(index) = found {
                            return (node, index as u32 + 1);
                        }
                    }
                    edge = (node, if forward { length as u32 } else { 0 });
                } else if self.row_is_atomic_inline(row)
                    && (self.row_is_replaced_box(row) || editing_ignores_content(node))
                    && let Some(parent) = node.parent()
                {
                    edge = (parent, self.index(node) as u32 + u32::from(forward));
                }
            }
            if let Some(child) = if forward { node.first_child() } else { node.last_child() } {
                node = child;
                continue;
            }
            loop {
                if Some(node) == host {
                    return edge;
                }
                if let Some(sibling) = if forward {
                    node.next_sibling()
                } else {
                    node.previous_sibling()
                } {
                    node = sibling;
                    break;
                }
                let Some(parent) = node.parent() else {
                    return edge;
                };
                node = parent;
                if self
                    .layout_row(node)
                    .is_some_and(|row| !self.row_is_inline_outside(row))
                {
                    if !forward {
                        return edge;
                    }
                    past_block = true;
                }
            }
        }
    }

    fn move_to_paragraph_boundary(&mut self, location: Location, direction: SelectionDirection) -> Option<Location> {
        let editing_host = self.editing_host(location.node)?;
        self.update_layout_for(editing_host);
        let forward = direction == SelectionDirection::Forward;
        let mut current = self.canonical_location_for_editing(location);
        loop {
            let text = current.node;
            if !is_text(text) {
                return Some(current);
            }
            let preserves_newlines = self.preserves_newlines(text);
            let (offset, length) = {
                let units = text.read(self.main_thread()).data().units();
                let length = units.len();
                let mut offset = current.offset.min(length);
                if forward {
                    while offset < length && (!preserves_newlines || units.code_unit_at(offset) != u16::from(b'\n')) {
                        offset += 1;
                    }
                } else {
                    while offset > 0 && (!preserves_newlines || units.code_unit_at(offset - 1) != u16::from(b'\n')) {
                        offset -= 1;
                    }
                }
                (offset, length)
            };
            current = Location::downstream(text, offset);
            if (!forward && offset > 0) || (forward && offset < length) {
                return Some(current);
            }

            let mut node = text;
            let next_text = loop {
                let next = if forward {
                    next_in_pre_order(node, Some(editing_host))
                } else {
                    previous_in_pre_order(node)
                };
                let Some(next) = next else {
                    return Some(current);
                };
                node = next;
                if node == editing_host || !editing_host.is_inclusive_ancestor_of(node) {
                    return Some(current);
                }
                if node.is_inclusive_ancestor_of(text) {
                    continue;
                }
                if is_br(node) && self.layout_row(node).is_some() {
                    return Some(current);
                }
                if self.is_empty_line_host(node) {
                    return Some(current);
                }
                if !is_text(node)
                    || !self.is_editable(node)
                    || self.editing_host(node) != Some(editing_host)
                    || !self.text_node_has_rendered_text(node)
                {
                    continue;
                }
                if !self.boundary_visual_lines_share_inline_context(text, node) {
                    return Some(current);
                }
                break node;
            };
            current = Location::downstream(next_text, if forward { 0 } else { self.length(next_text) });
        }
    }

    /// https://w3c.github.io/editing/docs/execCommand/#block-node
    fn is_block_node(&mut self, node: NodeRef) -> bool {
        // A block node is either an Element whose "display" property does not have resolved value "inline" or
        // "inline-block" or "inline-table" or "none", or a document, or a DocumentFragment.
        if matches!(
            node.node_type(),
            NodeType::DOCUMENT_NODE | NodeType::DOCUMENT_FRAGMENT_NODE
        ) {
            return true;
        }
        if !node.is_element() {
            return false;
        }
        // NB: The resolved value of 'display' is its computed value. Only an element with a box is known to hold a
        //     current computed style, as the layout is up to date. Any other element, such as one below an element
        //     that is not displayed, which keeps the style it had before, has its style resolved on demand.
        let display = self
            .layout_row(node)
            .and_then(|_| node.read(self.main_thread()).as_element()?.installed_style())
            .map(|style| style.computed_values().display());
        let Some(display) = display else {
            return is_block_display(hooks::resolved_display(self.main_thread, node));
        };
        !(display.is_inline_outside()
            && (display.is_flow_inside() || display.is_flow_root_inside() || display.is_table_inside()))
            && !display.is_none()
    }

    fn has_rendered_text_before(&self, text: NodeRef, offset: usize) -> bool {
        self.layout_row(text)
            .is_some_and(|row| render_state_text_has_rendered_text_before(self.host, row, offset))
    }

    fn has_rendered_text_after(&self, text: NodeRef, offset: usize) -> bool {
        self.layout_row(text)
            .is_some_and(|row| render_state_text_has_rendered_text_after(self.host, row, offset))
    }

    fn is_rendered_atomic_inline(&self, node: NodeRef) -> bool {
        self.layout_row(node).is_some_and(|row| self.row_is_atomic_inline(row))
    }

    /// What comes first next to `location` in `block`, in the direction `forward` says.
    fn adjacent_content(&mut self, location: Location, block: NodeRef, forward: bool) -> AdjacentContent {
        let position = location.node;
        if is_text(position)
            && (if forward {
                self.has_rendered_text_after(position, location.offset)
            } else {
                self.has_rendered_text_before(position, location.offset)
            })
        {
            return AdjacentContent::RenderedContent;
        }

        let mut node = None;
        if !is_text(position) {
            if !forward && location.offset > 0 {
                node = child_at_index(position, location.offset - 1);
                while let Some(last_child) = node.and_then(NodeRef::last_child) {
                    node = Some(last_child);
                }
            } else if forward {
                node = child_at_index(position, location.offset);
            }
        }
        if node.is_none() && !forward {
            node = previous_in_pre_order(position);
        } else if node.is_none() {
            // A boundary at the end of an element is after that element's subtree. next_in_pre_order() would enter its
            // first child and rescan content which is before the boundary, so climb until a following sibling is found.
            node = core::iter::successors(Some(position), |ancestor| ancestor.parent())
                .take_while(|&ancestor| ancestor != block)
                .find_map(NodeRef::next_sibling);
        }

        while let Some(current) = node
            && current != block
            && block.is_inclusive_ancestor_of(current)
        {
            if is_br(current) {
                // INTEROP: A br at the outer edge of its containing block is a caret placeholder, not an internal
                //          paragraph boundary. Other browsers therefore treat the position before a trailing br as the
                //          end of both the paragraph and its block when planning a rich selection replacement.
                let has_sibling_toward = core::iter::successors(Some(current), |ancestor| ancestor.parent())
                    .take_while(|&ancestor| ancestor != block)
                    .any(|ancestor| {
                        if forward {
                            ancestor.next_sibling().is_some()
                        } else {
                            ancestor.previous_sibling().is_some()
                        }
                    });
                if !has_sibling_toward {
                    return AdjacentContent::BlockBoundary;
                }
                return AdjacentContent::ParagraphBoundary;
            }
            if self.is_block_node(current) {
                return AdjacentContent::ParagraphBoundary;
            }
            if is_text(current)
                && (if forward {
                    self.has_rendered_text_after(current, 0)
                } else {
                    self.has_rendered_text_before(current, self.length(current))
                })
            {
                return AdjacentContent::RenderedContent;
            }
            if self.is_rendered_atomic_inline(current) {
                return AdjacentContent::RenderedContent;
            }
            node = if forward {
                next_in_pre_order(current, Some(block))
            } else {
                previous_in_pre_order(current)
            };
        }
        AdjacentContent::BlockBoundary
    }

    /// Whether `location`, a deep equivalent, is before or after the block that holds it rather than inside it.
    fn is_before_or_after_containing_block(&mut self, location: Location) -> bool {
        let Some(block) = self.block_node_of_node(location.node) else {
            return false;
        };
        if location.node != block {
            return false;
        }
        // INTEROP: Other browsers' positions retain whether a block-owned offset is anchored before or after an atomic
        //          inline. DOM::BoundaryPoint has no anchor type, but an adjacent rendered atomic child proves that the
        //          position is inside the paragraph rather than outside its containing block.
        let is_adjacent_atomic =
            |child: Option<NodeRef>| child.is_some_and(|child| self.is_rendered_atomic_inline(child));
        let child_after = child_at_index(block, location.offset);
        let child_before = location
            .offset
            .checked_sub(1)
            .and_then(|index| child_at_index(block, index));
        !is_adjacent_atomic(child_before) && !is_adjacent_atomic(child_after)
    }

    /// https://w3c.github.io/editing/docs/execCommand/#block-node-of
    fn block_node_of_node(&mut self, input_node: NodeRef) -> Option<NodeRef> {
        // 1. While node is an inline node, set node to its parent.
        // https://w3c.github.io/editing/docs/execCommand/#inline-node
        // An inline node is a node that is not a block node.
        let mut node = Some(input_node);
        while let Some(current) = node
            && !self.is_block_node(current)
        {
            node = current.parent();
        }

        // 2. Return node.
        node
    }

    fn move_caret(
        &mut self,
        location: Location,
        alteration: SelectionAlteration,
        direction: SelectionDirection,
        granularity: SelectionGranularity,
        preferred_inline_coordinate: Option<CssPixels>,
        viewport_height: i32,
    ) -> Option<Location> {
        let forward = direction == SelectionDirection::Forward;
        let text = is_text(location.node).then_some(location.node);

        match granularity {
            SelectionGranularity::DocumentBoundary => self.move_to_editing_host_boundary(location, direction),
            SelectionGranularity::ParagraphBoundary => self.move_to_paragraph_boundary(location, direction),
            SelectionGranularity::Page => {
                self.move_by_page(location, direction, preferred_inline_coordinate?, viewport_height)
            }
            SelectionGranularity::Character => {
                if let Some(text) = text
                    && let Some(position) =
                        self.location_after_character_step(text, location.offset, location.downstream, direction)
                {
                    return Some(position);
                }
                let adjacent = if let Some(text) = text
                    && !self.is_editable(text)
                {
                    let block = self.block_node_of_node(text)?;
                    if editability::is_in_editable_subtree(self.main_thread(), block) {
                        return None;
                    }
                    self.update_layout_for(block);
                    let target = self.adjacent_caret_host(text, block, direction)?;
                    let (before, after) = if forward { (text, target) } else { (target, text) };
                    if !self.boundary_visual_lines_share_inline_context(before, after) {
                        return None;
                    }
                    self.text_edge_location(target, !forward)?
                } else {
                    self.move_to_adjacent_caret_host(location, direction)?
                };
                let adjacent_text = is_text(adjacent.node).then_some(adjacent.node);
                // INTEROP: The parent boundary after an image is already the start of its following text. Advancing
                //          into that text must cross a character instead of stopping again at the same rendered
                //          position.
                if text.is_none()
                    && let Some(adjacent_text) = adjacent_text
                    && forward
                    && location.offset > 0
                    && child_at_index(location.node, location.offset) == Some(adjacent_text)
                    && child_at_index(location.node, location.offset - 1)
                        .is_some_and(|previous| self.is_atomic_inline_caret_host(previous))
                    && let Some(position) = self.location_after_character_step(
                        adjacent_text,
                        adjacent.offset,
                        adjacent.downstream,
                        direction,
                    )
                {
                    return Some(position);
                }
                if let (Some(text), Some(adjacent_text)) = (text, adjacent_text) {
                    let is_one_position = if forward {
                        self.text_boundaries_are_one_position(text, adjacent_text)
                    } else {
                        self.text_boundaries_are_one_position(adjacent_text, text)
                    };
                    if is_one_position
                        && let Some(position) = self.location_after_character_step(
                            adjacent_text,
                            adjacent.offset,
                            adjacent.downstream,
                            direction,
                        )
                    {
                        return Some(position);
                    }
                }
                Some(adjacent)
            }
            SelectionGranularity::Word => self.move_by_word(location, alteration, direction),
            SelectionGranularity::LineBoundary | SelectionGranularity::PhysicalLineBoundary => {
                self.update_layout_for(location.node);
                let line = self.caret_line(location)?;
                let edge = match (granularity, forward) {
                    (SelectionGranularity::PhysicalLineBoundary, true) => LineEdge::Right,
                    (SelectionGranularity::PhysicalLineBoundary, false) => LineEdge::Left,
                    (_, true) => LineEdge::End,
                    (_, false) => LineEdge::Start,
                };
                let editable_only = editability::is_editable_or_editing_host(self.main_thread(), location.node);
                let position = render_state_caret_position_at_line_edge(self.host, line, edge, editable_only);
                self.caret_location_of(position, None)
            }
            SelectionGranularity::Line => {
                let editing_host = self.editing_host(location.node)?;
                let preferred_inline_coordinate = preferred_inline_coordinate?;
                // INTEROP: With no line in the requested direction, the caret moves to the start or end of the editing
                //          host.
                let mut position = self.position_on_adjacent_line(location, direction, preferred_inline_coordinate);
                if position.is_none() {
                    position = self.move_to_editing_host_boundary(location, direction);
                }
                let mut destination = position?;
                // Point-to-caret resolution naturally returns the parent boundary before an atomic inline. For a
                // collapsed caret, prefer the visually equivalent preceding text edge so horizontal movement does not
                // revisit the same position. Only text on the atomic inline's own line is equivalent: The end of text
                // on the line before it is another line.
                if alteration == SelectionAlteration::Move
                    && !is_text(destination.node)
                    && let Some(child_after) = child_at_index(destination.node, destination.offset)
                    && self.is_atomic_inline_caret_host(child_after)
                    && let Some(previous_text) = self
                        .adjacent_caret_host(child_after, editing_host, SelectionDirection::Backward)
                        .filter(|&previous| is_text(previous))
                {
                    let previous_end = Location::downstream(previous_text, self.length(previous_text));
                    if let (Some(previous_line), Some(destination_line)) =
                        (self.caret_line(previous_end), self.caret_line(destination))
                        && self.is_same_line(previous_line, destination_line)
                    {
                        destination = previous_end;
                    }
                }
                if alteration == SelectionAlteration::Extend
                    && is_text(destination.node)
                    && forward
                    && destination.offset == 0
                    && let Some(origin_block) = self.block_node_of_node(location.node)
                    && let Some(destination_block) = self.block_node_of_node(destination.node)
                    && origin_block != destination_block
                {
                    destination =
                        self.canonical_location_at_start_of_inline_content(destination.node, destination_block);
                }
                Some(destination)
            }
        }
    }
}

/// Mints the forced read of an editing command that reads layout as it runs.
pub(crate) struct EditingEntry {
    _private: (),
}

/// Runs `steps` with the layout of `document` as an editing command reads it: with the host of its style engine, in the
/// forced read of the call that runs the command. Answers none where no style engine tracks the document.
pub(crate) fn read_layout_for_editing<R>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut MainThread<'_>, &DocumentHost, &BegunRead) -> R,
) -> Option<R> {
    let host: *const DocumentHost = document.read(main_thread).document_core().style_engine_host()?;
    // SAFETY: The host of the document's style engine lives as long as the document, which the caller keeps alive.
    let host = unsafe { &*host };
    let read = host.begun_read_of_script_call(crate::render_state::ScriptForcedRead::at_script_entry(&EditingEntry {
        _private: (),
    }));
    Some(steps(main_thread, host, read))
}

/// Runs `steps` with a navigation over `document`, as an editing command that reads layout does: in the forced read of
/// the call that runs the command. Answers none where no style engine tracks the document.
fn navigate_for_editing<R>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut Navigator<'_, '_>) -> R,
) -> Option<R> {
    read_layout_for_editing(main_thread, document, |main_thread, host, read| {
        let mut navigator = Navigator {
            main_thread,
            document,
            host,
            read,
            layout_updated_for: None,
        };
        steps(&mut navigator)
    })
}

pub(crate) fn mouse_paragraph_bounds(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: u32,
) -> (BoundaryPoint, BoundaryPoint) {
    navigate_for_editing(main_thread, text.document(), |navigator| {
        (
            navigator.mouse_paragraph_edge(text, offset, false),
            navigator.mouse_paragraph_edge(text, offset, true),
        )
    })
    .unwrap_or(((text, offset), (text, offset)))
}

pub(crate) enum CharacterArrowStep {
    Reverse,
    Position { node: NodeRef, offset: u32, upstream: bool },
}

pub(crate) fn selection_runs_opposite(
    main_thread: &mut MainThread<'_>,
    start: BoundaryPoint,
    end: BoundaryPoint,
    rtl: bool,
    is_text_control: bool,
) -> bool {
    navigate_for_editing(main_thread, start.0.document(), |navigator| {
        let mut opposite_at = |(text, offset): BoundaryPoint, forward| {
            navigator
                .opposite_run((text, offset as usize, forward), rtl, forward)
                .is_some_and(|run| {
                    run.caret != run.exit
                        && (is_text_control || run.extent != RunExtent::PartOfLine || run.caret != run.entry)
                })
        };
        opposite_at(start, true) && opposite_at(end, false)
    })
    .unwrap_or(false)
}

pub(crate) fn character_arrow_origin(
    main_thread: &mut MainThread<'_>,
    location: EditingCaretLocation,
) -> EditingCaretLocation {
    let (focus, _, downstream) = location;
    if focus.is_element() {
        let (node, offset) = canonical_location_for_editing(main_thread, focus.document(), location);
        if is_text(node) {
            return (node, offset, downstream);
        }
    }
    location
}

pub(crate) fn character_arrow_step(
    main_thread: &mut MainThread<'_>,
    location: EditingCaretLocation,
    rtl: bool,
    forward: bool,
) -> Option<CharacterArrowStep> {
    let text = location.0;
    navigate_for_editing(main_thread, text.document(), |navigator| {
        let run = navigator.opposite_run(location, rtl, forward)?;
        match run.extent {
            RunExtent::Line => return Some(CharacterArrowStep::Reverse),
            RunExtent::Paragraph { block_rtl } if block_rtl != rtl => return Some(CharacterArrowStep::Reverse),
            _ => {}
        }
        if run.caret == run.exit {
            return None;
        }
        let (row, from) = if run.caret == run.entry { run.exit } else { run.caret };
        let node = navigator.dom_node_of_row(row, Some(text))?;
        let next = grapheme_boundary(navigator.main_thread, node, from, !forward)?;
        let (node, offset, upstream) = if (row, next) == run.entry {
            // At the exit, associate the caret with the text outside the run, unless that would leave the line.
            let upstream = if run.exit_at_line_edge { forward } else { !forward };
            (navigator.dom_node_of_row(run.exit.0, Some(text))?, run.exit.1, upstream)
        } else {
            (node, next, forward)
        };
        if node != text && navigator.editing_host(node) != navigator.editing_host(text) {
            return None;
        }
        Some(CharacterArrowStep::Position {
            node,
            offset: u32::try_from(offset).ok()?,
            upstream,
        })
    })?
}

/// Where a caret at offset `offset` of `node` in `document`, with a downstream affinity where `downstream` holds, moves
/// to by a character in `direction`, for an editing command, if it moves anywhere. Runs no script.
pub(crate) fn move_caret_by_character_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (node, offset, downstream): (NodeRef, usize, bool),
    direction: SelectionDirection,
) -> Option<(NodeRef, usize)> {
    let location = Location {
        node,
        offset,
        downstream,
    };
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.move_caret(
            location,
            SelectionAlteration::Move,
            direction,
            SelectionGranularity::Character,
            None,
            0,
        )
    })
    .flatten()
    .map(|destination| (destination.node, destination.offset))
}

/// The caret location editing uses for a caret at offset `offset` of `node` in `document`, with a downstream affinity
/// where `downstream` holds: the location in editable leaf content that is the same caret position. Runs no script.
pub(crate) fn canonical_location_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (node, offset, downstream): (NodeRef, usize, bool),
) -> (NodeRef, usize) {
    let location = Location {
        node,
        offset,
        downstream,
    };
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.canonical_location_for_editing(location)
    })
    .map_or((node, offset), |canonical| (canonical.node, canonical.offset))
}

/// The deep equivalent of a visible position at offset `offset` of `node` in `document`, with a downstream affinity
/// where `downstream` holds: the most upstream of the locations that are the same caret position as the location
/// editing uses for it. Runs no script.
pub(crate) fn deep_equivalent_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
) -> (NodeRef, usize) {
    let (node, offset, _) = deep_equivalent_location_for_editing(main_thread, document, location);
    (node, offset)
}

/// A caret location as the editing algorithms pass one: a node, an offset into it, and whether the location has a
/// downstream affinity.
pub(crate) type EditingCaretLocation = (NodeRef, usize, bool);

impl From<EditingCaretLocation> for Location {
    fn from((node, offset, downstream): EditingCaretLocation) -> Self {
        Self {
            node,
            offset,
            downstream,
        }
    }
}

impl From<Location> for EditingCaretLocation {
    fn from(location: Location) -> Self {
        (location.node, location.offset, location.downstream)
    }
}

/// [`deep_equivalent_for_editing`], with the affinity of the deep equivalent. Runs no script.
pub(crate) fn deep_equivalent_location_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
) -> EditingCaretLocation {
    navigate_for_editing(main_thread, document, |navigator| {
        let canonical = navigator.canonical_location_for_editing(location.into());
        navigator.upstream_equivalent_location(canonical).into()
    })
    .unwrap_or(location)
}

/// Where a caret at `location` in `document` moves to by a character in `direction`, with the affinity it has there,
/// if it moves anywhere. Runs no script.
pub(crate) fn move_caret_location_by_character_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
    direction: SelectionDirection,
) -> Option<EditingCaretLocation> {
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.move_caret(
            location.into(),
            SelectionAlteration::Move,
            direction,
            SelectionGranularity::Character,
            None,
            0,
        )
    })
    .flatten()
    .map(Into::into)
}

/// What comes first next to `location` in `document`, within the block that holds it, in the direction `forward` says,
/// if a block holds it. Brings the layout up to date for the node of `location` first. Runs no script.
pub(crate) fn adjacent_content_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
    forward: bool,
) -> Option<AdjacentContent> {
    navigate_for_editing(main_thread, document, |navigator| {
        let location = Location::from(location);
        navigator.update_layout_for(location.node);
        let block = navigator.block_node_of_node(location.node)?;
        Some(navigator.adjacent_content(location, block, forward))
    })
    .flatten()
}

/// Whether `location` in `document`, the deep equivalent of a visible position, is before or after the block that
/// holds it, rather than inside it. Reads whatever layout there is. Runs no script.
pub(crate) fn is_before_or_after_containing_block_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
) -> bool {
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.is_before_or_after_containing_block(location.into())
    })
    .unwrap_or(false)
}

/// The canonical location of `location` in `document` for extending a selection in `direction`, if there is one. Runs
/// no script.
pub(crate) fn canonical_location_for_extension_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
    direction: SelectionDirection,
) -> Option<EditingCaretLocation> {
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.canonical_location_for_extension(location.into(), direction)
    })
    .flatten()
    .map(Into::into)
}

/// Where a caret at `location` in `document` moves to, as `alteration`, `direction` and `granularity` say, with the
/// affinity it has there, if it moves anywhere. A move by line or page keeps to `preferred_inline_coordinate`, as no
/// line or page move is made without it, and a page is no taller than `viewport_height`. Runs no script.
#[allow(
    clippy::too_many_arguments,
    reason = "the function takes the arguments of a caret movement"
)]
pub(crate) fn move_caret_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
    alteration: SelectionAlteration,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
    preferred_inline_coordinate: Option<CssPixels>,
    viewport_height: i32,
) -> Option<EditingCaretLocation> {
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.move_caret(
            location.into(),
            alteration,
            direction,
            granularity,
            preferred_inline_coordinate,
            viewport_height,
        )
    })
    .flatten()
    .map(Into::into)
}

/// The inline-axis coordinate of the caret at `location` in `document`, if it has one. Runs no script.
pub(crate) fn inline_coordinate_for_editing(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    location: EditingCaretLocation,
) -> Option<CssPixels> {
    navigate_for_editing(main_thread, document, |navigator| {
        navigator.inline_coordinate(location.into())
    })
    .flatten()
}

/// The offset and the affinity of the caret location one grapheme step from `offset` in `text` in `direction`, if
/// there is one. At a soft wrap, the offset has a caret position at the end of the earlier line (where not
/// `downstream`) and at the start of the next, and a step visits both. Runs no script.
pub(crate) fn text_location_after_character_step(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: usize,
    downstream: bool,
    direction: SelectionDirection,
) -> Option<(usize, bool)> {
    let location = navigate_for_editing(main_thread, text.document(), |navigator| {
        navigator.location_after_character_step(text, offset, downstream, direction)
    })??;
    Some((location.offset, location.downstream))
}
