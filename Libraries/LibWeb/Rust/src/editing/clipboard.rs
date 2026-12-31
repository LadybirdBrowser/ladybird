/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a copied or cut selection becomes on the clipboard: its text/plain representation, which the stringifier of a
//! selection shares, and its text/html representation, the styled markup of the rendered selection.

use crate::dom::document::{UpdateLayoutReason, update_layout, update_layout_if_needed_for_node};
use crate::dom::element_visibility::is_in_content_visibility_hidden_skipped_contents;
use crate::dom::entry_node::EntryNode;
use crate::dom::entry_node::EntryRange;
use std::collections::HashSet;
use std::ptr::NonNull;

use ak::{Utf16String, Utf16StringUnits};

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{float, keyword, positioning, user_select, visibility, white_space_collapse};
use crate::css::property_metadata::{property_id, property_name};
use crate::css::serialize::serialize_style_value_to_utf16;
use crate::dom::adopt::adopt;
use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::editability::{editing_host, is_editing_host};
use crate::dom::element_core::Attribute;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::html_serialization::html_fragment_serialization;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_IS_HTML_DOCUMENT, NodeType};
use crate::dom::node_objects::{create_document_fragment, create_text};
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{
    RangeCell, RelativeBoundaryPointPosition, position_of_boundary_point, range_boundary_points, range_collapsed,
    range_common_ancestor,
};
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::{BorrowedString, push_units};
use crate::dom::xml_serialization::xml_serialization_of_children;
use crate::editing::algorithms::{
    BoundaryPoint, child_at_index, create_html_element, data_consists_of, has_class, has_local_name, is_br,
    is_character_data, is_html_element, is_inline_node, is_li, is_list, is_one_of, is_prohibited_paragraph_child,
    is_text, is_void_element, next_in_pre_order, resolved_keyword, resolved_value,
};
use crate::editing::exec_command::is_mutable;
use crate::editing::formatting::{boundary_points_of, child_count};
use crate::editing::history;
use crate::editing::replacement::{
    InterchangeWhitespaceToken, materialize_single_run_legacy_font_style_in_color,
    rebalance_whitespace_for_interchange, single_legacy_font_run,
};
use crate::editing::visible_position::VisiblePosition;
use crate::html::focus::is_inert;
use crate::html::input_state;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::html::parser::{ParserScriptingMode, parse_html_fragment_without_adopting};
use crate::html::presentational_hints::attribute;
use crate::html::sanitizer_configuration::{HTML, MATHML, SVG, SanitizerConfiguration, SanitizerName};
use crate::html::text_control::{active_text_control, selected_text_of_active_text_control};
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::query::inline_cursor::InlineCursor;
use crate::layout::row_reads::RowSnapshot;
use crate::layout::script_entries::{rendered_text_of_text_row, rendered_text_with_dom_offsets_of_text_row};
use crate::painting::ffi::{render_state_text_has_lines, render_state_text_line_bounds};
use crate::painting::paint_read::PaintSource;
use crate::render_state::DocumentHost;
use crate::selection::caret_navigation::read_layout_for_editing;
use crate::selection::core::selection_range_of;
use crate::stage::MainThread;
use ak::character_types::is_ascii_space;

const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;
const LINE_FEED: u16 = b'\n' as u16;
const CARRIAGE_RETURN: u16 = b'\r' as u16;

fn length_of(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).length()
}

/// The serialization of the resolved value `value` of a property, as CSS::StyleValue::to_string() makes it in the
/// normal serialization mode.
fn serialized_resolved_value(main_thread: &mut MainThread<'_>, node: NodeRef, property: u16) -> Option<Vec<u16>> {
    resolved_value(main_thread, node, property).map(|value| serialize_style_value_to_utf16(value.data()))
}

// --- The used value of user-select ---

/// The used value of 'user-select' an element passes down to the children it has, as DOM::UsedUserSelect remembers
/// it: an element, and its used value.
#[derive(Clone, Copy)]
struct UsedUserSelect {
    element: Option<NodeRef>,
    value: u8,
}

impl Default for UsedUserSelect {
    fn default() -> Self {
        Self {
            element: None,
            value: user_select::TEXT,
        }
    }
}

/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn used_user_select_of_node(main_thread: &MainThread<'_>, node: NodeRef) -> u8 {
    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // NB: The user can't select the text of inert nodes. The inert flags of HTML elements tell inertness, which a
    //     modal dialog escapes, so it doesn't pass down to children the way user-select: none does.
    if is_inert(node) {
        return user_select::NONE;
    }

    let element = if node.is_element() {
        Some(node)
    } else if is_text(node) {
        flat_tree_parent_element(node)
    } else {
        return user_select::TEXT;
    };
    element.map_or(user_select::NONE, |element| {
        used_user_select_for_element(main_thread, element, UsedUserSelect::default())
    })
}

/// The used value of 'user-select' of `element`, where the used value of `inherited.element`, if any, is
/// `inherited.value`.
fn used_user_select_for_element(main_thread: &MainThread<'_>, element: NodeRef, inherited: UsedUserSelect) -> u8 {
    let Some(element_view) = element.read(main_thread).as_element() else {
        return user_select::NONE;
    };
    let Some(style) = element_view.installed_style() else {
        return user_select::NONE;
    };

    // The used value is the same as the computed value, except:
    let computed_value = style.computed_values().misc_interaction().user_select;

    let is_text_control = element.class_id().is_a(NodeClassId::HTMLInputElement)
        || element.class_id().is_a(NodeClassId::HTMLTextAreaElement);
    if is_editing_host(main_thread, element) || (is_text_control && is_mutable(main_thread, element)) {
        return user_select::CONTAIN;
    }

    if computed_value != user_select::AUTO {
        return computed_value;
    }

    if let Some(parent_element) = element_view.element_to_inherit_style_from() {
        let parent_element = NodeRef::from(parent_element.node());
        let parent_used_value = if Some(parent_element) == inherited.element {
            inherited.value
        } else {
            used_user_select_for_element(main_thread, parent_element, UsedUserSelect::default())
        };
        if parent_used_value == user_select::ALL || parent_used_value == user_select::NONE {
            return parent_used_value;
        }
    }

    user_select::TEXT
}

// --- Rendered text ---

/// Where the text a range serializes to goes, which decides some of what it holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextDestination {
    Clipboard,
    Selection,
}

#[derive(Default)]
struct SelectedTableParts {
    visited_row: bool,
    visited_cell: bool,
    trailing_hidden_cells: usize,
}

/// The text a range serializes to, and the line breaks and space that wait to be appended to it.
#[derive(Default)]
struct TextBuilder {
    text: Vec<u16>,
    pending_line_breaks: usize,
    pending_break_is_explicit: bool,
    pending_space: bool,
}

impl TextBuilder {
    fn request_line_breaks(&mut self, count: usize) {
        self.pending_space = false;
        self.pending_line_breaks = self.pending_line_breaks.max(count);
    }

    fn request_explicit_line_break(&mut self) {
        self.pending_space = false;
        self.flush_pending_breaks();
        self.pending_line_breaks = 1;
        self.pending_break_is_explicit = true;
    }

    fn flush_pending_breaks(&mut self) {
        if !self.text.is_empty() {
            let mut count = self.pending_line_breaks;
            if count != 0 && !self.pending_break_is_explicit && self.text.last() == Some(&LINE_FEED) {
                count -= 1;
            }
            self.text.extend(core::iter::repeat_n(LINE_FEED, count));
        } else if self.pending_break_is_explicit {
            self.text.push(LINE_FEED);
        }
        self.pending_line_breaks = 0;
        self.pending_break_is_explicit = false;
    }

    fn append(&mut self, text: &[u16]) {
        if text.is_empty() {
            return;
        }
        self.flush_pending_breaks();
        self.text.extend_from_slice(text);
    }

    /// Whether a space that a soft wrap trimmed goes before `next`, which follows the text built so far.
    fn needs_trimmed_space_before(&self, next: u16) -> bool {
        self.pending_space
            && !self.text.is_empty()
            && self.pending_line_breaks == 0
            && self.text.last() != Some(&SPACE)
            && next != SPACE
    }

    // Appends inline content after text, keeping the space a soft wrap trimmed from the end of that text.
    fn append_after_text(&mut self, text: &[u16]) {
        if text.is_empty() {
            return;
        }
        if self.needs_trimmed_space_before(text[0]) {
            self.text.push(SPACE);
        }
        self.pending_space = false;
        self.append(text);
    }
}

// INTEROP: The Clipboard API does not define how a DOM range becomes text/plain. Blink and WebKit use a rendered-text
//          iterator which emits paragraph boundaries, replaced-element text, and explicit line breaks without exposing
//          the DOM's formatting whitespace. Keep that policy separate from DOM serialization so both clipboard
//          representations can evolve without coupling their traversal rules.
struct RangeTextSerializer<'a, 'm> {
    main_thread: &'a MainThread<'m>,
    host: &'a DocumentHost,
    rows: &'a RowSnapshot,
    paint: &'a PaintSource<'a>,
    start: BoundaryPoint,
    end: BoundaryPoint,
    destination: TextDestination,
    out: TextBuilder,
}

/// The children of a node that a range intersects, each with whether the range contains it fully.
struct ChildrenIntersectingRange {
    next: Option<NodeRef>,
    stop_at: Option<NodeRef>,
    child_on_path_to_start: Option<NodeRef>,
    child_on_path_to_end: Option<NodeRef>,
    all_fully_contained: bool,
}

impl Iterator for ChildrenIntersectingRange {
    type Item = (NodeRef, bool);

    fn next(&mut self) -> Option<Self::Item> {
        let child = self.next.filter(|&child| Some(child) != self.stop_at)?;
        self.next = child.next_sibling();
        let fully_contained = self.all_fully_contained
            || (Some(child) != self.child_on_path_to_start && Some(child) != self.child_on_path_to_end);
        Some((child, fully_contained))
    }
}

fn child_on_path_to(ancestor: NodeRef, descendant: NodeRef) -> Option<NodeRef> {
    descendant
        .inclusive_ancestors()
        .find(|node| node.parent() == Some(ancestor))
}

impl RangeTextSerializer<'_, '_> {
    fn serialize(mut self, common_ancestor: NodeRef) -> Vec<u16> {
        let mut table = SelectedTableParts::default();
        self.collect(common_ancestor, false, &mut table, UsedUserSelect::default());
        if self.out.pending_break_is_explicit {
            self.out.flush_pending_breaks();
        }
        self.out.text
    }

    // NB: Only the nodes the range intersects are visited. Those that are not inclusive ancestors of a boundary node
    //     lie entirely inside the range, and so do all of their descendants. Testing each child for intersection
    //     instead would walk its preceding siblings every time, which is quadratic in a wide tree.
    fn children_intersecting_range(&self, node: NodeRef, node_is_fully_contained: bool) -> ChildrenIntersectingRange {
        if node_is_fully_contained {
            return ChildrenIntersectingRange {
                next: node.first_child(),
                stop_at: None,
                child_on_path_to_start: None,
                child_on_path_to_end: None,
                all_fully_contained: true,
            };
        }

        let (start_node, start_offset) = self.start;
        let (end_node, end_offset) = self.end;
        let child_on_path_to_start = child_on_path_to(node, start_node);
        let child_on_path_to_end = child_on_path_to(node, end_node);

        ChildrenIntersectingRange {
            next: if node == start_node {
                child_at_index(node, start_offset as usize)
            } else {
                child_on_path_to_start.or_else(|| node.first_child())
            },
            stop_at: if node == end_node {
                child_at_index(node, end_offset as usize)
            } else {
                child_on_path_to_end.and_then(|child| child.next_sibling())
            },
            child_on_path_to_start,
            child_on_path_to_end,
            all_fully_contained: false,
        }
    }

    /// The row of the layout node of `node`, if it has one. A box in the contents of an element that skips them is
    /// not rendered, so it counts as none.
    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    fn layout_row(&self, node: NodeRef) -> Option<NodeSlotId> {
        let row = if node.node_type() == NodeType::DOCUMENT_NODE {
            self.rows.bound_viewport_row()
        } else {
            self.rows.bound_row(node.read(self.main_thread).core().style_node_id()?)
        };
        row.filter(|&row| self.rows.shell_facts(row).is_some())
            .filter(|&row| !self.is_in_skipped_contents(row))
    }

    fn is_in_skipped_contents(&self, row: NodeSlotId) -> bool {
        core::iter::successors(self.parent_row(row), |&row| self.parent_row(row))
            .any(|row| self.rows.node(row).is_some_and(|node| node.skips_contents))
    }

    /// The style of the row, where its layout node is a Layout::NodeWithStyle.
    fn row_style(&self, row: NodeSlotId) -> Option<ComputedValuesView<'_>> {
        let node = self.rows.node(row)?;
        if node.flags & NodeFlag::HasStyle as u32 == 0 {
            return None;
        }
        node.style()
    }

    fn parent_row(&self, row: NodeSlotId) -> Option<NodeSlotId> {
        Some(self.rows.node(row)?.parent).filter(|parent| !parent.is_invalid())
    }

    fn has_style_or_parent_with_style(&self, row: NodeSlotId) -> bool {
        core::iter::successors(Some(row), |&row| self.parent_row(row)).any(|row| {
            self.rows
                .node(row)
                .is_some_and(|node| node.flags & NodeFlag::HasStyle as u32 != 0)
        })
    }

    /// The used value of 'user-select' of the layout node in `row`, the row of the layout node of `node`, as
    /// Layout::Node::user_select_used_value() decides it.
    // NB: The row of the layout node of a node is never one generated for a pseudo-element, and it stands for the node,
    //     so the used value is that of the node.
    fn layout_user_select(&self, row: NodeSlotId, node: NodeRef) -> u8 {
        if !self.has_style_or_parent_with_style(row) {
            return user_select::NONE;
        }
        used_user_select_of_node(self.main_thread, node)
    }

    fn has_visible_table_content(&self, node: NodeRef, node_is_fully_contained: bool) -> bool {
        if let Some(row) = self.layout_row(node)
            && self
                .row_style(row)
                .is_some_and(|style| style.visibility() == visibility::VISIBLE)
            && self.layout_user_select(row, node) != user_select::NONE
        {
            return true;
        }
        self.children_intersecting_range(node, node_is_fully_contained)
            .any(|(child, fully_contained)| self.has_visible_table_content(child, fully_contained))
    }

    fn append_selected_text(&mut self, layout_text: NodeSlotId, text: NodeRef) {
        let Some(parent) = self.parent_row(layout_text) else {
            return;
        };
        let Some(parent_style) = self.row_style(parent) else {
            return;
        };
        if parent_style.visibility() != visibility::VISIBLE {
            return;
        }
        let collapse = parent_style.white_space_collapse();
        let parent_kind = self.rows.node(parent).map_or(NodeKind::Unset, |node| node.kind);
        let collapses_spaces = matches!(
            collapse,
            white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
        );
        let length = length_of(self.main_thread, text);
        let range_start = if text == self.start.0 { self.start.1 as usize } else { 0 };
        let range_end = if text == self.end.0 {
            self.end.1 as usize
        } else {
            length
        };
        if range_start >= range_end {
            return;
        }
        let source = text.read(self.main_thread).data().units();
        let is_collapsible_space = |offset: usize| {
            let unit = source.code_unit_at(offset);
            collapses_spaces
                && (matches!(unit, SPACE | TAB | CARRIAGE_RETURN)
                    || (unit == LINE_FEED && collapse == white_space_collapse::COLLAPSE))
        };
        let preserves_breaks = matches!(
            collapse,
            white_space_collapse::PRESERVE | white_space_collapse::PRESERVE_BREAKS | white_space_collapse::BREAK_SPACES
        );
        let mut first_offset = range_start;
        let mut last_offset = range_end;
        let bounds = if self.rows.text_awaiting_render().is_empty() {
            InlineCursor::new(self.paint).text_line_bounds(layout_text)
        } else {
            // A fragmentless break needs the rendered text to map its offset back to the DOM.
            render_state_text_line_bounds(self.host, layout_text)
        };
        if let Some(bounds) = bounds {
            first_offset = bounds.start;
            last_offset = bounds.end;
        } else if matches!(parent_kind, NodeKind::SVGTextBox | NodeKind::SVGTextPathBox) {
            // SVG text content has no inline line boxes. Its layout text still carries rendered text and DOM offsets.
            first_offset = 0;
            last_offset = source.len();
            while first_offset < last_offset && is_collapsible_space(first_offset) {
                first_offset += 1;
            }
            while last_offset > first_offset && is_collapsible_space(last_offset - 1) {
                last_offset -= 1;
            }
        } else {
            let mut selected = range_start..range_end;
            if !preserves_breaks || !selected.clone().all(|offset| source.code_unit_at(offset) == LINE_FEED) {
                if selected.all(|offset| is_ascii_space(source.code_unit_at(offset)))
                    && is_collapsible_space(range_start)
                {
                    self.out.pending_space = true;
                }
                return;
            }
        }
        // A caret boundary can skip a preserved line feed and the collapsible spaces beside it. Include each
        // selected line feed and the whitespace between it and the rendered text.
        if preserves_breaks {
            let mut offset = first_offset;
            while offset > range_start {
                if source.code_unit_at(offset - 1) == LINE_FEED {
                    first_offset = offset - 1;
                } else if !is_collapsible_space(offset - 1) {
                    break;
                }
                offset -= 1;
            }
            let mut offset = last_offset;
            while offset < range_end {
                if source.code_unit_at(offset) == LINE_FEED {
                    last_offset = offset + 1;
                } else if !is_collapsible_space(offset) {
                    break;
                }
                offset += 1;
            }
        }
        let start = first_offset.max(range_start);
        let end = last_offset.min(range_end);
        if range_start < first_offset && is_collapsible_space(range_start) {
            self.out.pending_space = true;
        }
        let ends_in_trimmed_space = last_offset < range_end && is_collapsible_space(range_end - 1);
        if start >= end {
            self.out.pending_space |= ends_in_trimmed_space;
            return;
        }

        let owned;
        let rendered = if start == 0 && end == length {
            if let Some(slot) = self.rows.paintable.text(layout_text)
                && slot.first_letter.is_invalid()
                && !self.rows.text_awaiting_render().contains(&layout_text)
                && let Some(text) = &slot.rendered
            {
                text.text.as_ref()
            } else {
                owned = rendered_text_of_text_row(self.host, layout_text);
                &owned
            }
        } else {
            let offset_mapping;
            (owned, offset_mapping) = rendered_text_with_dom_offsets_of_text_row(self.host, layout_text);
            let from = offset_mapping.iter().take_while(|offsets| offsets.1 <= start).count();
            let to = from
                + offset_mapping[from..]
                    .iter()
                    .take_while(|offsets| offsets.0 < end)
                    .count();
            &owned[from..to]
        };

        if rendered.is_empty() {
            return;
        }
        // A soft wrap can trim a space from both painted lines. Keep one separator when the selection includes text
        // on both sides, and drop it at a paragraph or explicit line break.
        if self.out.needs_trimmed_space_before(rendered[0]) {
            self.out.text.push(SPACE);
        }
        self.out.pending_space = ends_in_trimmed_space;
        self.out.flush_pending_breaks();
        let mut remaining = rendered;
        if collapses_spaces {
            while let Some(index) = remaining.windows(2).position(|pair| pair == [SPACE, SPACE]) {
                self.out.text.extend_from_slice(&remaining[..=index]);
                remaining = &remaining[index + 2..];
                while let [SPACE, rest @ ..] = remaining {
                    remaining = rest;
                }
            }
        }
        self.out.text.extend_from_slice(remaining);
    }

    fn collect(
        &mut self,
        node: NodeRef,
        node_is_fully_contained: bool,
        table: &mut SelectedTableParts,
        mut inherited: UsedUserSelect,
    ) {
        let layout_row = self.layout_row(node);
        let mut nested_table = SelectedTableParts::default();
        let mut starts_table = false;
        let mut block_line_breaks = 0;
        if let Some(row) = layout_row
            && let Some(style) = self.row_style(row)
        {
            let display = style.display();
            // A floated or absolutely positioned box is blockified, but sits beside the text around it rather than
            // starting a line of its own, so it breaks no line in the copied text. A flex or grid item doesn't float.
            let parent_display = self
                .parent_row(row)
                .and_then(|parent| self.rows.node(parent))
                .and_then(|parent| parent.style())
                .map(|parent_style| parent_style.display());
            let floats = style.float_() != float::NONE
                && !parent_display.is_some_and(|display| display.is_flex_inside() || display.is_grid_inside());
            let is_out_of_flow = floats || matches!(style.position(), positioning::ABSOLUTE | positioning::FIXED);
            if (display.is_block_outside() && !is_out_of_flow)
                || display.is_table_caption()
                || (self.destination == TextDestination::Selection && node.class_id().is_a(NodeClassId::SVGTextElement))
            {
                block_line_breaks = if is_html_element(node) && has_local_name(node, &["p"]) {
                    2
                } else {
                    1
                };
            }
            starts_table = display.is_table_inside();
            let is_table_row = display.is_table_row();
            let is_table_cell = display.is_table_cell();
            let is_visible = style.visibility() == visibility::VISIBLE;
            if self.destination == TextDestination::Selection
                && (is_table_row || is_table_cell)
                && self.layout_user_select(row, node) != user_select::NONE
            {
                if !is_visible && !self.has_visible_table_content(node, node_is_fully_contained) {
                    if is_table_cell && table.visited_cell {
                        table.trailing_hidden_cells += 1;
                    }
                    return;
                }
                // Hidden cells still occupy columns between visible parts of the selection.
                if table.trailing_hidden_cells != 0 && !self.out.pending_break_is_explicit {
                    self.out.flush_pending_breaks();
                    self.out
                        .text
                        .extend(core::iter::repeat_n(TAB, table.trailing_hidden_cells));
                }
                table.trailing_hidden_cells = 0;
                if is_table_row {
                    if table.visited_row {
                        self.out.request_explicit_line_break();
                    }
                    table.visited_row = true;
                    table.visited_cell = false;
                } else {
                    if table.visited_cell && !self.out.pending_break_is_explicit {
                        self.out.append(&[TAB]);
                    }
                    table.visited_cell = true;
                    self.out.pending_space = false;
                }
            }
        }

        if block_line_breaks != 0 {
            self.out.request_line_breaks(block_line_breaks);
        }

        if self.end == (node, 0) && self.out.pending_line_breaks != 0 {
            self.out.flush_pending_breaks();
        }

        if is_text(node) {
            let Some(row) = layout_row else {
                return;
            };
            // NB: The row of the layout node of a node is never one generated for a pseudo-element, and it stands for
            //     the node.
            let can_use_parent_value = inherited.element.is_some()
                && flat_tree_parent_element(node) == inherited.element
                && self.has_style_or_parent_with_style(row);
            let used_value = if can_use_parent_value {
                inherited.value
            } else {
                self.layout_user_select(row, node)
            };
            if used_value == user_select::NONE || (can_use_parent_value && is_inert(node)) {
                return;
            }
            // Copied text is the text the page shows, as the selection's stringification is: Whitespace collapsed as
            // it's rendered, and nothing from text that isn't visible.
            self.append_selected_text(row, node);
        } else if is_br(node) {
            // A line break that's laid out breaks the copied text even where it's hidden, but one with no box (as for
            // display: none) breaks nothing.
            let breaks_line = layout_row.is_some_and(|row| match self.destination {
                TextDestination::Clipboard => self.row_style(row).is_some(),
                TextDestination::Selection => {
                    self.row_style(row)
                        .is_some_and(|style| style.visibility() == visibility::VISIBLE)
                        && self.layout_user_select(row, node) != user_select::NONE
                }
            });
            if node_is_fully_contained && breaks_line {
                self.out.request_explicit_line_break();
            }
        } else if node.class_id().is_a(NodeClassId::HTMLImageElement) {
            if self.destination == TextDestination::Clipboard
                && node_is_fully_contained
                && let Some(row) = layout_row
                && self.layout_user_select(row, node) != user_select::NONE
            {
                let mut alt = Vec::new();
                if let Some(value) = node
                    .read(self.main_thread)
                    .as_element()
                    .and_then(|element| attribute(element, ak::fly_string_raw!("alt")))
                {
                    push_units(&mut alt, value.units());
                }
                self.out.append_after_text(&alt);
            }
        } else {
            if self.destination == TextDestination::Selection && node.first_child().is_some() && node.is_element() {
                inherited = UsedUserSelect {
                    element: Some(node),
                    value: used_user_select_for_element(self.main_thread, node, inherited),
                };
            }
            for (child, child_is_fully_contained) in self.children_intersecting_range(node, node_is_fully_contained) {
                let table = if starts_table { &mut nested_table } else { &mut *table };
                self.collect(child, child_is_fully_contained, table, inherited);
            }
        }

        if self.destination == TextDestination::Clipboard
            && let Some(row) = layout_row
            && let Some(style) = self.row_style(row)
        {
            let display = style.display();
            // A space trimmed from the end of a cell's text belongs to that cell, not to the next one.
            if display.is_table_cell() && node.next_sibling().is_some() {
                self.out.pending_space = false;
                self.out.append(&[TAB]);
            }
            if display.is_table_row() && node.next_sibling().is_some() {
                self.out.request_explicit_line_break();
            }
        }

        if block_line_breaks != 0 {
            self.out.request_line_breaks(block_line_breaks);
        }
    }
}

/// The text `range` serializes to for `destination`, reading the layout as it is.
fn serialize_range_as_plain_text(
    main_thread: &mut MainThread<'_>,
    range: &RangeCell,
    destination: TextDestination,
) -> Vec<u16> {
    let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
    let start = (NodeRef::from(start_node), start_offset);
    let end = (NodeRef::from(end_node), end_offset);
    let common_ancestor = NodeRef::from(range_common_ancestor(main_thread, range));
    let document = start.0.document();
    read_layout_for_editing(main_thread, document, |main_thread, host, read| {
        host.read_rows_with_snapshot(read, |rows, paint| {
            let serializer = RangeTextSerializer {
                main_thread,
                host,
                rows,
                paint,
                start,
                end,
                destination,
                out: TextBuilder::default(),
            };
            serializer.serialize(common_ancestor)
        })
    })
    .unwrap_or_default()
}

/// The text the stringifier of a selection whose range is `range` returns, where the range is not collapsed, the
/// selection is not within a text control, and the layout is up to date.
/// https://w3c.github.io/selection-api/#dom-selection-stringifier
pub(crate) fn serialize_selection_as_plain_text(main_thread: &mut MainThread<'_>, range: &RangeCell) -> Utf16String {
    Utf16String::from_utf16(&serialize_range_as_plain_text(
        main_thread,
        range,
        TextDestination::Selection,
    ))
}

// --- Styled markup ---

fn is_ascii_whitespace_text(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_text(node) && data_consists_of(main_thread, node, is_ascii_space)
}

fn is_inter_block_formatting_whitespace(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    if !is_ascii_whitespace_text(main_thread, node) {
        return false;
    }

    // Formatting whitespace between block containers participates in the DOM range, but not in either rendered
    // paragraph. Using the surrounding structure also identifies it before layout has been updated for the copy.
    node.previous_sibling().is_some_and(is_prohibited_paragraph_child)
        && node.next_sibling().is_some_and(is_prohibited_paragraph_child)
}

fn is_empty_paragraph(node: NodeRef) -> bool {
    is_prohibited_paragraph_child(node) && child_count(node) == 1 && node.first_child().is_some_and(is_br)
}

fn is_empty_or_clipped_paragraph(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    if !is_prohibited_paragraph_child(node) {
        return false;
    }

    // INTEROP: Range cloning can leave empty text nodes or inline ancestors in a clipped list item. Blink treats the
    //          item as an interchange paragraph boundary unless a descendant can produce rendered content.
    !node.descendants().any(|current| {
        (is_text(current) && length_of(main_thread, current) != 0)
            || (current.is_element() && is_void_element(current) && !is_br(current))
    })
}

fn insert_interchange_newline(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    parent: NodeRef,
    child: Option<NodeRef>,
) {
    let line_break = create_html_element(main_thread, document, "br");
    history::set_staging_attribute_value(
        main_thread,
        line_break,
        &ak::fly_string!("class"),
        Utf16String::from_utf8("Apple-interchange-newline"),
    );
    history::insert_staging_node_before(main_thread, line_break, parent, child);
}

fn replace_with_interchange_newline(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    let parent = node.parent().expect("the node has a parent");
    insert_interchange_newline(main_thread, document, parent, Some(node));
    history::remove_staging_node(main_thread, node);
}

fn append_staging_child(main_thread: &mut MainThread<'_>, parent: NodeRef, child: NodeRef) {
    history::insert_staging_node_before(main_thread, child, parent, None);
}

/// A range of the document as styled markup serialization reads it: its boundary points, which nothing changes while
/// the serialization builds a fragment of copies.
#[derive(Clone, Copy)]
struct SerializationRange {
    start: BoundaryPoint,
    end: BoundaryPoint,
}

impl SerializationRange {
    /// https://dom.spec.whatwg.org/#concept-range-common-ancestor
    fn common_ancestor(&self) -> NodeRef {
        self.start
            .0
            .inclusive_ancestors()
            .find(|container| container.is_inclusive_ancestor_of(self.end.0))
            .expect("the start and end of a range share a root")
    }

    /// https://dom.spec.whatwg.org/#contained
    fn contains_node(&self, main_thread: &MainThread<'_>, node: NodeRef) -> bool {
        // A node node is contained in a live range range if node’s root is range’s root, and (node, 0) is after range’s
        // start, and (node, node’s length) is before range’s end.
        let node_view = node.read(main_thread);
        node.root() == self.start.0.root()
            && position_of_boundary_point((node_view, 0), (self.start.0.read(main_thread), self.start.1))
                == RelativeBoundaryPointPosition::After
            && position_of_boundary_point(
                (
                    node_view,
                    u32::try_from(node_view.length()).expect("a length fits in an unsigned long"),
                ),
                (self.end.0.read(main_thread), self.end.1),
            ) == RelativeBoundaryPointPosition::Before
    }
}

fn normalize_content_after_interchange_newline(
    main_thread: &mut MainThread<'_>,
    range: SerializationRange,
    fragment: NodeRef,
) {
    with_rooted_nodes(main_thread, |main_thread, fonts| {
        for node in fragment
            .descendants()
            .filter(|node| node.class_id().is_a(NodeClassId::HTMLFontElement))
        {
            fonts.push(node);
        }
        let mut selected_font = None;
        for index in 0..fonts.len() {
            let font = fonts.get(index);
            if has_descendant_text(main_thread, font) {
                selected_font = Some(font);
            } else {
                history::remove_staging_node(main_thread, font);
            }
        }
        let Some(font) = selected_font else {
            return;
        };

        let common_ancestor = range.common_ancestor();
        let mut source_node = range.end.0;
        if range.end.1 == 0 {
            while source_node != common_ancestor && source_node.previous_sibling().is_none() {
                source_node = source_node.parent().expect("the common ancestor is an ancestor");
            }
            if let Some(previous_sibling) = source_node.previous_sibling() {
                source_node = previous_sibling;
                while let Some(last_child) = source_node.last_child() {
                    source_node = last_child;
                }
            }
        }
        let Some(color) = serialized_resolved_value(main_thread, source_node, property_id::COLOR) else {
            return;
        };

        let document = range.start.0.document();
        let span = create_html_element(main_thread, document, "span");
        let mut style = "color: ".encode_utf16().collect::<Vec<_>>();
        style.extend_from_slice(&color);
        style.push(u16::from(b';'));
        let style = Utf16String::from_utf16(&style);
        let style_name = ak::fly_string!("style");
        history::set_staging_attribute_value(main_thread, span, &style_name, style.clone());
        let parent = font.parent().expect("the font element has a parent");
        history::insert_staging_node_before(main_thread, span, parent, Some(font));
        while let Some(child) = font.first_child() {
            append_staging_child(main_thread, span, child);
        }
        history::remove_staging_node(main_thread, font);

        let Some(trailing_text) = span.last_child().filter(|&child| is_text(child)) else {
            return;
        };
        let length = length_of(main_thread, trailing_text);
        if length == 0 || !is_ascii_space(trailing_text.read(main_thread).data().units().code_unit_at(length - 1)) {
            return;
        }

        history::replace_staging_data(main_thread, trailing_text, length - 1, 1, Utf16StringUnits::Ascii(&[]));
        let whitespace_span = create_html_element(main_thread, document, "span");
        history::set_staging_attribute_value(main_thread, whitespace_span, &style_name, style);
        let space = create_text(main_thread, document, Utf16String::from_utf8(" "));
        append_staging_child(main_thread, whitespace_span, space);
        history::insert_staging_node_before(main_thread, whitespace_span, parent, span.next_sibling());
    });
}

/// Whether a Text descendant of `node` has data, which DOM::Node::descendant_text_content() then is not empty for.
fn has_descendant_text(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.descendants()
        .any(|current| is_text(current) && length_of(main_thread, current) != 0)
}

#[derive(Clone, Copy, Default)]
struct SkippedUnrenderedText {
    leading: bool,
    trailing: bool,
}

// Capture the rendered boundaries used by annotated clipboard serialization. DOM range endpoints alone cannot
// describe a selected paragraph break because formatting whitespace does not participate in the rendered tree.
// Blink and WebKit likewise derive traversal and interchange boundaries from immutable visible positions.
struct StyledMarkupSelection {
    visible_start: VisiblePosition,
    previous_visible_end: Option<VisiblePosition>,
    serialization_range: SerializationRange,
}

fn needs_interchange_newline_after(main_thread: &mut MainThread<'_>, position: &VisiblePosition) -> bool {
    let Some(next) = position.next(main_thread) else {
        return false;
    };
    if !position.is_end_of_paragraph(main_thread) || !next.is_start_of_paragraph(main_thread) {
        return false;
    }

    let upstream_node = next.deep_equivalent().0;
    let downstream_node = position.deep_equivalent().0;
    !is_br(upstream_node) || upstream_node != downstream_node
}

impl StyledMarkupSelection {
    fn new(main_thread: &mut MainThread<'_>, start: BoundaryPoint, end: BoundaryPoint) -> Self {
        let visible_start = VisiblePosition::create(main_thread, start);
        let visible_end = VisiblePosition::create(main_thread, end);
        let previous_visible_end = visible_end.previous(main_thread);
        let rendered_end = visible_end.deep_equivalent();
        // INTEROP: Blink and WebKit serialize an element boundary through the DOM position which represents the
        //          visible end of the selection. This includes structurally empty containers reached by the rendered
        //          selection, even when the raw Range ends at a child offset before them. Keep CharacterData endpoints
        //          exact because canonicalizing a text offset can cross into an adjacent formatting ancestor at the
        //          same visual point.
        let mut serialization_end = if is_character_data(end.0) { end } else { rendered_end };
        // INTEROP: A visible selection which reaches the start of an empty paragraph includes the paragraph break.
        //          Keep its placeholder br inside the traversal range so serializing and reinserting the selection
        //          recreates an empty paragraph instead of an empty block with no caret position.
        if rendered_end.1 == 0 && is_empty_paragraph(rendered_end.0) {
            serialization_end = (rendered_end.0, 1);
        }
        Self {
            visible_start,
            previous_visible_end,
            serialization_range: SerializationRange {
                start,
                end: serialization_end,
            },
        }
    }

    fn contains_only_interchange_newline(&self, main_thread: &mut MainThread<'_>) -> bool {
        if !needs_interchange_newline_after(main_thread, &self.visible_start) {
            return false;
        }
        let Some(previous_visible_end) = self.previous_visible_end else {
            return false;
        };
        self.visible_start.deep_equivalent() == previous_visible_end.deep_equivalent()
    }

    fn has_leading_interchange_newline(&self, main_thread: &mut MainThread<'_>) -> bool {
        needs_interchange_newline_after(main_thread, &self.visible_start)
    }

    fn has_trailing_interchange_newline(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.previous_visible_end
            .is_some_and(|previous_visible_end| needs_interchange_newline_after(main_thread, &previous_visible_end))
    }
}

// Builds the structural clipboard fragment by traversing the selected source subtrees. Keeping this distinct from DOM
// Range cloning gives styled serialization one place to decide which selection-edge ancestors carry structure or
// presentation and to associate emitted content with its source as those policies are applied.
// NB: The serialized text is kept as pairs of a source Text node and its copy in the fragment, rooted by the list.
struct StyledMarkupAccumulator<'r, 'l> {
    range: SerializationRange,
    fragment: NodeRef,
    serialized_text: &'r mut RootedNodes<'l>,
}

fn should_serialize_node(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-hidden
    // The skipped contents must not be accessible to user agent features.
    if is_in_content_visibility_hidden_skipped_contents(main_thread, node) {
        return false;
    }

    if node.read(main_thread).core().has_layout_box() {
        return true;
    }

    // White space that renders nothing has no box, but it is part of the markup of the element around it like the
    // rest of the element's text. Text that renders nothing is dropped once the fragment is built.
    if is_ascii_whitespace_text(main_thread, node) {
        return node
            .parent()
            .filter(|parent| parent.is_element())
            .is_some_and(|parent| should_serialize_node(main_thread, parent));
    }

    node.read(main_thread)
        .as_element()
        .and_then(|element| element.installed_style())
        .is_some_and(|style| style.computed_values().display().is_contents())
}

impl StyledMarkupAccumulator<'_, '_> {
    fn build(&mut self, main_thread: &mut MainThread<'_>) {
        let common_ancestor = self.range.common_ancestor();
        if is_character_data(common_ancestor) {
            self.append_selected_node(main_thread, common_ancestor, self.fragment, false);
        } else {
            self.append_selected_children(main_thread, common_ancestor, self.fragment, false);
        }
    }

    fn participates_in_selection(&self, main_thread: &MainThread<'_>, node: NodeRef) -> bool {
        self.range.contains_node(main_thread, node)
            || node.is_inclusive_ancestor_of(self.range.start.0)
            || node.is_inclusive_ancestor_of(self.range.end.0)
    }

    fn append_selected_node(
        &mut self,
        main_thread: &mut MainThread<'_>,
        source: NodeRef,
        destination_parent: NodeRef,
        fully_selected: bool,
    ) -> bool {
        // INTEROP: Blink and WebKit traverse the rendered tree when producing clipboard markup. Skip an unrendered node
        //          and its entire subtree so display:none content cannot enter the clipboard. A display:contents element
        //          is the exception: it has no layout node of its own, but both engines retain it around rendered children.
        if !should_serialize_node(main_thread, source) {
            return false;
        }

        // INTEROP: Blink and WebKit treat a trailing br as a block's caret placeholder when the selection ends
        //          immediately after its containing branch. It does not enter the serialized markup, while the same
        //          break in an earlier fully selected block remains part of that block's paragraph structure.
        if is_br(source)
            && source.previous_sibling().is_some()
            && let Some(parent) = source.parent()
            && parent.last_child() == Some(source)
        {
            let (end_container, end_offset) = self.range.end;
            let mut selected_branch = source;
            while let Some(parent) = selected_branch.parent()
                && parent != end_container
            {
                if parent.last_child() != Some(selected_branch) {
                    break;
                }
                selected_branch = parent;
            }
            if selected_branch.parent() == Some(end_container)
                && end_offset as usize == selected_branch.read(main_thread).index() + 1
            {
                return false;
            }
        }

        let clone = history::clone_node(main_thread, source);
        append_staging_child(main_thread, destination_parent, clone);

        if is_character_data(source) {
            let length = length_of(main_thread, source);
            let (mut start_offset, mut end_offset) = (0, length);
            if !fully_selected && source == self.range.start.0 {
                start_offset = self.range.start.1 as usize;
            }
            if !fully_selected && source == self.range.end.0 {
                end_offset = self.range.end.1 as usize;
            }
            // NB: As substringData() does, a count past the end of the data takes the rest of it.
            let count = end_offset.checked_sub(start_offset).unwrap_or(usize::MAX);
            let data =
                crate::dom::character_data::substring_of_data(source.read(main_thread).data(), start_offset, count);
            let emitted_content = !data.as_units().is_empty();
            let clone_length = length_of(main_thread, clone);
            history::replace_staging_data(main_thread, clone, 0, clone_length, data.as_units());
            if is_text(source) {
                self.serialized_text.push(source);
                self.serialized_text.push(clone);
            }
            return emitted_content;
        }

        let emitted_content = self.append_selected_children(main_thread, source, clone, fully_selected);
        let is_element = source.is_element();
        let is_atomic_content = is_element && is_void_element(source);
        // INTEROP: Blink and WebKit open ancestors while traversing selected nodes, so an inline ancestor reached only
        //          through a zero-length range edge never enters the output. Empty blocks and atomic elements still carry
        //          paragraph structure or content and must remain serializable.
        // INTEROP: A range ending at offset zero in a text node reaches its div only as traversal ancestry. Blink and
        //          WebKit do not emit that empty transport wrapper. A rendered empty paragraph has its placeholder br
        //          inside StyledMarkupSelection's range and therefore has emitted content by the time we get here.
        let is_unselected_trailing_wrapper = source.is_inclusive_ancestor_of(self.range.end.0)
            && !source.is_inclusive_ancestor_of(self.range.start.0)
            && is_character_data(self.range.end.0)
            && is_element
            && has_local_name(source, &["div"]);
        if !fully_selected
            && is_element
            && !is_atomic_content
            && !emitted_content
            && (is_unselected_trailing_wrapper || !is_prohibited_paragraph_child(source))
        {
            history::remove_staging_node(main_thread, clone);
            return false;
        }
        emitted_content || is_atomic_content || is_prohibited_paragraph_child(source)
    }

    /// Appends copies of the children of `source` that the selection reaches to `destination_parent`, all of them in
    /// full where `fully_selected` says so, and answers whether that emitted content.
    fn append_selected_children(
        &mut self,
        main_thread: &mut MainThread<'_>,
        source: NodeRef,
        destination_parent: NodeRef,
        fully_selected: bool,
    ) -> bool {
        let mut emitted_content = false;
        for child in source.children() {
            if !fully_selected && !self.participates_in_selection(main_thread, child) {
                continue;
            }
            let child_fully_selected = fully_selected || self.range.contains_node(main_thread, child);
            emitted_content |= self.append_selected_node(main_thread, child, destination_parent, child_fully_selected);
        }
        emitted_content
    }

    fn remove_partial_block_transport_wrapper(&self, main_thread: &mut MainThread<'_>) {
        let fragment = self.fragment;
        let mut block = fragment.first_child();
        if block.is_some_and(is_interchange_newline) {
            block = block.and_then(|newline| newline.next_sibling());
        }
        let block = block.filter(|block| block.is_element());
        let visible_start = VisiblePosition::create(main_thread, self.range.start);
        let visible_end = VisiblePosition::create(main_thread, self.range.end);
        if let Some(block) = block
            && has_local_name(block, &["div"])
        {
            // INTEROP: A leading interchange newline is selected boundary content, so the following div is not a lone
            //          transport wrapper. This differs from list serialization, where boundary markers may surround the
            //          single structural list wrapper without becoming part of it.
            if Some(block) != fragment.first_child() || Some(block) != fragment.last_child() {
                return;
            }
            if visible_start.is_start_of_containing_block(main_thread)
                && visible_end.is_end_of_containing_block(main_thread)
            {
                return;
            }

            let source_block = self
                .range
                .end
                .0
                .inclusive_ancestors()
                .find(|&node| node.is_element() && has_local_name(node, &["div"]));
            let start_text = self.range.start.0;
            if let Some(source_block) = source_block
                && start_text.next_sibling() == Some(source_block)
                && is_ascii_whitespace_text(main_thread, start_text)
            {
                // INTEROP: Formatting whitespace before a partially selected block is not serialized, but the range still
                //          crosses into that block. Keep its transport wrapper so replacement retains the paragraph seam.
                return;
            }

            // INTEROP: Blink and WebKit traverse selected nodes and wrap only ancestors which carry required structure or
            //          formatting. A lone partial div is transport structure rather than selected content, so flatten it.
            while let Some(child) = block.first_child() {
                history::insert_staging_node_before(main_thread, child, fragment, Some(block));
            }
            history::remove_staging_node(main_thread, block);
            return;
        }

        let Some(list) = single_list_transport_wrapper(main_thread, fragment) else {
            return;
        };
        if child_count(list) != 1 || !list.first_child().is_some_and(is_li) {
            return;
        }

        let Some(source_list_item) = self.range.end.0.inclusive_ancestors().find(|&node| is_li(node)) else {
            return;
        };
        if source_list_item.is_inclusive_ancestor_of(self.range.start.0)
            || visible_end.is_end_of_containing_block(main_thread)
        {
            return;
        }

        // INTEROP: A range entering a list and ending inside its first selected item contains only an inline prefix of
        //          that paragraph. Blink and WebKit do not retain the list ancestors reached through the range edge.
        let list_item = list.first_child().expect("the list has an item");
        while let Some(child) = list_item.first_child() {
            history::insert_staging_node_before(main_thread, child, fragment, Some(list));
        }
        history::remove_staging_node(main_thread, list);
    }
}

fn is_interchange_newline(node: NodeRef) -> bool {
    is_br(node) && has_class(node, "Apple-interchange-newline")
}

fn is_list_transport_sibling(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_ascii_whitespace_text(main_thread, node)
        || is_interchange_newline(node)
        || (node.is_element() && child_count(node) == 1 && node.first_child().is_some_and(is_br))
}

fn single_list_transport_wrapper(main_thread: &MainThread<'_>, fragment: NodeRef) -> Option<NodeRef> {
    let mut list = None;
    for child in fragment.children() {
        if has_local_name(child, &["ul", "ol"]) {
            if list.replace(child).is_some() {
                return None;
            }
        } else if !is_list_transport_sibling(main_thread, child) {
            return None;
        }
    }
    list
}

/// The first of `node` and its following siblings that is not a Text node of ASCII whitespace only.
fn skip_whitespace_text(main_thread: &MainThread<'_>, node: Option<NodeRef>) -> Option<NodeRef> {
    core::iter::successors(node, |node| node.next_sibling()).find(|&node| !is_ascii_whitespace_text(main_thread, node))
}

fn annotate_interchange_newlines(
    main_thread: &mut MainThread<'_>,
    selection: &StyledMarkupSelection,
    fragment: NodeRef,
    skipped_unrendered_text: SkippedUnrenderedText,
) {
    let range = selection.serialization_range;
    let document = range.start.0.document();
    // INTEROP: Blink and WebKit encode a selected rendered paragraph boundary as this private break marker. Their
    //          replacement commands consume it as structure instead of inserting a literal br. Formatting whitespace
    //          in source markup is otherwise omitted from the clipboard representation.
    // INTEROP: A selected empty paragraph before block content is represented at the start of the first content block.
    //          Blink and WebKit descend through its leading formatting wrappers, or into the first item of a list, so
    //          the receiving replacement command preserves the boundary while still recognizing the block fragment.
    let leading_paragraph = skip_whitespace_text(main_thread, fragment.first_child());
    let mut placed_leading_marker = false;
    let skipped_fragment_edge_whitespace =
        skipped_unrendered_text.leading || leading_paragraph != fragment.first_child();
    if let Some(leading_paragraph) = leading_paragraph
        && is_empty_or_clipped_paragraph(main_thread, leading_paragraph)
    {
        let content = skip_whitespace_text(main_thread, leading_paragraph.next_sibling());
        let mut marker_parent = content;
        let following_content = skip_whitespace_text(main_thread, content.and_then(|content| content.next_sibling()));
        if skipped_fragment_edge_whitespace && following_content.is_none() {
            // INTEROP: When a range starts in source formatting whitespace and ends inside the first content block,
            //          Blink emits a top-level boundary followed by inline content. Leave that case to the range-edge
            //          handling below instead of moving the boundary into a partially selected block wrapper.
            marker_parent = None;
        } else if let Some(list) = content
            && is_list(list)
        {
            marker_parent = list.first_child().filter(|&child| is_li(child));
        } else if !content.is_some_and(is_prohibited_paragraph_child) {
            marker_parent = None;
        }

        if let Some(mut marker_parent) = marker_parent {
            while let Some(first_child) = marker_parent.first_child()
                && is_inline_node(main_thread, first_child)
                && first_child.is_element()
                && first_child.first_child().is_some()
            {
                marker_parent = first_child;
            }
            insert_interchange_newline(main_thread, document, marker_parent, marker_parent.first_child());
            placed_leading_marker = true;
            while fragment.first_child() != content {
                let first_child = fragment.first_child().expect("the content is a child of the fragment");
                history::remove_staging_node(main_thread, first_child);
            }
        }
    }

    let previous_sibling = range.start.0.previous_sibling();
    let starts_after_empty_paragraph = range.start.1 != 0 && previous_sibling.is_some_and(is_empty_paragraph);
    if !placed_leading_marker
        && !starts_after_empty_paragraph
        && selection.has_leading_interchange_newline(main_thread)
        && let Some(first_child) = fragment.first_child()
    {
        let inserted_marker = if is_text(first_child) {
            replace_with_interchange_newline(main_thread, document, first_child);
            true
        } else if skipped_unrendered_text.leading {
            insert_interchange_newline(main_thread, document, fragment, Some(first_child));
            true
        } else {
            false
        };
        if inserted_marker {
            if let Some(next) = fragment.first_child().and_then(|first| first.next_sibling())
                && is_empty_paragraph(next)
            {
                history::remove_staging_node(main_thread, next);
            }
            normalize_content_after_interchange_newline(main_thread, range, fragment);
        }
    }

    if selection.has_trailing_interchange_newline(main_thread)
        && let Some(last_child) = fragment.last_child()
    {
        if is_text(last_child) {
            replace_with_interchange_newline(main_thread, document, last_child);
        } else if skipped_unrendered_text.trailing {
            // INTEROP: Blink and WebKit append the trailing marker from the rendered selection after traversal. It
            //          must not depend on skipped source indentation surviving as a text node at the fragment edge.
            insert_interchange_newline(main_thread, document, fragment, None);
        }
    } else if !is_text(range.end.0) && range.end.1 > 0 {
        let source_before_end = child_at_index(range.end.0, range.end.1 as usize - 1);
        if let Some(source_before_end) = source_before_end
            && is_inter_block_formatting_whitespace(main_thread, source_before_end)
            && let Some(last_child) = fragment.last_child()
            && is_text(last_child)
        {
            replace_with_interchange_newline(main_thread, document, last_child);
        } else if source_before_end.is_some_and(is_empty_paragraph) {
            insert_interchange_newline(main_thread, document, fragment, None);
        }
    }
}

fn restore_leading_interchange_newline_ancestry(main_thread: &mut MainThread<'_>, fragment: NodeRef) {
    let Some(marker) = core::iter::successors(fragment.first_child(), |node| node.first_child())
        .find(|&node| is_br(node))
        .filter(|&node| has_class(node, "Apple-interchange-newline"))
    else {
        return;
    };

    // INTEROP: Blink's traversal serializer wraps a leading paragraph boundary in the inline ancestors of the first
    //          selected content. Range cloning leaves the synthesized marker beside those wrappers. Reconstruct that
    //          ancestry without depending on the particular formatting element used by the source document. Detached
    //          fragments have no computed display, so classify wrappers by whether they may contain paragraph text.
    while let Some(following_element) = marker.next_sibling().filter(|sibling| sibling.is_element()) {
        if is_prohibited_paragraph_child(following_element) || following_element.first_child().is_none() {
            break;
        }
        history::remove_staging_node(main_thread, marker);
        history::insert_staging_node_before(main_thread, marker, following_element, following_element.first_child());
    }
}

fn wrap_cloned_list_items(main_thread: &mut MainThread<'_>, common_ancestor: NodeRef, fragment: NodeRef) {
    if fragment.first_child().is_none() || !fragment.children().all(is_li) {
        return;
    }

    let Some(source_list) = common_ancestor.inclusive_ancestors().find(|&node| is_list(node)) else {
        return;
    };

    // INTEROP: Range cloning omits the common ancestor itself. Blink and WebKit restore an enclosing list around
    //          cloned list-item siblings so the clipboard fragment retains their shared list structure.
    let list_wrapper = history::clone_node(main_thread, source_list);
    while let Some(child) = fragment.first_child() {
        append_staging_child(main_thread, list_wrapper, child);
    }
    append_staging_child(main_thread, fragment, list_wrapper);
}

fn encode_empty_list_item_boundaries(main_thread: &mut MainThread<'_>, document: NodeRef, fragment: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, lists| {
        for list in fragment.children().filter(|&child| is_list(child)) {
            lists.push(list);
        }

        for index in 0..lists.len() {
            let list = lists.get(index);
            let first_item = list.first_child().filter(|&child| is_li(child));
            let following_item = first_item
                .and_then(|item| item.next_sibling())
                .filter(|&sibling| is_li(sibling));
            if let (Some(first_item), Some(following_item)) = (first_item, following_item)
                && is_empty_or_clipped_paragraph(main_thread, first_item)
            {
                // INTEROP: A selected leading list-item boundary is carried inside the following item. Keeping it within
                //          the list lets replacement distinguish a new rendered paragraph from an empty list item.
                insert_interchange_newline(main_thread, document, following_item, following_item.first_child());
                history::remove_staging_node(main_thread, first_item);
            }

            let Some(last_item) = list.last_child().filter(|&child| is_li(child)) else {
                continue;
            };
            if !is_empty_or_clipped_paragraph(main_thread, last_item) {
                continue;
            }

            // INTEROP: A selected trailing list-item boundary is serialized after the list. The empty item itself is
            //          transport structure, including when it is the list's only selected child.
            insert_interchange_newline(main_thread, document, fragment, list.next_sibling());
            history::remove_staging_node(main_thread, last_item);
        }
    });
}

/// Sorts the copies of the serialized text into those whose source preserves line breaks, and those whose source has no
/// rendered line.
fn classify_cloned_text_for_interchange(
    main_thread: &mut MainThread<'_>,
    serialized_text: &RootedNodes<'_>,
    text_with_preserved_breaks: &mut RootedNodes<'_>,
    unrendered_text: &mut RootedNodes<'_>,
) {
    for index in (0..serialized_text.len()).step_by(2) {
        let source = serialized_text.get(index);
        let serialized = serialized_text.get(index + 1);
        let white_space_collapse = resolved_keyword(main_thread, source, property_id::WHITE_SPACE_COLLAPSE);
        if white_space_collapse.is_some_and(|keyword| keyword != keyword::COLLAPSE) {
            text_with_preserved_breaks.push(serialized);
            continue;
        }
        let document = source.document();
        let has_lines = read_layout_for_editing(main_thread, document, |main_thread, host, read| {
            let rows = host.fresh_rows(read);
            let style_node = source.read(main_thread).core().style_node_id()?;
            let row = rows
                .bound_row(style_node)
                .filter(|&row| rows.shell_facts(row).is_some())?;
            Some(render_state_text_has_lines(host, row))
        })
        .flatten()
        .unwrap_or(false);
        if !has_lines {
            unrendered_text.push(serialized);
        }
    }
}

fn protect_collapsible_whitespace_for_interchange(
    main_thread: &mut MainThread<'_>,
    fragment: NodeRef,
    text_with_preserved_breaks: &RootedNodes<'_>,
) {
    // NB: The copies whose source preserves line breaks stay rooted by their list; the set only answers membership.
    let preserves_breaks: HashSet<NodeRef> = text_with_preserved_breaks.as_slice().iter().copied().collect();
    let document = fragment.document();
    with_rooted_nodes(main_thread, |main_thread, text_nodes| {
        for text in fragment.descendants().filter(|&node| is_text(node)) {
            text_nodes.push(text);
        }

        for index in 0..text_nodes.len() {
            let text = text_nodes.get(index);
            let Some(parent) = text.parent() else {
                continue;
            };
            if preserves_breaks.contains(&text)
                || is_inter_block_formatting_whitespace(main_thread, text)
                || length_of(main_thread, text) == 0
            {
                continue;
            }

            let tokens = rebalance_whitespace_for_interchange(text.read(main_thread).data().units());
            for token in tokens {
                match token {
                    InterchangeWhitespaceToken::Text(units) => {
                        let token_text = create_text(main_thread, document, Utf16String::from_utf16(&units));
                        history::insert_staging_node_before(main_thread, token_text, parent, Some(text));
                    }
                    InterchangeWhitespaceToken::ProtectedSpace => {
                        let span = create_html_element(main_thread, document, "span");
                        let space = create_text(main_thread, document, Utf16String::from_utf16(&[0xa0]));
                        append_staging_child(main_thread, span, space);
                        history::insert_staging_node_before(main_thread, span, parent, Some(text));
                    }
                }
            }
            history::remove_staging_node(main_thread, text);
        }
    });
}

/// The fragment serializing algorithm steps for `node`, given false for require well-formed.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-serializing-algorithm-steps
fn serialize_fragment(main_thread: &mut MainThread<'_>, node: NodeRef) -> Vec<u16> {
    // 1. Let context document be the value of node's node document.
    let context_document = node.document();

    // 2. If context document is an HTML document, return the result of HTML fragment serialization algorithm with
    //    node, false, and « ».
    if context_document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        return html_fragment_serialization(main_thread, node);
    }

    // 3. Return the XML serialization of node given require well-formed.
    xml_serialization_of_children(main_thread, node, false).expect("serializing without well-formedness cannot fail")
}

/// The styled markup the rendered selection `range`, which is not collapsed, serializes to for rich clipboard
/// interchange, with the layout up to date for its common ancestor. Unlike DOM fragment serialization, this preserves
/// visual paragraph boundaries, collapsible whitespace, list structure, and formatting inherited from outside a range.
fn serialize_styled_markup_for_clipboard(main_thread: &mut MainThread<'_>, range: &RangeCell) -> Vec<u16> {
    let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
    let start = (NodeRef::from(start_node), start_offset);
    let end = (NodeRef::from(end_node), end_offset);
    let common_ancestor = NodeRef::from(range_common_ancestor(main_thread, range));
    let document = start.0.document();

    let selection = StyledMarkupSelection::new(main_thread, start, end);
    // INTEROP: Blink and WebKit represent a selection containing exactly one rendered paragraph boundary with a
    //          standalone interchange marker. Let replacement interpret that marker instead of cloning either block.
    if selection.contains_only_interchange_newline(main_thread) {
        return "<br class=\"Apple-interchange-newline\">".encode_utf16().collect();
    }

    with_rooted_nodes(main_thread, |main_thread, serialized_text| {
        // NB: The fragment is a local of this frame, which the garbage collector scans.
        let fragment = create_document_fragment(main_thread, document);
        let mut accumulator = StyledMarkupAccumulator {
            range: selection.serialization_range,
            fragment,
            serialized_text,
        };
        accumulator.build(main_thread);
        with_rooted_nodes(main_thread, |main_thread, text_with_preserved_breaks| {
            with_rooted_nodes(main_thread, |main_thread, unrendered_text| {
                serialize_accumulated_fragment(
                    main_thread,
                    &selection,
                    &mut accumulator,
                    (start, end, common_ancestor),
                    text_with_preserved_breaks,
                    unrendered_text,
                )
            })
        })
    })
}

fn serialize_accumulated_fragment(
    main_thread: &mut MainThread<'_>,
    selection: &StyledMarkupSelection,
    accumulator: &mut StyledMarkupAccumulator<'_, '_>,
    (start, end, common_ancestor): (BoundaryPoint, BoundaryPoint, NodeRef),
    text_with_preserved_breaks: &mut RootedNodes<'_>,
    unrendered_text: &mut RootedNodes<'_>,
) -> Vec<u16> {
    let fragment = accumulator.fragment;
    let document = start.0.document();
    classify_cloned_text_for_interchange(
        main_thread,
        accumulator.serialized_text,
        text_with_preserved_breaks,
        unrendered_text,
    );
    // INTEROP: A range ending at offset zero has not entered its final text run. Blink keeps a selected leading
    //          paragraph boundary at the fragment edge in that case, while ranges containing final-run text move the
    //          boundary into the selected structure. Preserve that distinction after removing unrendered edge text.
    let skipped_unrendered_text = SkippedUnrenderedText {
        leading: unrendered_text.as_slice().iter().any(|&text| {
            Some(text) == fragment.first_child()
                && length_of(main_thread, text) != 0
                && is_character_data(end.0)
                && end.1 == 0
        }),
        trailing: unrendered_text
            .as_slice()
            .iter()
            .any(|&text| Some(text) == fragment.last_child()),
    };
    // INTEROP: Blink and WebKit skip text without rendered content during traversal. Remove it before structural
    //          wrapping and interchange-marker placement so source indentation cannot become fragment topology.
    for index in 0..unrendered_text.len() {
        let text = unrendered_text.get(index);
        if text.parent().is_some() {
            history::remove_staging_node(main_thread, text);
        }
    }
    wrap_cloned_list_items(main_thread, common_ancestor, fragment);
    encode_empty_list_item_boundaries(main_thread, document, fragment);
    annotate_interchange_newlines(main_thread, selection, fragment, skipped_unrendered_text);
    restore_leading_interchange_newline_ancestry(main_thread, fragment);
    accumulator.remove_partial_block_transport_wrapper(main_thread);

    // INTEROP: Chromium represents a partial text-node selection with the computed inline styles that distinguish it
    //          from its editing host. The DOM Range cloning algorithm cannot preserve these styles because the common
    //          ancestor is the text node itself, so provide the missing formatting context explicitly.
    if start.0 == end.0
        && is_text(start.0)
        && (start.1 != 0 || end.1 as usize != length_of(main_thread, start.0))
        && let Some(editing_host) = editing_host(main_thread, start.0)
    {
        let mut style = Vec::new();
        for property in [
            property_id::COLOR,
            property_id::BACKGROUND_COLOR,
            property_id::FONT_FAMILY,
            property_id::FONT_SIZE,
            property_id::FONT_STYLE,
            property_id::FONT_WEIGHT,
            property_id::TEXT_DECORATION_LINE,
        ] {
            let selected_value = serialized_resolved_value(main_thread, start.0, property);
            let host_value = serialized_resolved_value(main_thread, editing_host, property);
            let (Some(selected_value), Some(host_value)) = (selected_value, host_value) else {
                continue;
            };
            if selected_value == host_value {
                continue;
            }
            style.extend(property_name(property).encode_utf16());
            style.extend(": ".encode_utf16());
            style.extend_from_slice(&selected_value);
            style.push(u16::from(b';'));
        }

        if !style.is_empty() {
            let span = create_html_element(main_thread, document, "span");
            history::set_staging_attribute_value(
                main_thread,
                span,
                &ak::fly_string!("style"),
                Utf16String::from_utf16(&style),
            );
            while let Some(child) = fragment.first_child() {
                append_staging_child(main_thread, span, child);
            }
            append_staging_child(main_thread, fragment, span);
        }
    }

    // INTEROP: Blink and WebKit serialize collapsible whitespace through span-wrapped non-breaking spaces. The wrapper
    //          preserves both the rendered space and its text-node seam until rich replacement performs its ordered
    //          whitespace cleanup. Text whose CSS preserves line breaks is serialized verbatim.
    protect_collapsible_whitespace_for_interchange(main_thread, fragment, text_with_preserved_breaks);
    if !accumulator.serialized_text.is_empty() {
        let first_source = accumulator.serialized_text.get(0);
        // Replace the single legacy <font> run of the fragment with inline style in the color the run renders with at
        // the first serialized text.
        if single_legacy_font_run(fragment).is_some()
            && let Some(color) = serialized_resolved_value(main_thread, first_source, property_id::COLOR)
        {
            materialize_single_run_legacy_font_style_in_color(main_thread, fragment, &Utf16String::from_utf16(&color));
        }
    }

    serialize_fragment(main_thread, fragment)
}

/// The text/plain representation of `range` for the clipboard, as the raw word of a string the caller takes. The layout
/// must be up to date.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_serialize_range_as_plain_text_for_clipboard(range: EntryRange<'_>) -> usize {
    let (mut main_thread, range) = range.enter();
    Utf16String::from_utf16(&serialize_range_as_plain_text(
        &mut main_thread,
        range,
        TextDestination::Clipboard,
    ))
    .into_raw()
}

/// The text that is selected in `document`, as it is copied. Updates the layout.
pub(crate) fn selected_text(main_thread: &mut MainThread<'_>, document: NodeRef) -> Utf16String {
    update_layout(main_thread, document, UpdateLayoutReason::NavigableSelectedText);

    if active_text_control(document).is_some_and(|control| {
        control.class_id() == NodeClassId::HTMLInputElement
            && input_state::type_state(control) == INPUT_TYPE_STATE_PASSWORD
    }) {
        // Apparently nobody wants bullet characters. We leave the clipboard alone here like other browsers.
        return Utf16String::default();
    }
    if let Some(text) = selected_text_of_active_text_control(main_thread, document) {
        return text;
    }
    let Some(range) = selection_range_of(document) else {
        return Utf16String::default();
    };
    // SAFETY: The selection keeps its range alive, and serializing it runs no script.
    let range = unsafe { range.as_ref() };
    Utf16String::from_utf16(&serialize_range_as_plain_text(
        main_thread,
        range,
        TextDestination::Clipboard,
    ))
}

/// The markup of what is selected in `document`, as it is copied, which is empty for a selection in a text control.
/// Updates the layout.
pub(crate) fn selected_html(main_thread: &mut MainThread<'_>, document: NodeRef) -> Utf16String {
    if selected_text_of_active_text_control(main_thread, document).is_some() {
        return Utf16String::default();
    }
    let Some(range) = selection_range_of(document) else {
        return Utf16String::default();
    };
    // SAFETY: The selection keeps its range alive, and serializing it runs no script.
    let range = unsafe { range.as_ref() };
    if range_collapsed(range.core()) {
        return Utf16String::default();
    }
    let common_ancestor = NodeRef::from(range_common_ancestor(main_thread, range));
    update_layout_if_needed_for_node(main_thread, common_ancestor, UpdateLayoutReason::NavigableSelectedText);
    Utf16String::from_utf16(&serialize_styled_markup_for_clipboard(main_thread, range))
}

/// The text that is selected in `document`, as it is copied, as the raw word of a string the caller takes, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_selected_text(document: EntryNode<'_>) -> usize {
    let (mut main_thread, document) = document.enter();
    selected_text(&mut main_thread, document).into_raw()
}

/// The sanitizer configuration for clipboard markup. It leaves out the elements that would load, run or apply something.
fn clipboard_sanitizer_configuration() -> SanitizerConfiguration {
    const ELEMENTS: [&str; 10] = [
        "base", "embed", "frame", "iframe", "link", "meta", "object", "script", "style", "template",
    ];
    let names_in = |namespace_: &'static str| {
        ELEMENTS.map(|name| SanitizerName {
            name: Utf16String::from_utf8(name),
            namespace_: Some(Utf16String::from_utf8(namespace_)),
        })
    };
    SanitizerConfiguration {
        remove_elements: Some([HTML, SVG, MATHML].into_iter().flat_map(names_in).collect()),
        remove_attributes: Some(Vec::new()),
        comments: Some(true),
        ..Default::default()
    }
}

/// Whether `attribute` of `element` runs script, embeds a document, or holds a javascript: URL.
fn is_unsafe_attribute(element: NodeRef, attribute: &Attribute) -> bool {
    let name = attribute.name().parts().local_name().units();
    if (name.len() >= 2 && name.code_unit_at(0) == u16::from(b'o') && name.code_unit_at(1) == u16::from(b'n'))
        || attribute.name().parts().local_name().raw_identity() == ak::fly_string_raw!("srcdoc")
    {
        return true;
    }
    if !is_one_of(
        name,
        &[
            "action",
            "background",
            "cite",
            "data",
            "formaction",
            "href",
            "poster",
            "src",
        ],
    ) {
        return false;
    }
    element
        .document_object()
        .encoding_parse_url(attribute.value().units())
        .is_some_and(|url| url.scheme() == "javascript")
}

/// Steps 3 to 6 of the createContextualFragment() method steps, given `node`: the element that is the context of the
/// fragment.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
fn context_element_of_contextual_fragment(main_thread: &mut MainThread<'_>, node: NodeRef) -> NodeRef {
    // 3. Let element be null.
    // 4. If node implements Element, set element to node.
    // 5. Otherwise, if node implements Text or Comment, set element to node's parent element.
    let element = if node.is_element() {
        Some(node)
    } else if node.class_id().is_a(NodeClassId::Text) || node.class_id().is_a(NodeClassId::Comment) {
        node.parent().filter(|parent| parent.is_element())
    } else {
        None
    };

    // 6. If element is null or all of the following are true:
    //    - element's node document is an HTML document;
    //    - element's local name is "html"; and
    //    - element's namespace is the HTML namespace,
    //    then set element to the result of creating an element given node's node document, "body", and the HTML
    //    namespace.
    element
        .filter(|element| {
            element.class_id() != NodeClassId::HTMLHtmlElement
                || element.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT == 0
        })
        .unwrap_or_else(|| create_html_element(main_thread, node.document(), "body"))
}

/// The fragment that `html`, which the user pastes, parses to in the context of `range`, without the elements and
/// attributes that would run script or load content.
pub(crate) fn sanitize_clipboard_html(
    main_thread: &mut MainThread<'_>,
    range: NonNull<RangeCell>,
    html: &Utf16String,
) -> NodeRef {
    // INTEROP: Blink and WebKit parse native clipboard markup in a staging document with scripting disabled before
    //          inserting it. Clipboard data is not TrustedHTML, even when it originated in another browser tab.
    // NB: The parser never inserts the elements that the configuration leaves out, so the copies that a select element
    //     makes of an option's contents have none either. The attributes have to go before the fragment is adopted.
    let ((node, _), _) = boundary_points_of(main_thread, range);
    let document = node.document();
    let context = context_element_of_contextual_fragment(main_thread, node);
    let fragment = parse_html_fragment_without_adopting(
        main_thread,
        context,
        html.as_units().into(),
        false,
        ParserScriptingMode::Inert,
        false,
        Some(Box::new(clipboard_sanitizer_configuration())),
    );
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        nodes.push(fragment);
        let mut node = next_in_pre_order(fragment, Some(fragment));
        while let Some(current) = node {
            node = next_in_pre_order(current, Some(fragment));
            let mut attributes_to_remove = Vec::new();
            for attribute in current
                .element_core()
                .into_iter()
                .flat_map(|element| element.attributes())
            {
                if is_unsafe_attribute(current, attribute) {
                    attributes_to_remove.push(attribute.name().as_string().to_fly_string());
                }
            }
            for name in &attributes_to_remove {
                remove_an_attribute_by_name(main_thread, current, BorrowedString::of(name));
            }
        }
        adopt(main_thread, fragment, document);
    });
    fragment
}
