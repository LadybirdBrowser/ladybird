/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Deleting the selection, and keeping the white-space style of the content that it joins into another block.
//! https://w3c.github.io/editing/docs/execCommand/#delete-the-selection

use core::ops::ControlFlow;

use ak::Utf16StringUnits;

use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::dom::editability::{is_editable, is_editable_or_editing_host, is_editing_host};
use crate::dom::hooks::{self, ElementCreation};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point};
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::units_equal_ascii;
use crate::editing::algorithms::{
    BoundaryPoint, CanonicalizeWhitespaceMode, NodeOrName, active_range, block_extend_a_range, block_node_of_node,
    canonicalize_whitespace, child_at_index, editing_ignores_content, first_equivalent_point, has_visible_children,
    index_of, is_allowed_child_of_node, is_block_node, is_br, is_collapsed_block_prop, is_img, is_in_same_editing_host,
    is_inline_node, is_invisible_node, is_li, is_non_list_single_line_container, is_text, last_equivalent_point,
    length_of, local_name, move_node_preserving_ranges, next_in_pre_order, normalize_sublists_in_node,
    previous_in_pre_order, property_in_style_attribute, rebalance_whitespace_in_text_node,
    remove_collapsed_spaces_in_text_node, remove_collapsed_spaces_in_text_node_at,
    remove_extraneous_line_breaks_at_the_end_of_node, remove_node_preserving_its_descendants, resolved_keyword,
    split_the_parent_of_nodes, text_preserves_spaces, unwrap_node_preserving_ranges,
};
use crate::editing::command_values::{Command, is_indentation_element};
use crate::editing::commands::{
    default_single_line_container_name, record_current_states_and_values, restore_states_and_values,
};
use crate::editing::formatting::{
    boundary_points_of, child_count, element_changes_formatting, fix_disallowed_ancestors_of_node,
    for_each_contained_node, is_ancestor_of, outdent, record_the_values_of_nodes, restore_the_values_of_nodes,
    set_range_boundary, set_the_tag_name,
};
use crate::editing::history;
use crate::selection::caret_navigation::{
    SelectionDirection, code_point_has_mark_general_category, grapheme_boundary, move_caret_by_character_for_editing,
};
use crate::selection::core as selection_core;
use crate::stage::MainThread;

unsafe extern "C" {
    fn unicode_backward_deletion_offset(grapheme_cluster: *const u16, length: usize) -> usize;
}

/// The direction of a deletion.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletionDirection {
    Forward,
    Backward,
}

/// The resolved white-space style of a node: the resolved values of 'white-space-collapse' and 'text-wrap-mode', where
/// they are keywords.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ResolvedWhiteSpace {
    collapse: Option<u16>,
    wrap_mode: Option<u16>,
}

impl ResolvedWhiteSpace {
    fn of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Self {
        Self {
            collapse: resolved_keyword(main_thread, node, property_id::WHITE_SPACE_COLLAPSE),
            wrap_mode: resolved_keyword(main_thread, node, property_id::TEXT_WRAP_MODE),
        }
    }

    fn preserves_line_breaks(self) -> bool {
        self.collapse.is_some_and(|collapse| {
            matches!(
                collapse,
                keyword::PRESERVE | keyword::PRESERVE_BREAKS | keyword::BREAK_SPACES
            )
        })
    }

    /// The value of the 'white-space' shorthand that sets this style, if there is one.
    fn white_space_value(self) -> Option<&'static str> {
        let nowrap = self.wrap_mode? == keyword::NOWRAP;
        match self.collapse? {
            keyword::COLLAPSE => Some(if nowrap { "nowrap" } else { "normal" }),
            keyword::PRESERVE => Some(if nowrap { "pre" } else { "pre-wrap" }),
            keyword::PRESERVE_BREAKS => (!nowrap).then_some("pre-line"),
            keyword::BREAK_SPACES => (!nowrap).then_some("break-spaces"),
            _ => None,
        }
    }
}

fn is_inclusive_ancestor_of(ancestor: NodeRef, node: NodeRef) -> bool {
    ancestor == node || is_ancestor_of(ancestor, node)
}

fn is_a(node: NodeRef, class: NodeClassId) -> bool {
    node.class_id().is_a(class)
}

fn empty() -> Utf16StringUnits<'static> {
    Utf16StringUnits::Ascii(&[])
}

/// The boundary points of the active range of `document`, if it has one.
pub(crate) fn active_range_points(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    let range = active_range(main_thread, document)?;
    Some(boundary_points_of(main_thread, range))
}

fn create_element(main_thread: &mut MainThread<'_>, document: NodeRef, name: &str) -> NodeRef {
    hooks::create_element_named(
        main_thread,
        document,
        &ak::Utf16FlyString::from_utf8(name),
        ElementCreation::HtmlNamespace,
    )
}

/// Calls collapse(`node`, `offset`) on the selection of `document`, and answers false where it throws.
fn collapse(main_thread: &mut MainThread<'_>, document: NodeRef, (node, offset): BoundaryPoint) -> bool {
    selection_core::collapse_selection(main_thread, document, (node, offset))
}

/// Calls collapseToStart() on the selection if direction is "forward", and collapseToEnd() otherwise.
fn collapse_in_direction(main_thread: &mut MainThread<'_>, document: NodeRef, direction: DeletionDirection) {
    selection_core::collapse_selection_to(main_thread, document, direction == DeletionDirection::Forward);
}

/// INTEROP: When joining a paragraph into a preceding one, browsers only move its first line: the content up to the
///          first line break, which is a br, a preserved newline or the start of a block. The line break itself is
///          removed. This splits the inline run that starts at first, a child of container, so that the line ends at a
///          child boundary of container, removes the line break and pushes the children of container in the line to
///          `line`.
fn isolate_first_line_of_inline_run(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    first: NodeRef,
    line: &mut RootedNodes<'_>,
) {
    let mut line_end: Option<BoundaryPoint> = None;
    let mut child = Some(first);
    while let Some(current_child) = child
        && line_end.is_none()
    {
        if !is_inline_node(main_thread, current_child) {
            break;
        }

        let mut node = Some(current_child);
        while let Some(current) = node {
            if is_br(current) && is_editable(main_thread, current) {
                let parent = current.parent().expect("a descendant has a parent");
                line_end = Some((parent, index_of(main_thread, current)));
                history::remove_node(main_thread, current);
                break;
            }

            if is_text(current)
                && is_editable(main_thread, current)
                && ResolvedWhiteSpace::of(main_thread, current).preserves_line_breaks()
                && let Some(newline_offset) = {
                    let data = current.read(main_thread).data().units();
                    (0..data.len()).find(|&index| data.code_unit_at(index) == u16::from(b'\n'))
                }
            {
                history::replace_data(main_thread, current, newline_offset, 1, empty());
                if length_of(main_thread, current) == 0 {
                    let parent = current.parent().expect("a descendant has a parent");
                    line_end = Some((parent, index_of(main_thread, current)));
                    history::remove_node(main_thread, current);
                } else {
                    line_end = Some((current, newline_offset as u32));
                }
                break;
            }
            node = crate::editing::algorithms::next_in_pre_order(current, Some(current_child));
        }
        child = current_child.next_sibling();
    }

    // Split the inline ancestors of the line end, so that the line ends at a child boundary of container.
    if let Some(mut end) = line_end {
        while end.0 != container {
            let node = end.0;
            let parent = node.parent().expect("the line end is in container");
            let index = index_of(main_thread, node);
            if end.1 == 0 {
                end = (parent, index);
            } else if end.1 >= length_of(main_thread, node) {
                end = (parent, index + 1);
            } else if is_text(node) {
                history::split_text(main_thread, node, end.1 as usize);
                end = (parent, index + 1);
            } else {
                let clone = history::clone_node(main_thread, node);
                history::insert_node_before(main_thread, clone, parent, node.next_sibling());
                let active_range = active_range(main_thread, node.document());
                while child_count(node) > end.1 {
                    let moved = child_at_index(node, end.1 as usize).expect("node has the child");
                    let new_index = child_count(clone);
                    move_node_preserving_ranges(main_thread, active_range, moved, clone, new_index);
                }
                end = (parent, index + 1);
            }
        }
        line_end = Some(end);
    }

    let mut node = first.is_connected().then_some(first);
    while let Some(current) = node {
        let ends_line = match line_end {
            Some((_, offset)) => index_of(main_thread, current) >= offset,
            None => !is_inline_node(main_thread, current),
        };
        if ends_line {
            break;
        }
        line.push(current);
        node = current.next_sibling();
    }
}

fn sets_white_space_in_style_attribute(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    node.is_element() && property_in_style_attribute(main_thread, node, property_id::WHITE_SPACE_COLLAPSE).is_some()
}

/// Find the element that establishes the white-space style of node: its furthest inclusive ancestor element with the
/// same white-space style, without crossing an element whose style attribute sets white-space.
fn element_establishing_white_space(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    let white_space = ResolvedWhiteSpace::of(main_thread, node);
    let mut establishing_node = if node.is_element() { Some(node) } else { node.parent() };
    while let Some(current) = establishing_node
        && !sets_white_space_in_style_attribute(main_thread, current)
        && let Some(parent) = current.parent().filter(|parent| parent.is_element())
        && ResolvedWhiteSpace::of(main_thread, parent) == white_space
    {
        establishing_node = Some(parent);
    }
    establishing_node.filter(|node| node.is_element())
}

/// INTEROP: Browsers do not keep white-space styles that come from the default style of elements such as pre, and do not
///          add white-space styles to content that is joined into such an element. They do keep white-space styles that
///          the style attribute or author style sheets set on such elements.
pub(crate) fn white_space_is_from_default_style(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    let Some(element) = element_establishing_white_space(main_thread, node) else {
        return false;
    };
    let is_preformatted = local_name(&element).is_some_and(|name| {
        ["pre", "listing", "xmp", "plaintext"]
            .iter()
            .any(|candidate| units_equal_ascii(name, candidate))
    });
    is_preformatted
        && !sets_white_space_in_style_attribute(main_thread, element)
        && !hooks::author_style_sheet_sets_white_space(main_thread, element)
}

/// Record the white-space style of nodes, which are about to be joined into another block, into `recorded_nodes` and
/// `recorded`.
fn record_white_space_of_nodes(
    main_thread: &mut MainThread<'_>,
    nodes: &mut RootedNodes<'_>,
    recorded_nodes: &mut RootedNodes<'_>,
    recorded: &mut Vec<ResolvedWhiteSpace>,
) {
    with_rooted_nodes(main_thread, |main_thread, new_nodes| {
        for index in 0..nodes.len() {
            let node = nodes.get(index);
            let white_space = ResolvedWhiteSpace::of(main_thread, node);

            if white_space_is_from_default_style(main_thread, node) {
                new_nodes.push(node);
                continue;
            }

            // INTEROP: A span that gets its white-space style from a style sheet is not moved itself. Browsers move its
            //          children, and keep their white-space style in a style attribute. A span that also changes other
            //          formatting, such as the color, is moved instead, so that its children keep that formatting.
            if is_a(node, NodeClassId::HTMLElement)
                && local_name(&node).is_some_and(|name| units_equal_ascii(name, "span"))
                && element_establishing_white_space(main_thread, node) == Some(node)
                && is_editable(main_thread, node)
                && node.first_child().is_some()
                && property_in_style_attribute(main_thread, node, property_id::WHITE_SPACE_COLLAPSE).is_none()
            {
                let has_only_style_attributes = node
                    .element_core()
                    .expect("a span is an element")
                    .attributes()
                    .iter()
                    .all(|attribute| {
                        let name = attribute.name();
                        name.namespace().is_none()
                            && ["class", "style"]
                                .iter()
                                .any(|candidate| units_equal_ascii(name.local_name().units(), candidate))
                    });
                if has_only_style_attributes && !element_changes_formatting(main_thread, node) {
                    let mut child = node.first_child();
                    while let Some(current) = child {
                        recorded_nodes.push(current);
                        recorded.push(ResolvedWhiteSpace::of(main_thread, current));
                        new_nodes.push(current);
                        child = current.next_sibling();
                    }
                    let active_range = active_range(main_thread, node.document());
                    unwrap_node_preserving_ranges(main_thread, active_range, node);
                    continue;
                }
            }

            recorded_nodes.push(node);
            recorded.push(white_space);
            new_nodes.push(node);
        }
        nodes.truncate(0);
        for index in 0..new_nodes.len() {
            nodes.push(new_nodes.get(index));
        }
    });
}

/// INTEROP: Browsers keep the white-space style of content that is joined into a block with another white-space style,
///          by setting it on the moved inline element, or on a new span that wraps the moved nodes.
fn restore_white_space_of_nodes(
    main_thread: &mut MainThread<'_>,
    recorded_nodes: &RootedNodes<'_>,
    recorded: &[ResolvedWhiteSpace],
) {
    let Some(&first_node) = recorded_nodes.as_slice().first() else {
        return;
    };
    let document = first_node.document();
    let mut index = 0;
    while index < recorded.len() {
        let first = recorded_nodes.get(index);
        let first_white_space = recorded[index];
        let value = first_white_space.white_space_value();
        let Some(parent) = first.parent() else {
            index += 1;
            continue;
        };
        if value.is_none()
            || !is_editable(main_thread, first)
            || ResolvedWhiteSpace::of(main_thread, first) == first_white_space
            || white_space_is_from_default_style(main_thread, parent)
        {
            index += 1;
            continue;
        }
        let value = ak::Utf16String::from_ascii(value.expect("the value is set").as_bytes());

        // Collect the following siblings which need the same white-space style.
        let group_start = index;
        let mut last = first;
        index += 1;
        while index < recorded.len() {
            let next = recorded_nodes.get(index);
            if Some(next) != last.next_sibling()
                || recorded[index] != first_white_space
                || ResolvedWhiteSpace::of(main_thread, next) == recorded[index]
            {
                break;
            }
            last = next;
            index += 1;
        }

        if index - group_start == 1 && is_a(first, NodeClassId::HTMLElement) && !is_br(first) {
            hooks::set_inline_style_property(main_thread, first, property_id::WHITE_SPACE, Some(&value));
            continue;
        }

        let span = create_element(main_thread, document, "span");
        history::insert_node_before(main_thread, span, parent, Some(first));
        hooks::set_inline_style_property(main_thread, span, property_id::WHITE_SPACE, Some(&value));
        let active_range = active_range(main_thread, document);
        for group_index in group_start..index {
            let node = recorded_nodes.get(group_index);
            let new_index = child_count(span);
            move_node_preserving_ranges(main_thread, active_range, node, span, new_index);
        }
    }
}

/// The block that "delete the selection" starts from at `node`: its furthest inclusive ancestor in the same editing
/// host that the inline nodes lead to, if that is a block node or an editing host that allows a span and is no td or th.
fn deletion_block(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // While block's parent is in the same editing host and block is an inline node, set block to its parent.
    let mut block = node;
    while let Some(parent) = block.parent()
        && is_in_same_editing_host(main_thread, parent, block)
        && is_inline_node(main_thread, block)
    {
        block = parent;
    }

    // If block is neither a block node nor an editing host, or "span" is not an allowed child of block, or block is a
    // td or th, set block to null.
    if (!is_block_node(main_thread, block) && !is_editing_host(main_thread, block))
        || !is_allowed_child_of_node(
            main_thread,
            NodeOrName::Name(Utf16StringUnits::Ascii(b"span")),
            NodeOrName::Node(block),
        )
        || is_a(block, NodeClassId::HTMLTableCellElement)
    {
        return None;
    }
    Some(block)
}

/// Whether `a` and `b` are both ols, or both uls, in the same editing host.
fn are_both_ols_or_uls_in_same_editing_host(main_thread: &MainThread<'_>, a: NodeRef, b: NodeRef) -> bool {
    is_in_same_editing_host(main_thread, a, b)
        && ((is_a(a, NodeClassId::HTMLOListElement) && is_a(b, NodeClassId::HTMLOListElement))
            || (is_a(a, NodeClassId::HTMLUListElement) && is_a(b, NodeClassId::HTMLUListElement)))
}

/// https://w3c.github.io/editing/docs/execCommand/#delete-the-selection
pub(crate) fn delete_the_selection(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    block_merging: bool,
    strip_wrappers: bool,
    direction: DeletionDirection,
) {
    // 1. If the active range is null, abort these steps and do nothing.
    // NB: The selection is collapsed often in this algorithm, so the active range is not kept in a variable.
    let Some((start, end)) = active_range_points(main_thread, document) else {
        return;
    };

    // INTEROP: A collapsed selection has no content to delete. In particular, insertion must not first strip
    //          collapsed whitespace from adjacent content that is outside the insertion point.
    if start == end {
        return;
    }

    // INTEROP: Selecting all of an editor's content retains its first paragraph as the insertion container.
    if start.1 == 0
        && is_editing_host(main_thread, start.0)
        && let Some(first) = start.0.first_child()
        && is_non_list_single_line_container(first)
        && let Some(range) = active_range(main_thread, document)
    {
        set_range_boundary(main_thread, range, (first, 0), StartOrEnd::Start);
    }

    with_rooted_nodes(main_thread, |main_thread, links| {
        let Some((start, end)) = active_range_points(main_thread, document) else {
            return;
        };
        for endpoint in [start.0, end.0] {
            let mut ancestor = Some(endpoint);
            while let Some(current) = ancestor
                && is_editable(main_thread, current)
            {
                if is_a(current, NodeClassId::HTMLAnchorElement) && !links.as_slice().contains(&current) {
                    links.push(current);
                }
                ancestor = current.parent();
            }
        }
        for_each_contained_node(main_thread, (start, end), |main_thread, node| {
            if is_a(node, NodeClassId::HTMLAnchorElement)
                && is_editable(main_thread, node)
                && !links.as_slice().contains(&node)
            {
                links.push(node);
            }
            ControlFlow::Continue(())
        });

        delete_the_selection_steps(main_thread, document, block_merging, strip_wrappers, direction);

        // INTEROP: Deleting the last linked content removes the empty anchor and its inherited link style. Keep
        //          detached subtrees intact so undo can restore the original nodes.
        for index in 0..links.len() {
            let link = links.get(index);
            if link.is_connected() {
                if has_visible_children(main_thread, link) {
                    continue;
                }
                history::remove_node(main_thread, link);
            }
            history::set_value_override(document, Command::CreateLink, None);
            history::set_state_override(document, Command::Underline, None);
            history::set_value_override(document, Command::ForeColor, None);
        }
    });
}

/// The steps of "delete the selection" from step 2 on.
fn delete_the_selection_steps(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    block_merging: bool,
    strip_wrappers: bool,
    direction: DeletionDirection,
) {
    // 2. Canonicalize whitespace at the active range's start.
    let Some((start, _)) = active_range_points(main_thread, document) else {
        return;
    };
    canonicalize_whitespace(main_thread, start, CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Canonicalize whitespace at the active range's end.
    let Some((_, end)) = active_range_points(main_thread, document) else {
        return;
    };
    canonicalize_whitespace(main_thread, end, CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 4. Let (start node, start offset) be the last equivalent point for the active range's start.
    // 5. Let (end node, end offset) be the first equivalent point for the active range's end.
    let Some((start, end)) = active_range_points(main_thread, document) else {
        return;
    };
    let mut start = last_equivalent_point(main_thread, start);
    let mut end = first_equivalent_point(main_thread, end);

    // 6. If (end node, end offset) is not after (start node, start offset):
    if position_of_boundary_point((end.0.read(main_thread), end.1), (start.0.read(main_thread), start.1))
        != RelativeBoundaryPointPosition::After
    {
        // 1. If direction is "forward", call collapseToStart() on the context object's selection.
        // 2. Otherwise, call collapseToEnd() on the context object's selection.
        collapse_in_direction(main_thread, document, direction);

        // 3. Abort these steps.
        return;
    }

    // 7. If start node is a Text node and start offset is 0, set start offset to the index of start node, then set
    //    start node to its parent.
    if is_text(start.0)
        && start.1 == 0
        && let Some(parent) = start.0.parent()
    {
        start = (parent, index_of(main_thread, start.0));
    }

    // 8. If end node is a Text node and end offset is its length, set end offset to one plus the index of end node,
    //    then set end node to its parent.
    if is_text(end.0)
        && end.1 == length_of(main_thread, end.0)
        && let Some(parent) = end.0.parent()
    {
        end = (parent, index_of(main_thread, end.0) + 1);
    }

    // 9. Call collapse(start node, start offset) on the context object's selection.
    // NB: Collapsing can run script, which can change the nodes so that a boundary point is no longer valid. Nothing
    //     is deleted then.
    if !collapse(main_thread, document, start) {
        return;
    }

    // 10. Call extend(end node, end offset) on the context object's selection.
    if !selection_core::extend_selection(main_thread, document, end) {
        return;
    }

    // NB: See the INTEROP note at step 30.
    let starts_at_start_of_line = crate::editing::algorithms::is_at_start_of_line(main_thread, start);

    // 12. Let start block be the active range's start node.
    // 13. While start block's parent is in the same editing host and start block is an inline node, set start block to
    //     its parent.
    // 14. If start block is neither a block node nor an editing host, or "span" is not an allowed child of start block,
    //     or start block is a td or th, set start block to null.
    // 15. Let end block be the active range's end node.
    // 16. While end block's parent is in the same editing host and end block is an inline node, set end block to its
    //     parent.
    // 17. If end block is neither a block node nor an editing host, or "span" is not an allowed child of end block, or
    //     end block is a td or th, set end block to null.
    let Some((range_start, range_end)) = active_range_points(main_thread, document) else {
        return;
    };
    let start_block = deletion_block(main_thread, range_start.0);
    let end_block = deletion_block(main_thread, range_end.0);

    // 19. Record current states and values, and let overrides be the result.
    let mut overrides = record_current_states_and_values(main_thread, document);

    // INTEROP: Browsers keep the formatting of the deleted content for the text that is inserted next only if the
    //          selection starts with text. They do not keep it if it starts with an image or an empty element.
    let mut first_leaf = Some(start.0);
    if !is_text(start.0) || start.1 == length_of(main_thread, start.0) {
        first_leaf = child_at_index(start.0, start.1 as usize);
        while let Some(leaf) = first_leaf
            && let Some(first_child) = leaf.first_child()
        {
            first_leaf = Some(first_child);
        }
    }
    if first_leaf.is_some_and(|leaf| !is_text(leaf)) {
        overrides.clear();
    }

    // 21. If start node and end node are the same, and start node is an editable Text node:
    if start.0 == end.0 && is_text(start.0) && is_editable(main_thread, start.0) {
        // 1. Call deleteData(start offset, end offset − start offset) on start node.
        history::replace_data(
            main_thread,
            start.0,
            start.1 as usize,
            (end.1 - start.1) as usize,
            empty(),
        );

        // 2. Canonicalize whitespace at (start node, start offset), with fix collapsed space false.
        canonicalize_whitespace(main_thread, start, CanonicalizeWhitespaceMode::KeepCollapsedSpace);

        // 3. If direction is "forward", call collapseToStart() on the context object's selection.
        // 4. Otherwise, call collapseToEnd() on the context object's selection.
        collapse_in_direction(main_thread, document, direction);

        // 5. Restore states and values from overrides.
        restore_states_and_values(main_thread, document, &overrides);

        // 6. Abort these steps.
        return;
    }

    // NB: See the INTEROP note at step 30. Record whether the selection contains anything to delete before the steps
    //     below delete it.
    let mut selection_has_content =
        (is_text(start.0) && is_editable(main_thread, start.0) && start.1 < length_of(main_thread, start.0))
            || (is_text(end.0) && is_editable(main_thread, end.0) && end.1 > 0);

    // 22. If start node is an editable Text node, call deleteData() on it, with start offset as the first argument and
    //     (length of start node − start offset) as the second argument.
    if is_text(start.0) && is_editable(main_thread, start.0) {
        let count = length_of(main_thread, start.0) - start.1;
        history::replace_data(main_thread, start.0, start.1 as usize, count as usize, empty());
    }

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 23. Let node list be a list of nodes, initially empty.
        // 24. For each node contained in the active range, append node to node list if the last member of node list (if
        //     any) is not an ancestor of node; node is editable; and node is not a thead, tbody, tfoot, tr, th, or td.
        if let Some(range) = active_range_points(main_thread, document) {
            for_each_contained_node(main_thread, range, |main_thread, node| {
                if !node_list.is_empty() && is_ancestor_of(node_list.last(), node) {
                    return ControlFlow::Continue(());
                }
                if !is_editable(main_thread, node) {
                    return ControlFlow::Continue(());
                }

                // INTEROP: Browsers do not delete the body or the head element, or the content of the head element, in
                //          an editable html element. They delete the children of the body element instead.
                if is_a(node, NodeClassId::HTMLBodyElement)
                    || core::iter::successors(Some(node), |ancestor| ancestor.parent())
                        .any(|ancestor| is_a(ancestor, NodeClassId::HTMLHeadElement))
                {
                    return ControlFlow::Continue(());
                }

                if !is_a(node, NodeClassId::HTMLTableSectionElement)
                    && !is_a(node, NodeClassId::HTMLTableRowElement)
                    && !is_a(node, NodeClassId::HTMLTableCellElement)
                {
                    node_list.push(node);
                }
                ControlFlow::Continue(())
            });
        }
        if !node_list.is_empty() {
            selection_has_content = true;
        }

        // 25. For each node in node list:
        for index in 0..node_list.len() {
            let node = node_list.get(index);

            // 1. Let parent be the parent of node.
            // NB: All nodes in node list are descendants of the common ancestor and as such, always have a parent.
            let Some(mut parent) = node.parent() else {
                continue;
            };

            // 2. Remove node from parent.
            history::remove_node(main_thread, node);

            // INTEROP: Browsers remove the inline elements that the deletion leaves empty before they add a line break
            //          to an empty block, so that the line break is not inside them. The overrides keep their
            //          formatting for the text that is inserted next. So if the block node of parent has no visible
            //          children, do step 4 before step 3 as well.
            let strip_empty_wrappers = |main_thread: &mut MainThread<'_>, parent: &mut NodeRef| {
                // 4. If strip wrappers is true or parent is not an inclusive ancestor of start node, while parent is an
                //    editable inline node with length 0, let grandparent be the parent of parent, then remove parent
                //    from grandparent, then set parent to grandparent.
                if strip_wrappers || !is_inclusive_ancestor_of(*parent, start.0) {
                    while let Some(grandparent) = parent.parent()
                        && is_editable(main_thread, *parent)
                        && is_inline_node(main_thread, *parent)
                        && length_of(main_thread, *parent) == 0
                    {
                        history::remove_node(main_thread, *parent);
                        *parent = grandparent;
                    }
                }
            };
            // NB: Keep a font element, and put the line break in it as the spec does. The overrides would create a new
            //     font element for the text that is inserted next, but with the resolved values instead of the
            //     attributes of the old one, such as color="#0000ff" instead of color="blue". The editing tests expect
            //     the old font element to be kept, for example when typing after deleting all of
            //     <font color=blue>[foo]</font>.
            if let Some(block_node_of_parent) = block_node_of_node(main_thread, parent)
                && !has_visible_children(main_thread, block_node_of_parent)
                && !is_a(parent, NodeClassId::HTMLFontElement)
            {
                strip_empty_wrappers(main_thread, &mut parent);
            }

            // 3. If the block node of parent has no visible children, and parent is editable or an editing host, call
            //    createElement("br") on the context object and append the result as the last child of parent.
            if let Some(block_node_of_parent) = block_node_of_node(main_thread, parent)
                && !has_visible_children(main_thread, block_node_of_parent)
                && is_editable_or_editing_host(main_thread, parent)
            {
                let br = create_element(main_thread, document, "br");
                history::insert_node_before(main_thread, br, parent, None);
            }

            strip_empty_wrappers(main_thread, &mut parent);
        }
    });

    // 26. If end node is an editable Text node, call deleteData(0, end offset) on it.
    if is_editable(main_thread, end.0) && is_text(end.0) {
        history::replace_data(main_thread, end.0, 0, end.1 as usize, empty());
    }

    // 27. Canonicalize whitespace at the active range's start, with fix collapsed space false.
    let Some((range_start, _)) = active_range_points(main_thread, document) else {
        return;
    };
    canonicalize_whitespace(main_thread, range_start, CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 28. Canonicalize whitespace at the active range's end, with fix collapsed space false.
    let Some((_, range_end)) = active_range_points(main_thread, document) else {
        return;
    };
    canonicalize_whitespace(main_thread, range_end, CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 30. If block merging is false, or start block or end block is null, or start block is not in the same editing
    //     host as end block, or start block and end block are the same:
    let (Some(start_block), Some(end_block)) = (start_block, end_block) else {
        return finish_without_merging(main_thread, document, direction, &overrides);
    };
    if !block_merging || !is_in_same_editing_host(main_thread, start_block, end_block) || start_block == end_block {
        return finish_without_merging(main_thread, document, direction, &overrides);
    }

    // INTEROP: If the selection started at the start of a line and ended in a descendant block of start block, browsers
    //          only delete the selected content and the preceding lines, without moving the first line of end block
    //          out of it. The caret then goes to where the selection ended. If the selection contained nothing, the
    //          steps below are what deletes the line break before end block, so this does not apply.
    if starts_at_start_of_line && selection_has_content && is_ancestor_of(start_block, end_block) {
        selection_core::collapse_selection_to(main_thread, document, false);
        restore_states_and_values(main_thread, document, &overrides);
        return;
    }

    // 31. If start block has one child, which is a collapsed block prop, remove its child from it.
    if let Some(only_child) = start_block.first_child()
        && only_child.next_sibling().is_none()
        && is_collapsed_block_prop(main_thread, only_child)
    {
        history::remove_node(main_thread, only_child);
    }

    with_rooted_nodes(main_thread, |main_thread, moved| {
        with_rooted_nodes(main_thread, |main_thread, recorded_white_space_nodes| {
            let mut recorded_white_space = Vec::new();
            let merged = merge_blocks(
                main_thread,
                document,
                (start_block, end_block),
                &overrides,
                moved,
                recorded_white_space_nodes,
                &mut recorded_white_space,
            );
            let Some(values) = merged else {
                return;
            };

            // 36. Let ancestor be start block.
            let mut ancestor = start_block;

            // 37. While ancestor has an inclusive ancestor ol in the same editing host whose nextSibling is also an ol
            //     in the same editing host, or an inclusive ancestor ul in the same editing host whose nextSibling is
            //     also a ul in the same editing host:
            while core::iter::successors(Some(ancestor), |node| node.parent()).any(|inclusive_ancestor| {
                inclusive_ancestor.next_sibling().is_some_and(|next_sibling| {
                    is_in_same_editing_host(main_thread, ancestor, inclusive_ancestor)
                        && are_both_ols_or_uls_in_same_editing_host(main_thread, inclusive_ancestor, next_sibling)
                })
            }) {
                // 1. While ancestor and its nextSibling are not both ols in the same editing host, and are also not
                //    both uls in the same editing host, set ancestor to its parent.
                while let Some(parent) = ancestor.parent() {
                    if ancestor.next_sibling().is_some_and(|next_sibling| {
                        are_both_ols_or_uls_in_same_editing_host(main_thread, ancestor, next_sibling)
                    }) {
                        break;
                    }
                    ancestor = parent;
                }

                // 2. While ancestor's nextSibling has children, append ancestor's nextSibling's firstChild as the last
                //    child of ancestor, preserving ranges.
                let Some(next_sibling) = ancestor.next_sibling() else {
                    break;
                };
                let active_range = active_range(main_thread, document);
                while let Some(first_child) = next_sibling.first_child() {
                    let new_index = length_of(main_thread, ancestor);
                    move_node_preserving_ranges(main_thread, active_range, first_child, ancestor, new_index);
                }

                // 3. Remove ancestor's nextSibling from its parent.
                history::remove_node(main_thread, next_sibling);
            }

            // 38. Restore the values from values.
            restore_the_values_of_nodes(main_thread, moved.as_slice(), &values);
            if !recorded_white_space.is_empty() {
                restore_white_space_of_nodes(main_thread, recorded_white_space_nodes, &recorded_white_space);
            }

            // 39. If start block has no children, call createElement("br") on the context object and append the result
            //     as the last child of start block.
            if start_block.first_child().is_none() {
                let br = create_element(main_thread, document, "br");
                history::insert_node_before(main_thread, br, start_block, None);
            }

            // 40. Remove extraneous line breaks at the end of start block.
            remove_extraneous_line_breaks_at_the_end_of_node(main_thread, start_block);

            // 41. Restore states and values from overrides.
            restore_states_and_values(main_thread, document, &overrides);
        });
    });
}

/// Steps 30.1 to 30.4 of "delete the selection".
fn finish_without_merging(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    direction: DeletionDirection,
    overrides: &[crate::editing::commands::RecordedOverride],
) {
    // 1. If direction is "forward", call collapseToStart() on the context object's selection.
    // 2. Otherwise, call collapseToEnd() on the context object's selection.
    collapse_in_direction(main_thread, document, direction);

    // 3. Restore states and values from overrides.
    restore_states_and_values(main_thread, document, overrides);

    // 4. Abort these steps.
}

/// Appends `nodes` as the last children of `parent`, in order, preserving ranges.
fn append_preserving_ranges(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    nodes: &RootedNodes<'_>,
    parent: NodeRef,
) {
    let first_position = length_of(main_thread, parent);
    let active_range = active_range(main_thread, document);
    for (index, &node) in (0u32..).zip(nodes.as_slice()) {
        move_node_preserving_ranges(main_thread, active_range, node, parent, first_position + index);
    }
}

/// Steps 32 to 34 of "delete the selection", which move the content of end block to start block. Pushes the moved
/// nodes to `moved` and answers the values that it recorded for them, or none where the steps abort the algorithm.
fn merge_blocks(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (start_block, mut end_block): (NodeRef, NodeRef),
    overrides: &[crate::editing::commands::RecordedOverride],
    moved: &mut RootedNodes<'_>,
    recorded_white_space_nodes: &mut RootedNodes<'_>,
    recorded_white_space: &mut Vec<ResolvedWhiteSpace>,
) -> Option<Vec<Option<ak::Utf16String>>> {
    // 32. If start block is an ancestor of end block:
    if is_ancestor_of(start_block, end_block) {
        // 1. Let reference node be end block.
        let mut reference_node = end_block;

        // 2. While reference node is not a child of start block, set reference node to its parent.
        while let Some(parent) = reference_node.parent()
            && parent != start_block
        {
            reference_node = parent;
        }

        // 3. Call collapse() on the context object's selection, with first argument start block and second argument the
        //    index of reference node.
        let reference_index = index_of(main_thread, reference_node);
        collapse(main_thread, document, (start_block, reference_index));

        // 4. If end block has no children:
        if end_block.first_child().is_none() {
            // 1. While end block is editable and is the only child of its parent and is not a child of start block, let
            //    parent equal end block, then remove end block from parent, then set end block to parent.
            while let Some(parent) = end_block.parent()
                && is_editable(main_thread, end_block)
                && child_count(parent) == 1
                && parent != start_block
            {
                // AD-HOC: Set end_block's parent instead of end_block itself.
                //         See: https://github.com/w3c/editing/issues/473
                history::remove_node(main_thread, end_block);
                end_block = parent;
            }

            // 2. If end block is editable and is not an inline node, and its previousSibling and nextSibling are both
            //    inline nodes, call createElement("br") on the context object and insert it into end block's parent
            //    immediately after end block.
            if is_editable(main_thread, end_block)
                && !is_inline_node(main_thread, end_block)
                && let Some(previous_sibling) = end_block.previous_sibling()
                && let Some(next_sibling) = end_block.next_sibling()
                && is_inline_node(main_thread, previous_sibling)
                && is_inline_node(main_thread, next_sibling)
                && let Some(parent) = end_block.parent()
            {
                let br = create_element(main_thread, document, "br");
                history::insert_node_before(main_thread, br, parent, end_block.next_sibling());
            }

            // 3. If end block is editable, remove it from its parent.
            if is_editable(main_thread, end_block) {
                history::remove_node(main_thread, end_block);
            }

            // 4. Restore states and values from overrides.
            restore_states_and_values(main_thread, document, overrides);

            // 5. Abort these steps.
            return None;
        }

        // 5. If end block's firstChild is not an inline node, restore states and values from record, then abort these
        //    steps.
        let first_child = end_block.first_child().expect("end block has children");
        if !is_inline_node(main_thread, first_child) {
            restore_states_and_values(main_thread, document, overrides);
            return None;
        }

        // 6. Let children be a list of nodes, initially empty.
        // 7. Append the first child of end block to children.
        // 8. While children's last member is not a br, and children's last member's nextSibling is an inline node,
        //    append children's last member's nextSibling to children.
        // INTEROP: Only the first line is moved, and its line break is removed. See
        //          isolate_first_line_of_inline_run().
        isolate_first_line_of_inline_run(main_thread, end_block, first_child, moved);
        if moved.is_empty() {
            if end_block.first_child().is_none() && is_editable(main_thread, end_block) {
                history::remove_node(main_thread, end_block);
            }
            restore_states_and_values(main_thread, document, overrides);
            return None;
        }

        // 9. Record the values of children, and let values be the result.
        record_white_space_of_nodes(main_thread, moved, recorded_white_space_nodes, recorded_white_space);
        let values = record_the_values_of_nodes(main_thread, moved.as_slice());

        // 10. While children's first member's parent is not start block, split the parent of children.
        while moved.get(0).parent() != Some(start_block) {
            let active_range = active_range(main_thread, document);
            split_the_parent_of_nodes(main_thread, active_range, moved.as_slice());
        }

        // 11. If children's first member's previousSibling is an editable br, remove that br from its parent.
        if let Some(previous_sibling) = moved.get(0).previous_sibling()
            && is_br(previous_sibling)
            && is_editable(main_thread, previous_sibling)
        {
            history::remove_node(main_thread, previous_sibling);
        }
        return Some(values);
    }

    // 33. Otherwise, if start block is a descendant of end block:
    if is_ancestor_of(end_block, start_block) {
        // 1. Call collapse() on the context object's selection, with first argument start block and second argument
        //    start block's length.
        let start_block_length = length_of(main_thread, start_block);
        collapse(main_thread, document, (start_block, start_block_length));

        // 2. Let reference node be start block.
        let mut reference_node = start_block;

        // 3. While reference node is not a child of end block, set reference node to its parent.
        while let Some(parent) = reference_node.parent()
            && parent != end_block
        {
            reference_node = parent;
        }

        // 4. If reference node's nextSibling is an inline node and start block's lastChild is a br, remove start
        //    block's lastChild from it.
        if reference_node
            .next_sibling()
            .is_some_and(|next_sibling| is_inline_node(main_thread, next_sibling))
            && let Some(last_child) = start_block.last_child()
            && is_br(last_child)
        {
            history::remove_node(main_thread, last_child);
        }

        // 5. Let nodes to move be a list of nodes, initially empty.
        // 6. If reference node's nextSibling is neither null nor a block node, append it to nodes to move.
        // 7. While nodes to move is nonempty and its last member isn't a br and its last member's nextSibling is
        //    neither null nor a block node, append its last member's nextSibling to nodes to move.
        // INTEROP: Only the first line is moved, and its line break is removed. See
        //          isolate_first_line_of_inline_run().
        if let Some(next_sibling) = reference_node.next_sibling()
            && !is_block_node(main_thread, next_sibling)
        {
            isolate_first_line_of_inline_run(main_thread, end_block, next_sibling, moved);
        }

        // 8. Record the values of nodes to move, and let values be the result.
        record_white_space_of_nodes(main_thread, moved, recorded_white_space_nodes, recorded_white_space);
        let values = record_the_values_of_nodes(main_thread, moved.as_slice());

        // 9. For each node in nodes to move, append node as the last child of start block, preserving ranges.
        append_preserving_ranges(main_thread, document, moved, start_block);
        return Some(values);
    }

    // 34. Otherwise:
    // 1. Call collapse() on the context object's selection, with first argument start block and second argument
    //    start block's length.
    let start_block_length = length_of(main_thread, start_block);
    collapse(main_thread, document, (start_block, start_block_length));

    // 2. If end block's firstChild is an inline node and start block's lastChild is a br, remove start block's
    //    lastChild from it.
    if end_block
        .first_child()
        .is_some_and(|first_child| is_inline_node(main_thread, first_child))
        && let Some(last_child) = start_block.last_child()
        && is_br(last_child)
    {
        history::remove_node(main_thread, last_child);
    }

    // 3. Record the values of end block's children, and let values be the result.
    // INTEROP: If end block starts with an inline node and has another white-space style than start block, only
    //          its first line is moved, and its line break is removed. The other lines keep their white-space
    //          style in end block. See isolate_first_line_of_inline_run().
    match end_block.first_child() {
        Some(first_child)
            if is_inline_node(main_thread, first_child)
                && ResolvedWhiteSpace::of(main_thread, start_block)
                    != ResolvedWhiteSpace::of(main_thread, end_block) =>
        {
            isolate_first_line_of_inline_run(main_thread, end_block, first_child, moved);
        }
        _ => {
            let mut child = end_block.first_child();
            while let Some(current) = child {
                moved.push(current);
                child = current.next_sibling();
            }
        }
    }
    record_white_space_of_nodes(main_thread, moved, recorded_white_space_nodes, recorded_white_space);
    let values = record_the_values_of_nodes(main_thread, moved.as_slice());

    // 4. While end block has children, append the first child of end block to start block, preserving ranges.
    append_preserving_ranges(main_thread, document, moved, start_block);

    // 5. While end block has no children, let parent be the parent of end block, then remove end block from parent,
    //    then set end block to parent.
    while let Some(parent) = end_block.parent()
        && end_block.first_child().is_none()
    {
        history::remove_node(main_thread, end_block);
        end_block = parent;
    }
    Some(values)
}

fn is_li_dt_or_dd(node: NodeRef) -> bool {
    local_name(&node).is_some_and(|name| {
        ["li", "dt", "dd"]
            .iter()
            .any(|candidate| units_equal_ascii(name, candidate))
    })
}

fn is_editable_invisible_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    is_editable(main_thread, node) && is_invisible_node(main_thread, node)
}

/// The child of `node` with index `offset` − 1, if there is one.
fn child_before(node: NodeRef, offset: u32) -> Option<NodeRef> {
    offset
        .checked_sub(1)
        .and_then(|index| child_at_index(node, index as usize))
}

/// Selects from `start` to `end`, by calling collapse(start) and then extend(end) on the selection of `document`, and
/// answers false where either call throws. Collapsing can run script, which can change the nodes so that `end` is no
/// longer valid.
fn select(main_thread: &mut MainThread<'_>, document: NodeRef, start: BoundaryPoint, end: BoundaryPoint) -> bool {
    collapse(main_thread, document, start) && selection_core::extend_selection(main_thread, document, end)
}

/// The code point at the code unit `offset` of the data of the Text node `text`.
fn code_point_at(main_thread: &MainThread<'_>, text: NodeRef, offset: usize) -> u32 {
    let data = text.read(main_thread).data().units();
    let unit = data.code_unit_at(offset);
    if (0xd800..0xdc00).contains(&unit)
        && offset + 1 < data.len()
        && let next = data.code_unit_at(offset + 1)
        && (0xdc00..0xe000).contains(&next)
    {
        return 0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(next) - 0xdc00);
    }
    u32::from(unit)
}

/// Where Backspace at `offset` in the data of the Text node `text` deletes from, where the caret would move back to
/// `start`.
pub(crate) fn backspace_start(main_thread: &mut MainThread<'_>, text: NodeRef, start: usize, offset: usize) -> usize {
    // The caret also moves over collapsed white space, which is deleted as a whole.
    if offset.saturating_sub(start) < 2 || grapheme_boundary(main_thread, text, offset, false) != Some(start) {
        return start;
    }

    // A password shows one mark for each grapheme cluster, which deleting only a part of the cluster would not change.
    if text.read(main_thread).core().is_password_input_text() {
        return start;
    }

    let data = text.read(main_thread).data().units();
    let grapheme_cluster: Vec<u16> = (start..offset).map(|index| data.code_unit_at(index)).collect();
    // SAFETY: The code units are live for the call.
    start + unsafe { unicode_backward_deletion_offset(grapheme_cluster.as_ptr(), grapheme_cluster.len()) }
}

/// Where Backspace with the caret at `end` deletes from, where the caret would move back to `start`.
pub(crate) fn backspace_start_point(
    main_thread: &mut MainThread<'_>,
    start: BoundaryPoint,
    end: BoundaryPoint,
) -> BoundaryPoint {
    let (text, start_offset) = start;
    if !is_text(text) {
        return start;
    }

    // NB: The caret may be after the Text node that the character is in, such as at the start of the next Text node.
    let end_offset = if text == end.0 {
        end.1
    } else {
        length_of(main_thread, text)
    };
    let offset = backspace_start(main_thread, text, start_offset as usize, end_offset as usize);
    (text, offset as u32)
}

/// Whether `node` is an inline element whose content editing does not ignore, which text that is inline content of the
/// same block can be on both sides of.
fn is_inline_element_with_content(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    node.is_element() && is_inline_node(main_thread, node) && !editing_ignores_content(node)
}

/// Returns the Text node that follows text in tree order within block, if only inline elements are between them.
fn next_text_in_inline_content(main_thread: &mut MainThread<'_>, text: NodeRef, block: NodeRef) -> Option<NodeRef> {
    let mut node = next_in_pre_order(text, Some(block));
    while let Some(current) = node {
        if is_text(current) {
            return Some(current);
        }
        if !is_inline_element_with_content(main_thread, current) {
            return None;
        }
        node = next_in_pre_order(current, Some(block));
    }
    None
}

/// Returns the Text node that precedes text in tree order within block, if only inline elements are between them.
fn previous_text_in_inline_content(main_thread: &mut MainThread<'_>, text: NodeRef, block: NodeRef) -> Option<NodeRef> {
    let mut node = previous_in_pre_order(text);
    while let Some(current) = node
        && current != block
    {
        if is_text(current) {
            return Some(current);
        }
        // NB: Inclusive ancestors of text precede it in tree order but are not between it and the previous Text node.
        if !is_inclusive_ancestor_of(current, text) && !is_inline_element_with_content(main_thread, current) {
            return None;
        }
        node = previous_in_pre_order(current);
    }
    None
}

/// Whether `text` has an a element as an ancestor.
fn has_anchor_ancestor(text: NodeRef) -> bool {
    core::iter::successors(text.parent(), |ancestor| ancestor.parent())
        .any(|ancestor| is_a(ancestor, NodeClassId::HTMLAnchorElement))
}

/// INTEROP: When the user deletes a character in text, browsers delete the content between the caret and the adjacent
///          visible caret position, which includes collapsed white-space. They then rebalance the white-space after
///          the deletion only in one Text node, instead of canonicalizing the white-space sequence across nodes. See the
///          INTEROP note at rebalance_whitespace_in_text_node(). This handles the deletions in collapsible white-space
///          that do not leave an element empty. It returns false if it did not handle the deletion.
fn delete_character_in_text(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    direction: SelectionDirection,
) -> bool {
    let Some((mut caret, end)) = active_range_points(main_thread, document) else {
        return false;
    };
    if caret != end {
        return false;
    }

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node().
    if is_text(caret.0) {
        let offset = remove_collapsed_spaces_in_text_node_at(main_thread, caret.0, caret.1, None);
        if offset != caret.1 {
            collapse(main_thread, document, (caret.0, offset));
        }
        let Some((start, _)) = active_range_points(main_thread, document) else {
            return false;
        };
        caret = start;
    }

    let downstream = selection_core::selection_focus_is_downstream(document);
    let Some((destination_node, destination_offset)) = move_caret_by_character_for_editing(
        main_thread,
        document,
        (caret.0, caret.1 as usize, downstream),
        direction,
    ) else {
        return false;
    };

    let mut start = caret;
    let destination_offset = u32::try_from(destination_offset).expect("an offset fits in an unsigned long");
    let mut end = (destination_node, destination_offset);
    if direction == SelectionDirection::Backward {
        core::mem::swap(&mut start, &mut end);
    }
    if position_of_boundary_point((start.0.read(main_thread), start.1), (end.0.read(main_thread), end.1))
        != RelativeBoundaryPointPosition::Before
    {
        return false;
    }

    let mut start_text = start.0;
    let end_text = end.0;
    if !is_text(start_text) || !is_text(end_text) {
        return false;
    }
    let Some(block) = block_node_of_node(main_thread, start_text) else {
        return false;
    };
    if block_node_of_node(main_thread, end_text) != Some(block) {
        return false;
    }

    if direction == SelectionDirection::Backward {
        start = backspace_start_point(main_thread, start, end);
    }

    // NB: Start from the upstream equivalent of the start, the end of the preceding Text node.
    if start.1 == 0
        && let Some(previous_text) = previous_text_in_inline_content(main_thread, start_text, block)
    {
        start_text = previous_text;
        start = (start_text, length_of(main_thread, start_text));
    }

    with_rooted_nodes(main_thread, |main_thread, texts| {
        // Collect the Text nodes from start to end, which must only have inline elements between them.
        texts.push(start_text);
        while texts.last() != end_text {
            let Some(next_text) = next_text_in_inline_content(main_thread, texts.last(), block) else {
                return false;
            };
            texts.push(next_text);
        }

        // NB: Leave deletions in links to the steps below, which handle the link boundaries.
        for index in 0..texts.len() {
            let text = texts.get(index);
            if !is_editable(main_thread, text)
                || text.parent().is_none()
                || has_anchor_ancestor(text)
                || text_preserves_spaces(main_thread, text)
            {
                return false;
            }
        }

        // Only handle blocks that contain nothing but text and inline elements that are not empty, and that keep some
        // visible text.
        let mut keeps_visible_text = false;
        let mut descendant = block.first_child();
        while let Some(node) = descendant {
            if is_text(node) {
                if !keeps_visible_text {
                    let length = length_of(main_thread, node);
                    let (deleted_start, deleted_end) = if node == start_text || node == end_text {
                        (
                            if node == start_text { start.1 } else { 0 },
                            if node == end_text { end.1 } else { length },
                        )
                    } else if texts.as_slice().contains(&node) {
                        (0, length)
                    } else {
                        (0, 0)
                    };
                    let data = node.read(main_thread).data().units();
                    keeps_visible_text = (0..length).any(|offset| {
                        (offset < deleted_start || offset >= deleted_end)
                            && !matches!(data.code_unit_at(offset as usize), 0x20 | 0x09 | 0x0A | 0x0D)
                    });
                }
            } else if !is_inline_element_with_content(main_thread, node) || node.first_child().is_none() {
                return false;
            }
            descendant = next_in_pre_order(node, Some(block));
        }
        if !keeps_visible_text {
            return false;
        }

        // Do not handle deletions that leave an element without children.
        for index in 0..texts.len() {
            let text = texts.get(index);
            let length = length_of(main_thread, text);
            let delete_start = if text == start_text { start.1 } else { 0 };
            let delete_end = if text == end_text { end.1 } else { length };
            if delete_start == 0 && delete_end == length && text.parent().is_some_and(|parent| child_count(parent) == 1)
            {
                return false;
            }
        }

        // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node().
        let same_text = end_text == start_text;
        start.1 =
            remove_collapsed_spaces_in_text_node_at(main_thread, start_text, start.1, same_text.then_some(&mut end.1));
        end.1 =
            remove_collapsed_spaces_in_text_node_at(main_thread, end_text, end.1, same_text.then_some(&mut start.1));
        if end.1 == length_of(main_thread, end_text)
            && let Some(next_text) = next_text_in_inline_content(main_thread, end_text, block)
        {
            remove_collapsed_spaces_in_text_node(main_thread, next_text, 0);
        }

        for index in 0..texts.len() {
            let text = texts.get(index);
            let delete_start = if text == start_text { start.1 } else { 0 };
            let delete_end = if text == end_text {
                end.1
            } else {
                length_of(main_thread, text)
            };
            if delete_end > delete_start {
                history::replace_data(
                    main_thread,
                    text,
                    delete_start as usize,
                    (delete_end - delete_start) as usize,
                    empty(),
                );
            }
            if text != start_text && length_of(main_thread, text) == 0 {
                history::remove_node(main_thread, text);
            }
        }

        // Rebalance the white-space at the downstream equivalent of the deletion point.
        let mut rebalanced = (start_text, start.1 as usize);
        if start.1 == length_of(main_thread, start_text) {
            let mut next_text = next_text_in_inline_content(main_thread, start_text, block);
            while let Some(text) = next_text {
                if length_of(main_thread, text) != 0 {
                    rebalanced = (text, 0);
                    break;
                }
                next_text = next_text_in_inline_content(main_thread, text, block);
            }
        }
        rebalance_whitespace_in_text_node(main_thread, rebalanced.0, rebalanced.1);

        if length_of(main_thread, start_text) == 0
            && let Some(parent) = start_text.parent()
        {
            let index = index_of(main_thread, start_text);
            history::remove_node(main_thread, start_text);
            collapse(main_thread, document, (parent, index));
        } else {
            collapse(main_thread, document, (start_text, start.1));
        }
        true
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#the-delete-command
pub(crate) fn delete_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // NB: See the INTEROP note at delete_character_in_text(), which reads layout.
    if delete_character_in_text(main_thread, document, SelectionDirection::Backward) {
        return true;
    }
    let Some(range) = active_range(main_thread, document) else {
        return false;
    };
    let (range_start, range_end) = boundary_points_of(main_thread, range);

    // 1. If the active range is not collapsed, delete the selection and return true.
    if range_start != range_end {
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);
        return true;
    }

    // 2. Canonicalize whitespace at the active range's start.
    canonicalize_whitespace(main_thread, range_start, CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Let node and offset be the active range's start node and offset.
    let Some((range_start, _)) = active_range_points(main_thread, document) else {
        return true;
    };
    let (mut node, mut offset) = range_start;

    // 4. Repeat the following steps:
    let mut offset_minus_one_child;
    loop {
        offset_minus_one_child = child_before(node, offset);

        // 1. If offset is zero and node's previousSibling is an editable invisible node, remove node's previousSibling
        //    from its parent.
        if let Some(previous_sibling) = node.previous_sibling()
            && offset == 0
            && is_editable_invisible_node(main_thread, previous_sibling)
        {
            history::remove_node(main_thread, previous_sibling);
            continue;
        }

        // 2. Otherwise, if node has a child with index offset − 1 and that child is an editable invisible node, remove
        //    that child from node, then subtract one from offset.
        if let Some(child) = offset_minus_one_child
            && is_editable_invisible_node(main_thread, child)
        {
            history::remove_node(main_thread, child);
            offset -= 1;
            continue;
        }

        // 3. Otherwise, if offset is zero and node is an inline node, or if node is an invisible node, set offset to the
        //    index of node, then set node to its parent.
        if (offset == 0 && is_inline_node(main_thread, node)) || is_invisible_node(main_thread, node) {
            let Some(parent) = node.parent() else {
                break;
            };
            offset = index_of(main_thread, node);
            node = parent;
            continue;
        }

        // 4. Otherwise, if node has a child with index offset − 1 and that child is an editable a, remove that child
        //    from node, preserving its descendants. Then return true.
        if let Some(child) = offset_minus_one_child
            && is_a(child, NodeClassId::HTMLAnchorElement)
            && is_editable(main_thread, child)
        {
            let active_range = active_range(main_thread, document);
            remove_node_preserving_its_descendants(main_thread, active_range, child);
            return true;
        }

        // 5. Otherwise, if node has a child with index offset − 1 and that child is not a block node or a br or an img,
        //    set node to that child, then set offset to the length of node.
        if let Some(child) = offset_minus_one_child
            && !is_block_node(main_thread, child)
            && !is_br(child)
            && !is_img(child)
        {
            node = child;
            offset = length_of(main_thread, node);
            continue;
        }

        // 6. Otherwise, break from this loop.
        break;
    }

    // 5. If node is a Text node and offset is not zero, or if node is a block node that has a child with index offset −
    //    1 and that child is a br or hr or img:
    // INTEROP: Images can be deleted inside inline wrappers as well as blocks.
    let child_is_deletable = child_before(node, offset).is_some_and(|child| {
        is_img(child) || (is_block_node(main_thread, node) && (is_br(child) || is_a(child, NodeClassId::HTMLHRElement)))
    });
    if (is_text(node) && offset != 0) || child_is_deletable {
        let start_offset = if is_text(node) {
            let start = grapheme_boundary(main_thread, node, offset as usize, false).unwrap_or(offset as usize - 1);
            backspace_start(main_thread, node, start, offset as usize) as u32
        } else {
            offset - 1
        };

        // 1. Call collapse(node, offset) on the context object's selection.
        // 2. Call extend(node, offset − 1) on the context object's selection.
        // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
        if !select(main_thread, document, (node, offset), (node, start_offset)) {
            return false;
        }

        // 3. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // INTEROP: Backspacing at an inline boundary preserves the following rendered whitespace, including a
        //          trailing space which becomes non-breaking. Insertion keeps the untouched run as authored.
        if let Some((range_start, _)) = active_range_points(main_thread, document) {
            let point = last_equivalent_point(main_thread, range_start);
            canonicalize_whitespace(main_thread, point, CanonicalizeWhitespaceMode::KeepCollapsedSpace);
        }

        // 4. Return true.
        return true;
    }

    // 6. If node is an inline node, return true.
    if is_inline_node(main_thread, node) {
        return true;
    }

    // 7. If node is an li or dt or dd and is the first child of its parent, and offset is zero:
    if offset == 0 && index_of(main_thread, node) == 0 && is_li_dt_or_dd(node) {
        with_rooted_nodes(main_thread, |main_thread, items| {
            // 1. Let items be a list of all lis that are ancestors of node.
            let mut ancestor = node.parent();
            while let Some(current) = ancestor {
                if is_li(current) {
                    items.push(current);
                }
                ancestor = current.parent();
            }

            // 2. Normalize sublists of each item in items.
            for index in 0..items.len() {
                let active_range = active_range(main_thread, document);
                normalize_sublists_in_node(main_thread, active_range, items.get(index));
            }
        });

        // 3. Record the values of the one-node list consisting of node, and let values be the result.
        let values = record_the_values_of_nodes(main_thread, &[node]);

        // 4. Split the parent of the one-node list consisting of node.
        let active_range = active_range(main_thread, document);
        split_the_parent_of_nodes(main_thread, active_range, &[node]);

        // 5. Restore the values from values.
        restore_the_values_of_nodes(main_thread, &[node], &values);

        // 6. If node is a dd or dt, and it is not an allowed child of any of its ancestors in the same editing host, set
        //    the tag name of node to the default single-line container name and let node be the result.
        if local_name(&node).is_some_and(|name| units_equal_ascii(name, "dd") || units_equal_ascii(name, "dt")) {
            let allowed_child_of_any_ancestor = core::iter::successors(node.parent(), |ancestor| ancestor.parent())
                .any(|ancestor| {
                    is_in_same_editing_host(main_thread, node, ancestor)
                        && is_allowed_child_of_node(main_thread, NodeOrName::Node(node), NodeOrName::Node(ancestor))
                });
            if !allowed_child_of_any_ancestor {
                let name = default_single_line_container_name(document);
                node = set_the_tag_name(main_thread, node, &name);
            }
        }

        // 7. Fix disallowed ancestors of node.
        fix_disallowed_ancestors_of_node(main_thread, node);

        // 8. Return true.
        return true;
    }

    // 8. Let start node equal node and let start offset equal offset.
    let mut start_node = node;
    let mut start_offset = offset;

    // 9. Repeat the following steps:
    loop {
        // AD-HOC: If start node is not a Node or is a Document, return false. This prevents a crash by dereferencing a
        //         null pointer in step 1 below, and by collapsing the selection into a doctype in step 17. Edits
        //         outside of <body> might be prohibited: https://github.com/w3c/editing/issues/405
        if start_node.node_type() == NodeType::DOCUMENT_NODE {
            return false;
        }

        // 1. If start offset is zero, set start offset to the index of start node and then set start node to its
        //    parent.
        if start_offset == 0 {
            let Some(parent) = start_node.parent() else {
                return false;
            };
            start_offset = index_of(main_thread, start_node);
            start_node = parent;
            continue;
        }

        // 2. Otherwise, if start node has an editable invisible child with index start offset minus one, remove it from
        //    start node and subtract one from start offset.
        if let Some(child) = child_before(start_node, start_offset)
            && is_editable_invisible_node(main_thread, child)
        {
            history::remove_node(main_thread, child);
            start_offset -= 1;
            continue;
        }

        // 3. Otherwise, break from this loop.
        break;
    }

    // 10. If offset is zero, and node has an editable inclusive ancestor in the same editing host that's an indentation
    //     element:
    if offset == 0
        && core::iter::successors(Some(node), |ancestor| ancestor.parent()).any(|ancestor| {
            is_editable(main_thread, ancestor)
                && is_in_same_editing_host(main_thread, ancestor, node)
                && is_indentation_element(main_thread, ancestor)
        })
    {
        // 1. Block-extend the range whose start and end are both (node, 0), and let new range be the result.
        let new_range = block_extend_a_range(main_thread, (node, 0), (node, 0));

        with_rooted_nodes(main_thread, |main_thread, node_list| {
            // 2. Let node list be a list of nodes, initially empty.
            // 3. For each node current node contained in new range, append current node to node list if the last member
            //    of node list (if any) is not an ancestor of current node, and current node is editable but has no
            //    editable descendants.
            for_each_contained_node(main_thread, new_range, |main_thread, current_node| {
                if !node_list.is_empty() && is_ancestor_of(node_list.last(), current_node) {
                    return ControlFlow::Continue(());
                }
                if !is_editable(main_thread, current_node) {
                    return ControlFlow::Continue(());
                }
                let mut descendant = current_node.first_child();
                while let Some(current) = descendant {
                    if is_editable(main_thread, current) {
                        return ControlFlow::Continue(());
                    }
                    descendant = crate::editing::algorithms::next_in_pre_order(current, Some(current_node));
                }
                node_list.push(current_node);
                ControlFlow::Continue(())
            });

            // 4. Outdent each node in node list.
            for index in 0..node_list.len() {
                outdent(main_thread, node_list.get(index));
            }
        });

        // 5. Return true.
        return true;
    }

    // 11. If the child of start node with index start offset is a table, return true.
    if child_at_index(start_node, start_offset as usize).is_some_and(|child| is_a(child, NodeClassId::HTMLTableElement))
    {
        return true;
    }

    // 12. If start node has a child with index start offset − 1, and that child is a table:
    let offset_minus_one_child = child_before(start_node, start_offset);
    if offset_minus_one_child.is_some_and(|child| is_a(child, NodeClassId::HTMLTableElement)) {
        // 1. Call collapse(start node, start offset − 1) on the context object's selection.
        // 2. Call extend(start node, start offset) on the context object's selection.
        select(
            main_thread,
            document,
            (start_node, start_offset - 1),
            (start_node, start_offset),
        );

        // 3. Return true.
        return true;
    }

    // 13. If offset is zero; and either the child of start node with index start offset minus one is an hr, or the
    //     child is a br whose previousSibling is either a br or not an inline node:
    if offset == 0
        && let Some(child) = offset_minus_one_child
        && (is_a(child, NodeClassId::HTMLHRElement)
            || (is_br(child)
                && child.previous_sibling().is_some_and(|previous_sibling| {
                    is_br(previous_sibling) || !is_inline_node(main_thread, previous_sibling)
                })))
    {
        // 1. Call collapse(start node, start offset − 1) on the context object's selection.
        // 2. Call extend(start node, start offset) on the context object's selection.
        select(
            main_thread,
            document,
            (start_node, start_offset - 1),
            (start_node, start_offset),
        );

        // 3. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // 4. Call collapse(node, offset) on the selection.
        collapse(main_thread, document, (node, offset));

        // 5. Return true.
        return true;
    }

    // 14. If the child of start node with index start offset is an li or dt or dd, and that child's firstChild is an
    //     inline node, and start offset is not zero:
    // NB: Step 9 above guarantees that start offset is not zero here.
    let start_offset_child = child_at_index(start_node, start_offset as usize);
    if let Some(child) = start_offset_child
        && is_li_dt_or_dd(child)
        && child
            .first_child()
            .is_some_and(|first_child| is_inline_node(main_thread, first_child))
    {
        // 1. Let previous item be the child of start node with index start offset minus one.
        let previous_item = child_before(start_node, start_offset).expect("start offset is not zero");

        // 2. If previous item's lastChild is an inline node other than a br, call createElement("br") on the context
        //    object and append the result as the last child of previous item.
        let previous_item_last_child = previous_item.last_child();
        if let Some(last_child) = previous_item_last_child
            && is_inline_node(main_thread, last_child)
            && !is_br(last_child)
        {
            let br = create_element(main_thread, document, "br");
            history::insert_node_before(main_thread, br, previous_item, None);
        }

        // 3. If previous item's lastChild is an inline node, call createElement("br") on the context object and append
        //    the result as the last child of previous item.
        // NB: As in step 2, this looks at the last child that previous item had before step 2.
        if let Some(last_child) = previous_item_last_child
            && is_inline_node(main_thread, last_child)
        {
            let br = create_element(main_thread, document, "br");
            history::insert_node_before(main_thread, br, previous_item, None);
        }
    }

    // 15. If start node's child with index start offset is an li or dt or dd, and that child's previousSibling is also
    //     an li or dt or dd:
    if let Some(child) = start_offset_child
        && is_li_dt_or_dd(child)
        && child.previous_sibling().is_some_and(is_li_dt_or_dd)
    {
        // 1. Call cloneRange() on the active range, and let original range be the result.
        // NB: The clone is a live range, which the deletion below updates.
        let (original_start, original_end) = boundary_points_of(main_thread, range);
        let original_range = hooks::create_range(
            main_thread,
            original_start.0,
            original_start.1,
            original_end.0,
            original_end.1,
        );

        // 2. Set start node to its child with index start offset − 1.
        start_node = child_before(start_node, start_offset).expect("start offset is not zero");

        // 3. Set start offset to start node's length.
        start_offset = length_of(main_thread, start_node);

        // 4. Set node to start node's nextSibling.
        let node = start_node.next_sibling().expect("the li, dt or dd follows start node");

        // 5. Call collapse(start node, start offset) on the context object's selection.
        // 6. Call extend(node, 0) on the context object's selection.
        // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
        if !select(main_thread, document, (start_node, start_offset), (node, 0)) {
            return false;
        }

        // 7. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // 8. Call removeAllRanges() on the context object's selection.
        // 9. Call addRange(original range) on the context object's selection.
        // NB: Nothing else has the original range, so selecting its boundary points is the same.
        let (original_start, original_end) = boundary_points_of(main_thread, original_range);
        // NB: Nothing is edited after this, so the command succeeds even where the selection cannot be restored.
        let _ = select(main_thread, document, original_start, original_end);

        // 10. Return true.
        return true;
    }

    // 16. While start node has a child with index start offset minus one:
    while let Some(child) = child_before(start_node, start_offset) {
        // 1. If start node's child with index start offset minus one is editable and invisible, remove it from start
        //    node, then subtract one from start offset.
        if is_editable_invisible_node(main_thread, child) {
            history::remove_node(main_thread, child);
            start_offset -= 1;
        }
        // 2. Otherwise, set start node to its child with index start offset minus one, then set start offset to the
        //    length of start node.
        else {
            start_node = child;
            start_offset = length_of(main_thread, start_node);
        }
    }

    // 17. Call collapse(start node, start offset) on the context object's selection.
    // 18. Call extend(node, offset) on the context object's selection.
    // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
    if !select(main_thread, document, (start_node, start_offset), (node, offset)) {
        return false;
    }

    // 19. Delete the selection, with direction "backward".
    delete_the_selection(main_thread, document, true, true, DeletionDirection::Backward);

    // 20. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-forwarddelete-command
pub(crate) fn forward_delete_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // NB: See the INTEROP note at delete_character_in_text(), which reads layout.
    if delete_character_in_text(main_thread, document, SelectionDirection::Forward) {
        return true;
    }

    let Some((range_start, range_end)) = active_range_points(main_thread, document) else {
        return false;
    };

    // 1. If the active range is not collapsed, delete the selection and return true.
    if range_start != range_end {
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);
        return true;
    }

    // 2. Canonicalize whitespace at the active range's start.
    canonicalize_whitespace(main_thread, range_start, CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Let node and offset be the active range's start node and offset.
    let Some((range_start, _)) = active_range_points(main_thread, document) else {
        return true;
    };
    let (mut node, mut offset) = range_start;

    // 4. Repeat the following steps:
    loop {
        // 1. If offset is the length of node and node's nextSibling is an editable invisible node, remove node's
        //    nextSibling from its parent.
        if offset == length_of(main_thread, node)
            && let Some(next_sibling) = node.next_sibling()
            && is_editable_invisible_node(main_thread, next_sibling)
        {
            history::remove_node(main_thread, next_sibling);
            continue;
        }

        // 2. Otherwise, if node has a child with index offset and that child is an editable invisible node, remove that
        //    child from node.
        let child_at_offset = child_at_index(node, offset as usize);
        if let Some(child) = child_at_offset
            && is_editable_invisible_node(main_thread, child)
        {
            history::remove_node(main_thread, child);
            continue;
        }

        // 3. Otherwise, if offset is the length of node and node is an inline node, or if node is invisible, set offset
        //    to one plus the index of node, then set node to its parent.
        if let Some(parent) = node.parent()
            && ((offset == length_of(main_thread, node) && is_inline_node(main_thread, node))
                || is_invisible_node(main_thread, node))
        {
            offset = index_of(main_thread, node) + 1;
            node = parent;
            continue;
        }

        // 4. Otherwise, if node has a child with index offset and that child is neither a block node nor a br nor an img
        //    nor a collapsed block prop, set node to that child, then set offset to zero.
        if let Some(child) = child_at_offset
            && !is_block_node(main_thread, child)
            && !is_br(child)
            && !is_img(child)
            && !is_collapsed_block_prop(main_thread, child)
        {
            node = child;
            offset = 0;
            continue;
        }

        // 5. Otherwise, break from this loop.
        break;
    }

    // 5. If node is a Text node and offset is not node's length:
    if is_text(node) && offset != length_of(main_thread, node) {
        // 1. Let end offset be offset plus one.
        let next_boundary = |main_thread: &mut MainThread<'_>, offset: u32| {
            grapheme_boundary(main_thread, node, offset as usize, true).map_or(offset + 1, |boundary| boundary as u32)
        };
        let mut end_offset = next_boundary(main_thread, offset);

        // 2. While end offset is not node's length and the end offsetth code unit of node's data has general category M
        //    when interpreted as a Unicode code point, add one to end offset.
        while end_offset != length_of(main_thread, node)
            && code_point_has_mark_general_category(code_point_at(main_thread, node, end_offset as usize))
        {
            end_offset = next_boundary(main_thread, end_offset);
        }

        // 3. Call collapse(node, offset) on the context object's selection.
        // 4. Call extend(node, end offset) on the context object's selection.
        // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
        if !select(main_thread, document, (node, offset), (node, end_offset)) {
            return false;
        }

        // 5. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // 6. Return true.
        return true;
    }

    // 6. If node is an inline node, return true.
    // INTEROP: An image in an inline wrapper is still deletable from the adjacent caret.
    if is_inline_node(main_thread, node) && !child_at_index(node, offset as usize).is_some_and(is_img) {
        return true;
    }

    // 7. If node has a child with index offset and that child is a br or hr or img, but is not a collapsed block prop:
    if let Some(child) = child_at_index(node, offset as usize)
        && (is_br(child) || is_a(child, NodeClassId::HTMLHRElement) || is_img(child))
        && !is_collapsed_block_prop(main_thread, child)
    {
        // 1. Call collapse(node, offset) on the context object's selection.
        // 2. Call extend(node, offset + 1) on the context object's selection.
        // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
        if !select(main_thread, document, (node, offset), (node, offset + 1)) {
            return false;
        }

        // 3. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // 4. Return true.
        return true;
    }

    // 8. Let end node equal node and let end offset equal offset.
    let mut end_node = node;
    let mut end_offset = offset;

    // 9. If end node has a child with index end offset, and that child is a collapsed block prop, add one to end
    //    offset.
    if let Some(child) = child_at_index(end_node, end_offset as usize)
        && is_collapsed_block_prop(main_thread, child)
    {
        end_offset += 1;
    }

    // 10. Repeat the following steps:
    loop {
        // 1. If end offset is the length of end node, set end offset to one plus the index of end node and then set end
        //    node to its parent.
        if let Some(parent) = end_node.parent()
            && end_offset == length_of(main_thread, end_node)
        {
            end_offset = index_of(main_thread, end_node) + 1;
            end_node = parent;
            continue;
        }

        // 2. Otherwise, if end node has an editable invisible child with index end offset, remove it from end node.
        if let Some(child) = child_at_index(end_node, end_offset as usize)
            && is_editable_invisible_node(main_thread, child)
        {
            history::remove_node(main_thread, child);
            continue;
        }

        // 3. Otherwise, break from this loop.
        break;
    }

    // 11. If the child of end node with index end offset minus one is a table, return true.
    if child_before(end_node, end_offset).is_some_and(|child| is_a(child, NodeClassId::HTMLTableElement)) {
        return true;
    }

    // 12. If the child of end node with index end offset is a table:
    if child_at_index(end_node, end_offset as usize).is_some_and(|child| is_a(child, NodeClassId::HTMLTableElement)) {
        // 1. Call collapse(end node, end offset) on the context object's selection.
        // 2. Call extend(end node, end offset + 1) on the context object's selection.
        select(
            main_thread,
            document,
            (end_node, end_offset),
            (end_node, end_offset + 1),
        );

        // 3. Return true.
        return true;
    }

    // 13. If offset is the length of node, and the child of end node with index end offset is an hr or br:
    if offset == length_of(main_thread, node)
        && child_at_index(end_node, end_offset as usize)
            .is_some_and(|child| is_a(child, NodeClassId::HTMLHRElement) || is_br(child))
    {
        // 1. Call collapse(end node, end offset) on the context object's selection.
        // 2. Call extend(end node, end offset + 1) on the context object's selection.
        select(
            main_thread,
            document,
            (end_node, end_offset),
            (end_node, end_offset + 1),
        );

        // 3. Delete the selection.
        delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

        // 4. Call collapse(node, offset) on the selection.
        collapse(main_thread, document, (node, offset));

        // 5. Return true.
        return true;
    }

    // 14. While end node has a child with index end offset:
    while let Some(child) = child_at_index(end_node, end_offset as usize) {
        // 1. If end node's child with index end offset is editable and invisible, remove it from end node.
        if is_editable_invisible_node(main_thread, child) {
            history::remove_node(main_thread, child);
        }
        // 2. Otherwise, set end node to its child with index end offset and set end offset to zero.
        else {
            end_node = child;
            end_offset = 0;
        }
    }

    // 15. Call collapse(node, offset) on the context object's selection.
    // 16. Call extend(end node, end offset) on the context object's selection.
    // NB: See select(). Nothing is deleted where selecting throws, so the command fails.
    if !select(main_thread, document, (node, offset), (end_node, end_offset)) {
        return false;
    }

    // 17. Delete the selection.
    delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

    // AD-HOC: Return true.
    true
}
