/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands that insert text, line breaks, paragraphs and HTML at the selection.
//! https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
//! https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command

use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::dom::editability::{editing_host, is_editable, is_editable_or_editing_host, is_editing_host};
use crate::dom::hooks::{self, ElementCreation};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY;
use crate::dom::range::{RangeCell, StartOrEnd};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::units_equal_ascii;
use crate::editing::algorithms::{
    BoundaryPoint, CanonicalizeWhitespaceMode, NodeOrName, active_range, block_extend_a_range, block_node_of_node,
    canonicalize_whitespace, child_at_index, editing_ignores_content, first_equivalent_point, has_visible_children,
    index_of, is_allowed_child_of_node, is_block_node, is_br, is_collapsed_line_break, is_heading, is_html_element,
    is_in_same_editing_host, is_inline_node, is_prohibited_paragraph_child, is_prohibited_paragraph_child_name,
    is_single_line_container, is_text, is_whitespace_node, last_equivalent_point, length_of, local_name,
    rebalance_whitespace_in_text_node, remove_collapsed_spaces_in_text_node_at, resolved_display, resolved_keyword,
    split_the_parent_of_nodes,
};
use crate::editing::commands::{
    canonicalize_collapsed_selection_for_editing, default_single_line_container_name, record_current_overrides,
    restore_overrides_that_add_formatting, restore_states_and_values, unset_link_overrides_of,
};
use crate::editing::deletion::{
    DeletionDirection, active_range_points, delete_the_selection, white_space_is_from_default_style,
};
use crate::editing::formatting::{
    boundary_points_of, child_count, copy_attributes, element_changes_formatting, fix_disallowed_ancestors_of_node,
    for_each_contained_node, has_attribute, is_ancestor_of, set_range_boundary, set_the_tag_name, wrap,
};
use crate::editing::history;
use crate::selection::caret_navigation::deep_equivalent_for_editing;
use crate::selection::core as selection_core;
use crate::stage::MainThread;

fn is_a(node: NodeRef, class: NodeClassId) -> bool {
    node.class_id().is_a(class)
}

fn is_anchor(node: NodeRef) -> bool {
    is_a(node, NodeClassId::HTMLAnchorElement)
}

/// Whether `node` is an element whose local name is one of `names`.
fn is_element_named(node: NodeRef, names: &[&str]) -> bool {
    local_name(&node).is_some_and(|name| names.iter().any(|candidate| units_equal_ascii(name, candidate)))
}

/// Whether some ancestor of `node` is an a element.
fn has_anchor_ancestor(node: NodeRef) -> bool {
    core::iter::successors(node.parent(), |ancestor| ancestor.parent()).any(is_anchor)
}

fn ascii(name: &str) -> Utf16StringUnits<'_> {
    Utf16StringUnits::Ascii(name.as_bytes())
}

fn create_html_element(main_thread: &mut MainThread<'_>, document: NodeRef, name: &ak::Utf16FlyString) -> NodeRef {
    hooks::create_element_named(main_thread, document, name, ElementCreation::HtmlNamespace)
}

fn create_br(main_thread: &mut MainThread<'_>, document: NodeRef) -> NodeRef {
    create_html_element(main_thread, document, &ak::Utf16FlyString::from_utf8("br"))
}

/// Calls collapse(`point`) on the selection of `document`, and answers false where it throws.
fn collapse(main_thread: &mut MainThread<'_>, document: NodeRef, point: BoundaryPoint) -> bool {
    selection_core::collapse_selection(main_thread, document, point)
}

/// Collapses the selection of `document` after `node`, at its parent and one plus its index.
fn collapse_after(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    if let Some(parent) = node.parent() {
        let index = index_of(main_thread, node);
        collapse(main_thread, document, (parent, index + 1));
    }
}

/// Calls insertNode(`node`) on the active range of `document`, if there is one.
fn insert_node_into_active_range(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    if let Some(range) = active_range(main_thread, document) {
        // SAFETY: The selection keeps its range alive.
        history::insert_node_into_range(main_thread, unsafe { range.as_ref() }, node);
    }
}

/// Whether the editing host of `node` is an HTML element in the plaintext-only state.
fn is_in_plaintext_only_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    editing_host(main_thread, node)
        .and_then(|host| host.html_element_prefix().map(|prefix| prefix.content_editable_state()))
        .is_some_and(|state| state == CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY)
}

fn newline() -> Utf16StringUnits<'static> {
    Utf16StringUnits::Ascii(b"\n")
}

/// https://w3c.github.io/editing/docs/execCommand/#the-insertlinebreak-command
pub(crate) fn insert_linebreak_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. Delete the selection, with strip wrappers false.
    delete_the_selection(main_thread, document, true, false, DeletionDirection::Forward);

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    // NB: We keep a reference to the range here to preserve the original boundary points even after collapse operations
    //     in steps 5 and 6. This is intentional behavior that affects where the <br> is inserted in step 8. The range
    //     stays on the stack, where the conservative scan finds it, after the selection lets go of it.
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let ((start_node, start_offset), _) = boundary_points_of(main_thread, range);
    if !is_editable_or_editing_host(main_thread, start_node) {
        return true;
    }

    // 3. If the active range's start node is an Element, and "br" is not an allowed child of it, return true.
    if start_node.is_element()
        && !is_allowed_child_of_node(main_thread, NodeOrName::Name(ascii("br")), NodeOrName::Node(start_node))
    {
        return true;
    }

    // 4. If the active range's start node is not an Element, and "br" is not an allowed child of the active range's
    //    start node's parent, return true.
    if !start_node.is_element()
        && let Some(parent) = start_node.parent()
        && !is_allowed_child_of_node(main_thread, NodeOrName::Name(ascii("br")), NodeOrName::Node(parent))
    {
        return true;
    }

    // 5. If the active range's start node is a Text node and its start offset is zero, call collapse() on the context
    //    object's selection, with first argument equal to the active range's start node's parent and second argument
    //    equal to the active range's start node's index.
    if is_text(start_node)
        && start_offset == 0
        && let Some(parent) = start_node.parent()
    {
        let index = index_of(main_thread, start_node);
        collapse(main_thread, document, (parent, index));
    }

    // 6. If the active range's start node is a Text node and its start offset is the length of its start node, call
    //    collapse() on the context object's selection, with first argument equal to the active range's start node's
    //    parent and second argument equal to one plus the active range's start node's index.
    if is_text(start_node) && start_offset == length_of(main_thread, start_node) {
        collapse_after(main_thread, document, start_node);
    }

    // AD-HOC: In preformatted white-space contexts, use newlines instead of <br> for line breaks. This matches
    //         Chrome behavior and WPT expectations. The white-space: pre, pre-wrap, pre-line, and break-spaces styles
    //         all preserve newlines, so inserting a literal newline character is more appropriate than a <br> element.
    //         However, padding line breaks (needed for empty last lines) should still be <br> because they won't
    //         appear in .textContent, making the content easier to work with programmatically.
    // INTEROP: Browsers do insert a <br> if the white-space style comes from the default style of an element such as
    //          pre.
    let resolved_white_space_collapse = resolved_keyword(main_thread, start_node, property_id::WHITE_SPACE_COLLAPSE);
    if resolved_white_space_collapse.is_some_and(|collapse| {
        matches!(
            collapse,
            keyword::PRESERVE | keyword::PRESERVE_BREAKS | keyword::BREAK_SPACES
        )
    }) && !white_space_is_from_default_style(main_thread, start_node)
    {
        if is_text(start_node) {
            history::replace_data(main_thread, start_node, start_offset as usize, 0, newline());
            collapse(main_thread, document, (start_node, start_offset + 1));
            if active_range_points(main_thread, document)
                .is_some_and(|(start, _)| start.1 == length_of(main_thread, start_node))
            {
                collapse_after(main_thread, document, start_node);
                let br = create_br(main_thread, document);
                insert_node_into_active_range(main_thread, document, br);

                // NB: Inserting the br made the selection span it. Collapse it again after the newline.
                let length = length_of(main_thread, start_node);
                collapse(main_thread, document, (start_node, length));
            }
            return true;
        }
        if is_in_plaintext_only_editing_host(main_thread, start_node) {
            let text = create_text(main_thread, document, ak::Utf16String::from_ascii(b"\n"));
            insert_node_into_active_range(main_thread, document, text);
            collapse(main_thread, document, (text, 1));
            return true;
        }

        // INTEROP: At an element boundary, insert the newline in a new Text node. If nothing follows it in its parent,
        //          also insert a <br> after it, so that the new line is visible.
        if start_node.is_element() {
            let text = create_text(main_thread, document, ak::Utf16String::from_ascii(b"\n"));
            // SAFETY: The range is on the stack, where the conservative scan finds it.
            history::insert_node_into_range(main_thread, unsafe { range.as_ref() }, text);
            collapse_after(main_thread, document, text);
            if text.next_sibling().is_none() {
                let br = create_br(main_thread, document);
                insert_node_into_active_range(main_thread, document, br);
            }
            collapse(main_thread, document, (text, 1));
            return true;
        }
    }

    // 7. Let br be the result of calling createElement("br") on the context object.
    let br = create_br(main_thread, document);

    // 8. Call insertNode(br) on the active range.
    // NB: We use range from step 2 here; see the comment there for why.
    // SAFETY: The range is on the stack, where the conservative scan finds it.
    history::insert_node_into_range(main_thread, unsafe { range.as_ref() }, br);

    // 9. Call collapse() on the context object's selection, with br's parent as the first argument and one plus br's
    //    index as the second argument.
    collapse_after(main_thread, document, br);

    // 10. If br is a collapsed line break, call createElement("br") on the context object and let extra br be the
    //     result, then call insertNode(extra br) on the active range.
    if is_collapsed_line_break(main_thread, br) {
        let extra_br = create_br(main_thread, document);
        insert_node_into_active_range(main_thread, document, extra_br);

        // INTEROP: The range insertion leaves the range spanning extra br; Chromium keeps the caret collapsed
        //          between the two line breaks.
        if let Some(parent) = extra_br.parent() {
            let index = index_of(main_thread, extra_br);
            collapse(main_thread, document, (parent, index));
        }
    }

    // 11. Return true.
    true
}

/// Whether `node` is an editable HTML element whose parent is a flex or grid container.
/// INTEROP: Browsers split a flex or grid item that is not a single-line container, such as a span, instead of the
///          flex or grid container.
fn is_flex_or_grid_item(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    if !is_html_element(node) || !is_editable(main_thread, node) {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    let parent_display = resolved_display(main_thread, parent);
    parent_display.has_value && (parent_display.is_flex_inside || parent_display.is_grid_inside)
}

fn is_li_dt_or_dd(node: NodeRef) -> bool {
    is_element_named(node, &["li", "dt", "dd"])
}

/// https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command
pub(crate) fn insert_paragraph_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. Delete the selection.
    let selection_was_collapsed = active_range_points(main_thread, document).is_none_or(|(start, end)| start == end);
    delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

    // INTEROP: Deleting the selection can set overrides to keep the formatting of the deleted content. Browsers keep
    //          that formatting in the new paragraph, so keep the overrides that add formatting when the caret moves to
    //          it, unless the new paragraph is of another kind, such as a div after a heading.
    let overrides = record_current_overrides(document);
    let mut keeps_overrides = true;
    let result = insert_paragraph_steps(main_thread, document, selection_was_collapsed, &mut keeps_overrides);
    if keeps_overrides && active_range_points(main_thread, document).is_none_or(|(start, end)| start == end) {
        restore_overrides_that_add_formatting(document, &overrides);
    }
    result
}

/// The steps of the insertParagraph command from step 2 on, which clear `keeps_overrides` where the new paragraph is of
/// another kind than the one it splits.
fn insert_paragraph_steps(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    selection_was_collapsed: bool,
    keeps_overrides: &mut bool,
) -> bool {
    let Some(mut active) = active_range(main_thread, document) else {
        return true;
    };
    let mut node = boundary_points_of(main_thread, active).0.0;

    // INTEROP: Browsers do not split the structure of a table outside of its cells. If the caret is in it, they
    //          insert the new paragraph before the table, as if the caret were before it.
    {
        let mut element_to_insert_before = None;
        let mut ancestor = Some(node);
        while selection_was_collapsed
            && let Some(current) = ancestor
            && !is_editing_host(main_thread, current)
        {
            if is_html_element(current) {
                if is_element_named(current, &["td", "th", "caption"]) {
                    break;
                }
                if is_element_named(current, &["table", "tbody", "thead", "tfoot", "tr", "colgroup", "col"]) {
                    element_to_insert_before = Some(current);
                }
            }
            ancestor = current.parent();
        }
        if let Some(element) = element_to_insert_before
            && let Some(parent) = element.parent()
            && is_editable_or_editing_host(main_thread, parent)
        {
            let index = index_of(main_thread, element);
            collapse(main_thread, document, (parent, index));
            let Some(range) = active_range(main_thread, document) else {
                return true;
            };
            active = range;
            node = parent;
        }
    }

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    if !is_editable_or_editing_host(main_thread, node) {
        return true;
    }

    // 3. Let node and offset be the active range's start node and offset.
    // NOTE: node is set in step 2
    let mut offset = boundary_points_of(main_thread, active).0.1;

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node(). Browsers remove the spaces that are not
    //     rendered before they split the line.
    if is_text(node) {
        offset = remove_collapsed_spaces_in_text_node_at(main_thread, node, offset, None);
    }

    // 4. If node is a Text node, and offset is neither 0 nor the length of node, call splitText(offset) on node.
    if is_text(node) && offset != 0 && offset != length_of(main_thread, node) {
        history::split_text(main_thread, node, offset as usize);
    }

    // 5. If node is a Text node and offset is its length, set offset to one plus the index of node, then set node to
    //    its parent.
    if is_text(node)
        && offset == length_of(main_thread, node)
        && let Some(parent) = node.parent()
    {
        offset = index_of(main_thread, node) + 1;
        node = parent;
    }

    // 6. If node is a Text or Comment node, set offset to the index of node, then set node to its parent.
    if (is_text(node) || is_a(node, NodeClassId::Comment))
        && let Some(parent) = node.parent()
    {
        offset = index_of(main_thread, node);
        node = parent;
    }

    // 7. Call collapse(node, offset) on the context object's selection.
    collapse(main_thread, document, (node, offset));
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    active = range;

    // 8. Let container equal node.
    let mut container = node;

    // 9. While container is not a single-line container, and container's parent is editable and in the same editing
    //    host as node, set container to its parent.
    // NB: See the INTEROP note at is_flex_or_grid_item().
    while !is_single_line_container(container) && !is_flex_or_grid_item(main_thread, container) {
        let Some(container_parent) = container.parent() else {
            break;
        };
        if !is_editable(main_thread, container_parent) || !is_in_same_editing_host(main_thread, node, container_parent)
        {
            break;
        }
        container = container_parent;
    }

    // 10. If container is an editable single-line container in the same editing host as node, and its local name is "p"
    //     or "div":
    if is_editable(main_thread, container)
        && is_single_line_container(container)
        && is_in_same_editing_host(main_thread, container, node)
        && is_element_named(container, &["p", "div"])
    {
        // 1. Let outer container equal container.
        let mut outer_container = container;

        // 2. While outer container is not a dd or dt or li, and outer container's parent is editable, set outer
        //    container to its parent.
        while !is_li_dt_or_dd(outer_container) {
            let Some(outer_container_parent) = outer_container.parent() else {
                break;
            };
            if !is_editable(main_thread, outer_container_parent) {
                break;
            }
            outer_container = outer_container_parent;
        }

        // 3. If outer container is a dd or dt or li, set container to outer container.
        if is_li_dt_or_dd(outer_container) {
            container = outer_container;
        }
    }

    let container_is_editable_in_same_editing_host =
        is_editable(main_thread, container) && is_in_same_editing_host(main_thread, container, node);
    let container_display = resolved_display(main_thread, container);
    let default_name = default_single_line_container_name(document);

    // INTEROP: Browsers treat a single-line container that is inline-level like a span when its parent cannot contain
    //          the default single-line container. They insert a line break in it instead of splitting it.
    if container_is_editable_in_same_editing_host
        && is_single_line_container(container)
        && container_display.has_value
        && container_display.is_inline_outside
        && let Some(parent) = container.parent()
        && !is_allowed_child_of_node(
            main_thread,
            NodeOrName::Name(default_name.as_units()),
            NodeOrName::Node(parent),
        )
    {
        return insert_linebreak_action(main_thread, document);
    }

    // INTEROP: Browsers do not create a new paragraph in an editing host that is inline-level, or that cannot contain
    //          the default single-line container, such as a span. They insert a line break instead. But they split a
    //          block-level element that is not a single-line container, such as a span with display: block.
    let mut should_split_block_level_container =
        container_is_editable_in_same_editing_host && is_flex_or_grid_item(main_thread, container);
    if !should_split_block_level_container
        && (!container_is_editable_in_same_editing_host || !is_single_line_container(container))
        && let Some(host) = editing_host(main_thread, node)
    {
        let display = resolved_display(main_thread, host);
        if (display.has_value && display.is_inline_outside)
            || !is_allowed_child_of_node(
                main_thread,
                NodeOrName::Name(default_name.as_units()),
                NodeOrName::Node(host),
            )
        {
            should_split_block_level_container = container_is_editable_in_same_editing_host
                && is_html_element(container)
                && container_display.has_value
                && container_display.is_block_outside;
            if !should_split_block_level_container {
                return insert_linebreak_action(main_thread, document);
            }
        }
    }

    // 11. If container is not editable or not in the same editing host as node or is not a single-line container:
    if !should_split_block_level_container
        && (!container_is_editable_in_same_editing_host || !is_single_line_container(container))
    {
        // 1. Let tag be the default single-line container name.
        let tag = &default_name;

        // 2. Block-extend the active range, and let new range be the result.
        let (start, end) = boundary_points_of(main_thread, active);
        let new_range = block_extend_a_range(main_thread, start, end);

        let new_container = with_rooted_nodes(main_thread, |main_thread, node_list| {
            // 3. Let node list be a list of nodes, initially empty.
            // 4. Append to node list the first node in tree order that is contained in new range and is an allowed child
            //    of "p", if any.
            for_each_contained_node(main_thread, new_range, |main_thread, node| {
                if is_allowed_child_of_node(main_thread, NodeOrName::Node(node), NodeOrName::Name(ascii("p"))) {
                    node_list.push(node);
                    return core::ops::ControlFlow::Break(());
                }
                core::ops::ControlFlow::Continue(())
            });

            // 5. If node list is empty:
            if node_list.is_empty() {
                // 1. If tag is not an allowed child of the active range's start node, return true.
                let (start, _) = boundary_points_of(main_thread, active);
                if !is_allowed_child_of_node(main_thread, NodeOrName::Name(tag.as_units()), NodeOrName::Node(start.0)) {
                    return Err(true);
                }

                // 2. Set container to the result of calling createElement(tag) on the context object.
                let container = create_html_element(main_thread, document, tag);

                // 3. Call insertNode(container) on the active range.
                // SAFETY: The range is on the stack, where the conservative scan finds it.
                history::insert_node_into_range(main_thread, unsafe { active.as_ref() }, container);

                // 4. Call createElement("br") on the context object, and append the result as the last child of
                //    container.
                let br = create_br(main_thread, document);
                history::insert_node_before(main_thread, br, container, None);

                // 5. Call collapse(container, 0) on the context object's selection.
                collapse(main_thread, document, (container, 0));

                // 6. Return true.
                return Err(true);
            }

            // 6. While the nextSibling of the last member of node list is not null and is an allowed child of "p",
            //    append it to node list.
            while let Some(next_sibling) = node_list.last().next_sibling()
                && is_allowed_child_of_node(
                    main_thread,
                    NodeOrName::Node(next_sibling),
                    NodeOrName::Name(ascii("p")),
                )
            {
                node_list.push(next_sibling);
            }

            // 7. Wrap node list, with sibling criteria returning false and new parent instructions returning the result
            //    of calling createElement(tag) on the context object. Set container to the result.
            // AD-HOC: wrap() does not always return something, but the rest of this algorithm expects it to be a valid
            //         node. Therefore, we only change the container if we successfully wrapped the node list.
            Ok(wrap(
                main_thread,
                node_list.as_slice(),
                |_, _| false,
                |main_thread| Some(create_html_element(main_thread, document, tag)),
                true,
            ))
        });
        match new_container {
            Err(result) => return result,
            Ok(Some(new_container)) => container = new_container,
            Ok(None) => {}
        }
    }

    // 12. If container's local name is "address", "listing", or "pre":
    if is_element_named(container, &["address", "listing", "pre"]) {
        // 1. Let br be the result of calling createElement("br") on the context object.
        let br = create_br(main_thread, document);

        // 2. Call insertNode(br) on the active range.
        // SAFETY: The range is on the stack, where the conservative scan finds it.
        history::insert_node_into_range(main_thread, unsafe { active.as_ref() }, br);

        // 3. Call collapse(node, offset + 1) on the context object's selection.
        collapse(main_thread, document, (node, offset + 1));

        // 4. If br is the last descendant of container, let br be the result of calling createElement("br") on the
        //    context object, then call insertNode(br) on the active range.
        let mut last_descendant = container.last_child();
        while let Some(descendant) = last_descendant
            && let Some(last_child) = descendant.last_child()
        {
            last_descendant = Some(last_child);
        }
        if last_descendant == Some(br) {
            let br = create_br(main_thread, document);
            insert_node_into_active_range(main_thread, document, br);
        }

        // 5. Return true.
        return true;
    }

    // 13. If container's local name is "li", "dt", or "dd"; and either it has no children or it has a single child and
    //     that child is a br:
    if is_li_dt_or_dd(container)
        && (container.first_child().is_none()
            || (child_count(container) == 1 && container.first_child().is_some_and(is_br)))
    {
        // 1. Split the parent of the one-node list consisting of container.
        let range = active_range(main_thread, document);
        split_the_parent_of_nodes(main_thread, range, &[container]);

        // 2. If container has no children, call createElement("br") on the context object and append the result as the
        //    last child of container.
        if container.first_child().is_none() {
            let br = create_br(main_thread, document);
            history::insert_node_before(main_thread, br, container, None);
        }

        // 3. If container is a dd or dt, and it is not an allowed child of any of its ancestors in the same editing
        //    host, set the tag name of container to the default single-line container name and let container be the
        //    result.
        if is_element_named(container, &["dd", "dt"]) {
            let allowed_child_of_any_ancestor =
                core::iter::successors(container.parent(), |ancestor| ancestor.parent()).any(|ancestor| {
                    is_allowed_child_of_node(main_thread, NodeOrName::Node(container), NodeOrName::Node(ancestor))
                        && is_in_same_editing_host(main_thread, container, ancestor)
                });
            if !allowed_child_of_any_ancestor {
                container = set_the_tag_name(main_thread, container, &default_name);
            }
        }

        // 4. Fix disallowed ancestors of container.
        fix_disallowed_ancestors_of_node(main_thread, container);

        // 5. Return true.
        return true;
    }

    split_the_paragraph(main_thread, document, active, container, keeps_overrides)
}

/// The steps of the insertParagraph command from step 14 on, which split `container` at the active range.
fn split_the_paragraph(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    active: NonNull<RangeCell>,
    container: NodeRef,
    keeps_overrides: &mut bool,
) -> bool {
    // 14. Let new line range be a new range whose start is the same as the active range's, and whose end is (container,
    //     length of container).
    // NB: The new line range is only read before the tree changes, so its boundary points are kept here.
    let (mut new_line_start, _) = boundary_points_of(main_thread, active);
    let new_line_end = (container, length_of(main_thread, container));

    with_rooted_nodes(main_thread, |main_thread, inline_ancestors_to_clone| {
        // INTEROP: Browsers keep the inline formatting of the caret in a line that the split leaves empty. They give it
        //          clones of the inline ancestors of the caret that change its formatting, with its line break inside
        //          them. They do not do this if the caret is in a link. Collect these ancestors here, before the split
        //          moves the caret.
        // NB: The ancestors are collected from the innermost out, and cloned from the outermost in.
        let mut ancestor = Some(new_line_start.0);
        while let Some(current) = ancestor
            && current != container
        {
            if is_anchor(current) {
                inline_ancestors_to_clone.truncate(0);
                break;
            }
            if is_html_element(current)
                && is_inline_node(main_thread, current)
                && element_changes_formatting(main_thread, current)
            {
                inline_ancestors_to_clone.push(current);
            }
            ancestor = current.parent();
        }

        // 15. While new line range's start offset is zero and its start node is not a prohibited paragraph child, set
        //     its start to (parent of start node, index of start node).
        // INTEROP: Keep the split boundary inside the paragraph container, so that the caret at the end of e.g. a flex
        //          or grid item does not move the new paragraph outside of it.
        while new_line_start.0 != container
            && let Some(parent) = new_line_start.0.parent()
            && new_line_start.1 == 0
            && !is_prohibited_paragraph_child(new_line_start.0)
        {
            new_line_start = (parent, index_of(main_thread, new_line_start.0));
        }

        // 16. While new line range's start offset is the length of its start node and its start node is not a
        //     prohibited paragraph child, set its start to (parent of start node, 1 + index of start node).
        while new_line_start.0 != container
            && let Some(parent) = new_line_start.0.parent()
            && new_line_start.1 == length_of(main_thread, new_line_start.0)
            && !is_prohibited_paragraph_child(new_line_start.0)
        {
            new_line_start = (parent, index_of(main_thread, new_line_start.0) + 1);
        }

        // 17. Let end of line be true if new line range contains either nothing or a single br, and false otherwise.
        let end_of_line = new_line_start == new_line_end
            || (new_line_start.0 == new_line_end.0
                && new_line_start.1 + 1 == new_line_end.1
                && child_at_index(new_line_start.0, new_line_start.1 as usize).is_some_and(is_br));

        let container_name = container
            .element_core()
            .map(|element| element.qualified_name().parts().local_name().to_fly_string());
        let new_container_name = {
            let name = container_name.clone().expect("container is an element");
            let name_is = |candidate: &str| units_equal_ascii(name.as_units(), candidate);
            // 18. If the local name of container is "h1", "h2", "h3", "h4", "h5", or "h6", and end of line is true, let
            //     new container name be the default single-line container name.
            if end_of_line && is_heading(name.as_units()) {
                default_single_line_container_name(document)
            }
            // 19. Otherwise, if the local name of container is "dt" and end of line is true, let new container name be
            //     "dd".
            else if name_is("dt") && end_of_line {
                ak::Utf16FlyString::from_utf8("dd")
            }
            // 20. Otherwise, if the local name of container is "dd" and end of line is true, let new container name be
            //     "dt".
            else if name_is("dd") && end_of_line {
                ak::Utf16FlyString::from_utf8("dt")
            }
            // 21. Otherwise, let new container name be the local name of container.
            else {
                name
            }
        };
        if Some(&new_container_name) != container_name.as_ref() {
            *keeps_overrides = false;
        }

        // 22. Let new container be the result of calling createElement(new container name) on the context object.
        let mut new_container = create_html_element(main_thread, document, &new_container_name);

        // 23. Copy all attributes of container to new container.
        copy_attributes(main_thread, container, new_container);

        // 24. If new container has an id attribute, unset it.
        let id = ak::Utf16FlyString::from_utf8("id");
        history::remove_attribute(main_thread, new_container, &id);

        // 25. Insert new container into the parent of container immediately after container.
        let container_parent = container.parent().expect("the container has a parent");
        history::insert_node_before(main_thread, new_container, container_parent, container.next_sibling());

        // 26. Let contained nodes be all nodes contained in new line range.
        // 27. Let frag be the result of calling extractContents() on new line range.
        // 28. Unset the id attribute (if any) of each Element descendant of frag that is not in contained nodes.
        // 29. Call appendChild(frag) on new container.
        //
        // AD-HOC: extractContents() would clone the partially contained ancestors on the range's start path and mutate
        //         the tree behind the editing history's back. Instead, split the start boundary in place (which is
        //         exactly what the cloning in extractContents() amounts to here, since the range's end is the end of
        //         container) and then move the nodes after the boundary directly into new container, performing every
        //         mutation through a reversible edit command. The resulting DOM is identical, and this mirrors how WebKit
        //         and Blink split paragraphs. The elements created by the boundary split take the place of the clones
        //         from step 27, so step 28's id-stripping applies to them.
        let (mut start_node, mut start_offset) = new_line_start;

        // AD-HOC: When step 11 wraps only the first node of the line, range gravity can leave the selection start
        //         outside of (just before) container, at one of its ancestors; the spec would then call
        //         extractContents() on a backwards range. INTEROP: Match Chromium for this case instead: the new
        //         paragraph becomes an empty block before the line, and the caret stays at the start of the existing
        //         content.
        if start_node != container && !is_ancestor_of(container, start_node) {
            history::insert_node_before(main_thread, new_container, container_parent, Some(container));
            let br = create_br(main_thread, document);
            history::insert_node_before(main_thread, br, new_container, None);
            collapse(main_thread, document, (container, 0));
            return true;
        }

        while start_node != container {
            let parent = start_node.parent().expect("a node below the container has a parent");
            let index = index_of(main_thread, start_node);
            if is_text(start_node) {
                // NB: Steps 15 and 16 lifted boundaries at the edges of the start node to its parent, so a remaining
                //     Text node boundary is strictly inside the node.
                history::split_text(main_thread, start_node, start_offset as usize);
            } else {
                let clone = history::clone_node(main_thread, start_node);
                // NB: The clone is not in the tree yet, so its final detached state is staging content. The recorded
                //     insertion below carries that complete state as one reversible mutation.
                if clone.is_element() {
                    history::remove_staging_attribute(main_thread, clone, &id);
                }
                history::insert_node_before(main_thread, clone, parent, start_node.next_sibling());
                with_rooted_nodes(main_thread, |main_thread, children_to_move| {
                    let mut child = child_at_index(start_node, start_offset as usize);
                    while let Some(current) = child {
                        children_to_move.push(current);
                        child = current.next_sibling();
                    }
                    for index in 0..children_to_move.len() {
                        history::insert_node_before(main_thread, children_to_move.get(index), clone, None);
                    }
                });
            }
            start_offset = index + 1;
            start_node = parent;
        }
        with_rooted_nodes(main_thread, |main_thread, nodes_to_move| {
            let mut child = child_at_index(container, start_offset as usize);
            while let Some(current) = child {
                nodes_to_move.push(current);
                child = current.next_sibling();
            }
            for index in 0..nodes_to_move.len() {
                history::insert_node_before(main_thread, nodes_to_move.get(index), new_container, None);
            }
        });

        // INTEROP: Splitting an inline-level container does not start a new line. Browsers wrap the new container, and
        //          sometimes also container, in a new div in this case. Do this for both of them.
        let display = resolved_display(main_thread, container);
        if display.has_value && display.is_inline_outside {
            for line in [container, new_container] {
                let wrapper = create_html_element(main_thread, document, &ak::Utf16FlyString::from_utf8("div"));
                if let Some(parent) = line.parent() {
                    history::insert_node_before(main_thread, wrapper, parent, Some(line));
                }
                history::insert_node_before(main_thread, line, wrapper, None);
            }
        }

        // INTEROP: Browsers keep the white-space at the edges of the two lines visible. They remove white-space that
        //          would collapse in a line which has nothing else that is visible, and rebalance the white-space at the
        //          end of container and at the start of new container. See the INTEROP note at
        //          rebalance_whitespace_in_text_node().
        for line in [container, new_container] {
            if has_visible_children(main_thread, line) {
                continue;
            }
            with_rooted_nodes(main_thread, |main_thread, collapsed_white_space| {
                let mut child = line.first_child();
                while let Some(current) = child {
                    if is_whitespace_node(main_thread, current) && is_editable(main_thread, current) {
                        collapsed_white_space.push(current);
                    }
                    child = current.next_sibling();
                }
                for index in 0..collapsed_white_space.len() {
                    history::remove_node(main_thread, collapsed_white_space.get(index));
                }
            });
        }
        let mut last_descendant = container.last_child();
        while let Some(descendant) = last_descendant
            && let Some(last_child) = descendant.last_child()
        {
            last_descendant = Some(last_child);
        }
        if let Some(text) = last_descendant.filter(|&node| is_text(node)) {
            let length = length_of(main_thread, text) as usize;
            rebalance_whitespace_in_text_node(main_thread, text, length);
        }
        let mut first_descendant = new_container.first_child();
        while let Some(descendant) = first_descendant
            && let Some(first_child) = descendant.first_child()
        {
            first_descendant = Some(first_child);
        }
        if let Some(text) = first_descendant.filter(|&node| is_text(node)) {
            rebalance_whitespace_in_text_node(main_thread, text, 0);
        }

        // 30. While container's lastChild is a prohibited paragraph child, set container to its lastChild.
        let mut container = container;
        while let Some(last_child) = container.last_child()
            && is_prohibited_paragraph_child(last_child)
        {
            container = last_child;
        }

        // 31. While new container's lastChild is a prohibited paragraph child, set new container to its lastChild.
        while let Some(last_child) = new_container.last_child()
            && is_prohibited_paragraph_child(last_child)
        {
            new_container = last_child;
        }

        // NB: See the INTEROP note at step 14 for the inline ancestors that the br is placed in.
        let append_line_break =
            |main_thread: &mut MainThread<'_>, parent: NodeRef, line_break: Option<NodeRef>| -> NodeRef {
                let mut innermost = parent;
                for index in (0..inline_ancestors_to_clone.len()).rev() {
                    let ancestor = inline_ancestors_to_clone.get(index);
                    let clone = history::clone_node(main_thread, ancestor);
                    if clone.is_element() {
                        history::remove_staging_attribute(main_thread, clone, &id);
                    }
                    history::insert_node_before(main_thread, clone, innermost, None);
                    innermost = clone;
                }
                let line_break = line_break.unwrap_or_else(|| create_br(main_thread, document));
                history::insert_node_before(main_thread, line_break, innermost, None);
                innermost
            };

        // 32. If container has no visible children, call createElement("br") on the context object, and append the
        //     result as the last child of container.
        // NB: See the INTEROP note at step 14 for the inline ancestors that the br is placed in.
        if !has_visible_children(main_thread, container) {
            append_line_break(main_thread, container, None);
        }

        // 33. If new container has no visible children, call createElement("br") on the context object, and append the
        //     result as the last child of new container.
        // NB: See the INTEROP note at step 14 for the inline ancestors that the br is placed in. If new container only
        //     contains the br that ended the line, that br is moved into them.
        let mut caret_container = new_container;
        let only_child_is_line_break = !inline_ancestors_to_clone.is_empty()
            && child_count(new_container) == 1
            && new_container.first_child().is_some_and(is_br);
        if !has_visible_children(main_thread, new_container) || (end_of_line && only_child_is_line_break) {
            let line_break = if only_child_is_line_break {
                new_container.first_child()
            } else {
                None
            };
            caret_container = append_line_break(main_thread, new_container, line_break);
        }

        // 34. Call collapse(new container, 0) on the context object's selection.
        collapse(main_thread, document, (caret_container, 0));

        // 35. Return true
        true
    })
}

/// The context in which the insertText command inserts its value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertTextContext {
    Typing,
    TextReplacement,
    OtherReplacement,
}

/// https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
pub(crate) fn insert_text_action(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    value: Utf16StringUnits<'_>,
) -> bool {
    // INTEROP: Deleting the selection collapses it before a multi-code-unit value is inserted. Every recursive
    //          insertion must retain the original replacement context so the value stays inside the same link.
    let context = match active_range_points(main_thread, document) {
        Some((start, end)) if start != end => {
            if is_text(start.0) {
                InsertTextContext::TextReplacement
            } else {
                InsertTextContext::OtherReplacement
            }
        }
        _ => InsertTextContext::Typing,
    };
    insert_text(main_thread, document, value, context)
}

/// https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
fn insert_text(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    value: Utf16StringUnits<'_>,
    context: InsertTextContext,
) -> bool {
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let (start, end) = boundary_points_of(main_thread, range);
    if is_a(start.0, NodeClassId::HTMLSelectElement)
        && is_editable(main_thread, start.0)
        && start.0 != end.0
        && !is_ancestor_of(start.0, end.0)
    {
        let select = start.0;
        // AD-HOC: The spec deletes the selection first. But a replacement starting at a select's edge starts
        //         outside the control, and an interior position can't accept text, so reject it before deleting.
        let offset = start.1;
        if offset != 0 && offset != child_count(select) {
            return true;
        }
        if let Some(parent) = select.parent() {
            let index = index_of(main_thread, select) + u32::from(offset != 0);
            set_range_boundary(main_thread, range, (parent, index), StartOrEnd::Start);
        }
    }

    // 1. Delete the selection, with strip wrappers false.
    let replaces_selection = active_range_points(main_thread, document).is_some_and(|(start, end)| start != end);
    // OPTIMIZATION: Deleting a collapsed selection does nothing. See the INTEROP note in delete_the_selection().
    if replaces_selection {
        delete_the_selection(main_thread, document, true, false, DeletionDirection::Forward);
    }
    canonicalize_collapsed_selection_for_editing(main_thread, document);

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    // NB: A control can itself be removed from an editor, but its content isn't an insertion target.
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let (start, _) = boundary_points_of(main_thread, range);
    if !is_editable_or_editing_host(main_thread, start.0)
        || !crate::dom::editability::is_in_editable_subtree(main_thread, start.0)
    {
        return true;
    }

    // 3. If value's length is greater than one:
    if value.len() > 1 {
        // 1. For each code unit el in value, take the action for the insertText command, with value equal to el.
        for index in 0..value.len() {
            let code_unit = [value.code_unit_at(index)];
            insert_text(main_thread, document, Utf16StringUnits::Utf16(&code_unit), context);
        }

        if replaces_selection {
            canonicalize_active_range_boundaries(main_thread, document);
        }

        // 2. Return true.
        return true;
    }

    // 4. If value is the empty string, return true.
    if value.is_empty() {
        return true;
    }
    let value_unit = value.code_unit_at(0);

    // 5. If value is a newline (U+000A), take the action for the insertParagraph command and return true.
    if value_unit == u16::from(b'\n') {
        // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
        // If a command preserves overrides, then before taking its action, the user agent must record current overrides.
        let overrides = record_current_overrides(document);
        insert_paragraph_action(main_thread, document);
        // After taking the action, if the active range is collapsed, it must restore states and values from the
        // recorded list.
        if !overrides.is_empty() && active_range_points(main_thread, document).is_some_and(|(start, end)| start == end)
        {
            restore_states_and_values(main_thread, document, &overrides);
        }
        return true;
    }

    // 6. Let node and offset be the active range's start node and offset.
    let (mut node, mut offset) = start;

    // AD-HOC: If node is a void element, move the position before it and find the best equivalent
    //         insertion point. For inline void elements, this traverses into previous inline siblings
    //         to find existing text nodes. For block void elements like <hr>, we stay in the parent.
    //         See: https://github.com/w3c/editing/issues/522
    // NB: The void elements are the elements whose content editing ignores.
    if editing_ignores_content(node)
        && let Some(parent) = node.parent()
    {
        let element = node;
        offset = index_of(main_thread, node);
        node = parent;
        if is_inline_node(main_thread, element) {
            (node, offset) = first_equivalent_point(main_thread, (node, offset));
        }
    }

    // 7. If node has a child whose index is offset − 1, and that child is a Text node, set node to that child, then set
    //    offset to node's length.
    if let Some(child) = offset
        .checked_sub(1)
        .and_then(|index| child_at_index(node, index as usize))
        && is_text(child)
    {
        node = child;
        offset = length_of(main_thread, node);
    }

    // 8. If node has a child whose index is offset, and that child is a Text node, set node to that child, then set
    //    offset to zero.
    if let Some(child) = child_at_index(node, offset as usize)
        && is_text(child)
    {
        node = child;
        offset = 0;
    }

    // 9. Record current overrides, and let overrides be the result.
    let mut overrides = record_current_overrides(document);

    // 10. Call collapse(node, offset) on the context object's selection.
    collapse(main_thread, document, (node, offset));

    // 11. Canonicalize whitespace at (node, offset).
    // INTEROP: Inserting a non-space character does not normalize an untouched whitespace run after the caret.
    // NB: See the INTEROP note at rebalance_whitespace_in_text_node(). When typing, browsers only rebalance the
    //     whitespace around the inserted text after inserting it. Keep using the steps below next to links, which
    //     handle the link boundaries.
    let is_next_to_link = || {
        if is_anchor(node) || has_anchor_ancestor(node) {
            return true;
        }
        let (previous, next) = if is_text(node) {
            (node.previous_sibling(), node.next_sibling())
        } else {
            (
                offset
                    .checked_sub(1)
                    .and_then(|index| child_at_index(node, index as usize)),
                child_at_index(node, offset as usize),
            )
        };
        previous.is_some_and(is_anchor) || next.is_some_and(is_anchor)
    };
    let value_is_space = value_unit == u16::from(b' ');
    let rebalances_whitespace = !replaces_selection && context == InsertTextContext::Typing && !is_next_to_link();
    let follows_or_inserts_space = !is_text(node) || value_is_space || {
        let data = node.read(main_thread).data().units();
        if offset == 0 {
            !data.is_empty() && data.code_unit_at(0) == u16::from(b' ')
        } else {
            let previous = data.code_unit_at(offset as usize - 1);
            previous == u16::from(b' ') || previous == 0x00a0
        }
    };
    if !rebalances_whitespace && follows_or_inserts_space {
        canonicalize_whitespace(
            main_thread,
            (node, offset),
            CanonicalizeWhitespaceMode::FixCollapsedSpace,
        );
    }

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node(). Browsers remove the collapsed spaces when
    //     typing a space.
    if rebalances_whitespace && is_text(node) && (value_is_space || value_unit == 0x00a0) {
        let offset = remove_collapsed_spaces_in_text_node_at(main_thread, node, offset, None);
        collapse(main_thread, document, (node, offset));
    }

    // 12. Let (node, offset) be the active range's start.
    let Some((start, _)) = active_range_points(main_thread, document) else {
        return true;
    };
    (node, offset) = start;

    // INTEROP: Blink and WebKit insert outside an inline link at its visible boundaries. Replacing a suffix
    //          selected inside a link keeps that link, while typing after backspacing its suffix does not.
    let mut ancestor = Some(node);
    while let Some(current) = ancestor
        && is_editable(main_thread, current)
    {
        ancestor = current.parent();
        if !is_anchor(current)
            || !has_attribute(main_thread, current, &ak::Utf16FlyString::from_utf8("href"))
            || is_block_node(main_thread, current)
        {
            continue;
        }
        let anchor = current;
        let position = deep_equivalent_for_editing(main_thread, document, (node, offset as usize, true));
        let first = deep_equivalent_for_editing(main_thread, document, (anchor, 0, true));
        let last = deep_equivalent_for_editing(
            main_thread,
            document,
            (anchor, length_of(main_thread, anchor) as usize, true),
        );
        let at_start = position == first;
        let at_end = position == last;
        // INTEROP: Stay inside a link when moving outside would cross its trailing line break or a block.
        if block_node_of_node(main_thread, node).is_some_and(|block| is_ancestor_of(anchor, block)) {
            break;
        }
        let end = last_equivalent_point(main_thread, (node, offset));
        if at_end
            && let Some(next) = child_at_index(end.0, end.1 as usize)
            && is_br(next)
            && is_ancestor_of(anchor, next)
        {
            break;
        }
        if (at_start && context != InsertTextContext::TextReplacement)
            || (at_end && context == InsertTextContext::Typing)
        {
            let parent = anchor.parent().expect("an editable link has a parent");
            node = parent;
            offset = index_of(main_thread, anchor) + u32::from(!at_start);
            unset_link_overrides_of(document, &mut overrides);
            if let Some(text) = child_at_index(node, offset as usize).filter(|&child| is_text(child)) {
                node = text;
                offset = 0;
            } else if let Some(text) = offset
                .checked_sub(1)
                .and_then(|index| child_at_index(node, index as usize))
                .filter(|&child| is_text(child))
            {
                node = text;
                offset = length_of(main_thread, text);
            }
            collapse(main_thread, document, (node, offset));
        }
        break;
    }

    // 13. If node is a Text node:
    if is_text(node) {
        // 1. Call insertData(offset, value) on node.
        history::replace_data(main_thread, node, offset as usize, 0, value);

        // 2. Call collapse(node, offset) on the context object's selection.
        // NB: Collapsing can run script, which can change node so that a boundary point is no longer valid. The
        //     command then fails before it edits the whitespace around a selection it did not make.
        if !collapse(main_thread, document, (node, offset)) {
            return false;
        }

        // 3. Call extend(node, offset + 1) on the context object's selection.
        if !selection_core::extend_selection(main_thread, document, (node, offset + 1)) {
            return false;
        }
    }
    // 14. Otherwise:
    else {
        // 1. If node has only one child, which is a collapsed line break, remove its child from it.
        if child_count(node) == 1
            && let Some(child) = node.first_child()
            && is_collapsed_line_break(main_thread, child)
        {
            history::remove_node(main_thread, child);
        }

        // 2. Let text be the result of calling createTextNode(value) on the context object.
        let text = create_text(main_thread, document, history::string_of_units(value));

        // 3. Call insertNode(text) on the active range.
        insert_node_into_active_range(main_thread, document, text);

        // 4. Call collapse(text, 0) on the context object's selection.
        // NB: See step 13.2.
        if !collapse(main_thread, document, (text, 0)) {
            return false;
        }

        // 5. Call extend(text, 1) on the context object's selection.
        if !selection_core::extend_selection(main_thread, document, (text, 1)) {
            return false;
        }
    }

    // 15. Restore states and values from overrides.
    restore_states_and_values(main_thread, document, &overrides);

    // NB: See the INTEROP note at rebalance_whitespace_in_text_node().
    if rebalances_whitespace {
        if let Some((start, end)) = active_range_points(main_thread, document)
            && is_text(start.0)
            && end.0 == start.0
        {
            rebalance_whitespace_in_text_node(main_thread, start.0, end.1 as usize);
            if !value_is_space && value_unit != 0x00a0 {
                rebalance_whitespace_in_text_node(main_thread, start.0, start.1 as usize);
            }
        }
    }
    // 16. Canonicalize whitespace at the active range's start, with fix collapsed space false.
    else if let Some((start, _)) = active_range_points(main_thread, document) {
        let mode = if replaces_selection {
            CanonicalizeWhitespaceMode::AfterSelectionReplacement
        } else {
            CanonicalizeWhitespaceMode::KeepCollapsedSpace
        };
        canonicalize_whitespace(main_thread, start, mode);
    }

    // 17. Canonicalize whitespace at the active range's end, with fix collapsed space false.
    if replaces_selection {
        if let Some((_, end)) = active_range_points(main_thread, document) {
            canonicalize_whitespace(main_thread, end, CanonicalizeWhitespaceMode::AfterSelectionReplacement);
        }
    } else if !rebalances_whitespace
        && value_is_space
        && let Some((_, end)) = active_range_points(main_thread, document)
    {
        canonicalize_whitespace(main_thread, end, CanonicalizeWhitespaceMode::KeepCollapsedSpace);
    }

    // 18. If value is a space character, autolink the active range's start.
    if value_is_space && let Some((start, _)) = active_range_points(main_thread, document) {
        autolink(main_thread, start);
    }

    // 19. Call collapseToEnd() on the context object's selection.
    selection_core::collapse_selection_to(main_thread, document, false);

    // 20. Return true.
    true
}

/// Canonicalizes the whitespace at the start and then at the end of the active range of `document`, as the insertText
/// command does after it replaced the selection.
fn canonicalize_active_range_boundaries(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if let Some((start, _)) = active_range_points(main_thread, document) {
        canonicalize_whitespace(
            main_thread,
            start,
            CanonicalizeWhitespaceMode::AfterSelectionReplacement,
        );
    }
    if let Some((_, end)) = active_range_points(main_thread, document) {
        canonicalize_whitespace(main_thread, end, CanonicalizeWhitespaceMode::AfterSelectionReplacement);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#autolink
#[expect(
    clippy::needless_return,
    reason = "the steps after the return are not implemented yet"
)]
fn autolink(main_thread: &mut MainThread<'_>, point: BoundaryPoint) {
    // 1. While (node, end offset)'s previous equivalent point is not null, set it to its previous equivalent point.
    let (node, _end_offset) = first_equivalent_point(main_thread, point);

    // 2. If node is not a Text node, or has an a ancestor, do nothing and abort these steps.
    if !is_text(node) || has_anchor_ancestor(node) {
        return;
    }

    // FIXME: 3. Let search be the largest substring of node's data whose end is end offset and that contains no space
    //           characters.

    // FIXME: 4. If some substring of search is an autolinkable URL:
    // FIXME:    1. While there is no substring of node's data ending at end offset that is an autolinkable URL,
    //              decrement end offset.
    // FIXME:    2. Let start offset be the start index of the longest substring of node's data that is an autolinkable
    //              URL ending at end offset.
    // FIXME:    3. Let href be the substring of node's data starting at start offset and ending at end offset.

    // FIXME: 5. Otherwise, if some substring of search is a valid e-mail address:
    // FIXME:    1. While there is no substring of node's data ending at end offset that is a valid e-mail address,
    //              decrement end offset.
    // FIXME:    2. Let start offset be the start index of the longest substring of node's data that is a valid e-mail
    //              address ending at end offset.
    // FIXME:    3. Let href be "mailto:" concatenated with the substring of node's data starting at start offset and
    //              ending at end offset.

    // 6. Otherwise, do nothing and abort these steps.
    // NB: Without the steps above, no substring is an autolinkable URL or a valid e-mail address, so steps 7 to 10, which
    //     take the action for "createLink" on the range of the link, are never reached.
}

/// What the insertHTML command inserts: the HTML a script passes, or the fragment a user paste made of the HTML it
/// sanitized.
pub(crate) enum InsertedHtml<'a> {
    Markup(&'a ak::Utf16String),
    Fragment(NodeRef),
}

/// INTEROP: In a plaintext-only editing host, browsers insert the text that HTML renders as instead of its nodes. This
///          returns that text for a parsed fragment. Content that is not rendered by default, such as scripts and the
///          head, is left out. Block-level elements and br elements separate lines, and white-space collapses outside
///          of preformatted elements.
fn plain_text_of_fragment(main_thread: &MainThread<'_>, fragment: NodeRef) -> Vec<u16> {
    let mut builder: Vec<u16> = Vec::new();
    let mut at_line_start = true;
    let mut pending_space = false;
    let mut pending_line_break = false;

    let flush_line_break =
        |builder: &mut Vec<u16>, at_line_start: &mut bool, pending_space: &mut bool, pending_line_break: &mut bool| {
            if *pending_line_break && !builder.is_empty() {
                builder.push(u16::from(b'\n'));
                *at_line_start = true;
                *pending_space = false;
            }
            *pending_line_break = false;
        };

    // NB: This walks the tree with a stack instead of recursion, since script can insert deeply nested HTML. The
    //     fragment holds every node on the stack, and nothing changes the tree during the walk.
    struct PendingNode {
        node: NodeRef,
        preserves_white_space: bool,
        is_block_end: bool,
    }
    let mut pending_nodes = vec![PendingNode {
        node: fragment,
        preserves_white_space: false,
        is_block_end: false,
    }];
    while let Some(PendingNode {
        node,
        mut preserves_white_space,
        is_block_end,
    }) = pending_nodes.pop()
    {
        if is_block_end {
            pending_line_break = true;
            continue;
        }

        if is_text(node) {
            let data = node.read(main_thread).data().units();
            for index in 0..data.len() {
                let code_unit = data.code_unit_at(index);
                let is_white_space = matches!(code_unit, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C);
                if !preserves_white_space && is_white_space {
                    pending_space = !at_line_start;
                    continue;
                }
                flush_line_break(
                    &mut builder,
                    &mut at_line_start,
                    &mut pending_space,
                    &mut pending_line_break,
                );
                if pending_space {
                    builder.push(u16::from(b' '));
                    pending_space = false;
                }
                builder.push(code_unit);
                at_line_start = code_unit == u16::from(b'\n');
            }
            continue;
        }

        let is_element = node.is_element();
        if is_element {
            if is_element_named(
                node,
                &[
                    "head", "title", "script", "style", "noscript", "noframes", "template", "meta", "link", "base",
                ],
            ) {
                continue;
            }
            if is_br(node) {
                flush_line_break(
                    &mut builder,
                    &mut at_line_start,
                    &mut pending_space,
                    &mut pending_line_break,
                );
                builder.push(u16::from(b'\n'));
                at_line_start = true;
                pending_space = false;
                continue;
            }
            preserves_white_space =
                preserves_white_space || is_element_named(node, &["pre", "listing", "xmp", "plaintext", "textarea"]);
        }

        let is_block = is_element && local_name(&node).is_some_and(is_prohibited_paragraph_child_name);
        if is_block {
            pending_line_break = true;
            pending_nodes.push(PendingNode {
                node,
                preserves_white_space,
                is_block_end: true,
            });
        }
        let mut child = node.last_child();
        while let Some(current) = child {
            pending_nodes.push(PendingNode {
                node: current,
                preserves_white_space,
                is_block_end: false,
            });
            child = current.previous_sibling();
        }
    }
    builder
}

/// https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command
pub(crate) fn insert_html(main_thread: &mut MainThread<'_>, document: NodeRef, value: InsertedHtml<'_>) -> bool {
    // 1. Set value to the result of invoking get trusted types compliant string with TrustedHTML, this's relevant
    //    global object, value, "Document execCommand", and "script".
    // NB: Document::exec_command() does this for a script's value; see the AD-HOC note there. So, the fragments below
    //     are parsed without the injection-sink check createContextualFragment() makes.

    // 2. Delete the selection.
    delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

    // 3. If the active range's start node is neither editable nor an editing host, return true.
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let (start, _) = boundary_points_of(main_thread, range);
    if !is_editable_or_editing_host(main_thread, start.0) {
        return true;
    }

    // 4. Let frag be the result of calling createContextualFragment(value) on the active range.
    // NB: A user paste passes the fragment its sanitizer inspected, which is inserted as is.
    let create_fragment = |main_thread: &mut MainThread<'_>, range| match &value {
        InsertedHtml::Markup(html) => hooks::create_contextual_fragment(main_thread, range, html),
        InsertedHtml::Fragment(fragment) => Some(*fragment),
    };

    // NB: See the INTEROP note at plain_text_of_fragment(). Insert the lines as text, separated by line breaks.
    if is_in_plaintext_only_editing_host(main_thread, start.0) {
        let Some(fragment) = create_fragment(main_thread, range) else {
            return false;
        };
        let text = plain_text_of_fragment(main_thread, fragment);
        for (index, line) in text.split(|&code_unit| code_unit == u16::from(b'\n')).enumerate() {
            if index > 0 {
                insert_linebreak_action(main_thread, document);
            }
            if !line.is_empty() {
                insert_text(
                    main_thread,
                    document,
                    Utf16StringUnits::Utf16(line),
                    InsertTextContext::Typing,
                );
            }
        }
        return true;
    }

    // INTEROP: Blink and WebKit route both inline and block rich paste through their selection-replacement command.
    //          Keeping fragment parsing, inserted-range tracking, and completion in that command prevents the two
    //          structural cases from acquiring different whitespace and caret behavior.
    // INTEROP: Chromium preserves a collapsible space immediately before pasted inline content by converting it to a
    //          non-breaking space, just as it does when inserting text at the same boundary.
    canonicalize_whitespace(main_thread, start, CanonicalizeWhitespaceMode::FixCollapsedSpace);
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let Some(fragment) = create_fragment(main_thread, range) else {
        return false;
    };
    crate::editing::replacement::replace_selection_with_fragment(main_thread, document, fragment);
    true
}
