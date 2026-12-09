/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The assorted common algorithms of the editing specification: what kind of node a node is to the editing commands,
//! and whether it is visible.
//! https://w3c.github.io/editing/docs/execCommand/#assorted-common-algorithms

use ak::Utf16StringUnits;

use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::dom::editability;
use crate::dom::hooks::{self, ResolvedDisplay};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

pub(crate) fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

pub(crate) fn is_br(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLBRElement)
}

fn is_img(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLImageElement)
}

fn is_li(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLLIElement)
}

fn is_html_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
}

pub(crate) fn child_at_index(node: NodeRef, index: usize) -> Option<NodeRef> {
    core::iter::successors(node.first_child(), |child| child.next_sibling()).nth(index)
}

/// The node after `node` in tree order, within the inclusive descendants of `stay_within` where one is given.
pub(crate) fn next_in_pre_order(node: NodeRef, stay_within: Option<NodeRef>) -> Option<NodeRef> {
    if let Some(first_child) = node.first_child() {
        return Some(first_child);
    }
    let mut current = node;
    loop {
        if Some(current) == stay_within {
            return None;
        }
        if let Some(next_sibling) = current.next_sibling() {
            return Some(next_sibling);
        }
        current = current.parent()?;
    }
}

/// The node before `node` in tree order.
pub(crate) fn previous_in_pre_order(node: NodeRef) -> Option<NodeRef> {
    let Some(mut current) = node.previous_sibling() else {
        return node.parent();
    };
    while let Some(last_child) = current.last_child() {
        current = last_child;
    }
    Some(current)
}

/// Whether `node` is a descendant of `ancestor`.
fn is_descendant_of(node: NodeRef, ancestor: NodeRef) -> bool {
    core::iter::successors(node.parent(), |parent| parent.parent()).any(|parent| parent == ancestor)
}

/// Whether `ancestor` is an inclusive ancestor of `node`.
fn is_inclusive_ancestor_of(ancestor: NodeRef, node: NodeRef) -> bool {
    node == ancestor || is_descendant_of(node, ancestor)
}

/// The local name of `node`, if it is an element.
fn local_name(node: &NodeRef) -> Option<Utf16StringUnits<'_>> {
    node.element_core()
        .map(|element| element.qualified_name().parts().local_name().units())
}

fn is_one_of(name: Utf16StringUnits<'_>, names: &[&str]) -> bool {
    names.iter().any(|candidate| units_equal_ascii(name, candidate))
}

/// Whether `node` is an HTML element whose local name is one of `names`.
fn is_html_element_named(node: NodeRef, names: &[&str]) -> bool {
    is_html_element(node) && local_name(&node).is_some_and(|name| is_one_of(name, names))
}

/// Whether the data of the Text node `text` consists solely of code units for which `predicate` holds.
fn data_consists_of(main_thread: &MainThread<'_>, text: NodeRef, predicate: impl Fn(u16) -> bool) -> bool {
    let units = text.read(main_thread).data().units();
    (0..units.len()).all(|index| predicate(units.code_unit_at(index)))
}

fn is_ascii_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// The nearest inclusive ancestor of `node` that is an Element.
fn nearest_inclusive_ancestor_element(node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(Some(node), |ancestor| ancestor.parent()).find(|ancestor| ancestor.is_element())
}

/// The resolved value of the 'display' of the nearest inclusive ancestor of `node` that is an Element.
pub(crate) fn resolved_display(main_thread: &mut MainThread<'_>, node: NodeRef) -> ResolvedDisplay {
    match nearest_inclusive_ancestor_element(node) {
        Some(element) => hooks::resolved_display(main_thread, element),
        None => ResolvedDisplay::default(),
    }
}

/// The keyword that is the resolved value of the property numbered `property` of the nearest inclusive ancestor of
/// `node` that is an Element, if that value is a keyword.
pub(crate) fn resolved_keyword(main_thread: &mut MainThread<'_>, node: NodeRef, property: u16) -> Option<u16> {
    let element = nearest_inclusive_ancestor_element(node)?;
    hooks::resolved_keyword(main_thread, element, property)
}

/// Whether a resolved display qualifies an Element as a block node; see is_block_node() below.
pub(crate) fn is_block_display(display: ResolvedDisplay) -> bool {
    if !display.has_value {
        return true;
    }
    !(display.is_inline_outside && (display.is_flow_inside || display.is_flow_root_inside || display.is_table_inside))
        && !display.is_none
}

/// https://w3c.github.io/editing/docs/execCommand/#block-node
pub(crate) fn is_block_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // A block node is either an Element whose "display" property does not have resolved value
    // "inline" or "inline-block" or "inline-table" or "none", or a document, or a DocumentFragment.
    if matches!(
        node.node_type(),
        NodeType::DOCUMENT_NODE | NodeType::DOCUMENT_FRAGMENT_NODE
    ) {
        return true;
    }

    if !node.is_element() {
        return false;
    }

    is_block_display(resolved_display(main_thread, node))
}

/// https://w3c.github.io/editing/docs/execCommand/#inline-node
pub(crate) fn is_inline_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // An inline node is a node that is not a block node.
    !is_block_node(main_thread, node)
}

/// https://w3c.github.io/editing/docs/execCommand/#block-node-of
pub(crate) fn block_node_of_node(main_thread: &mut MainThread<'_>, input_node: NodeRef) -> Option<NodeRef> {
    // 1. While node is an inline node, set node to its parent.
    let mut node = Some(input_node);
    while let Some(current) = node
        && is_inline_node(main_thread, current)
    {
        node = current.parent();
    }

    // 2. Return node.
    node
}

pub(crate) fn editing_ignores_content(node: NodeRef) -> bool {
    // INTEROP: Blink and WebKit distinguish nodes whose descendants participate in editing from atomic content by
    //          querying the DOM node, not its renderer. In Ladybird, HTML void elements are the nodes which cannot
    //          contain an editing boundary. Keeping this independent of layout also makes it safe during mutation.
    local_name(&node).is_some_and(|name| {
        is_one_of(
            name,
            &[
                "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
                "wbr",
            ],
        )
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#whitespace-node
pub(crate) fn is_whitespace_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // NOTE: All constraints below check that node is a Text node
    if !is_text(node) {
        return false;
    }

    // A whitespace node is either a Text node whose data is the empty string;
    if node.read(main_thread).data().units().is_empty() {
        return true;
    }

    // NOTE: All constraints below require a parent Element with a resolved value for "white-space-collapse"
    let Some(parent) = node.parent().filter(|parent| parent.is_element()) else {
        return false;
    };
    let Some(white_space_collapse) = resolved_keyword(main_thread, parent, property_id::WHITE_SPACE_COLLAPSE) else {
        return false;
    };

    // or a Text node whose data consists only of one or more tabs (0x0009), line feeds (0x000A),
    // carriage returns (0x000D), and/or spaces (0x0020), and whose parent is an Element whose
    // resolved value for "white-space" is "normal" or "nowrap";
    // AD-HOC: We use the equivalent "white-space-collapse" longhand property instead of "white-space" shorthand
    if white_space_collapse == keyword::COLLAPSE
        && data_consists_of(main_thread, node, |code_unit| {
            matches!(code_unit, 0x09 | 0x0A | 0x0D | 0x20)
        })
    {
        return true;
    }

    // or a Text node whose data consists only of one or more tabs (0x0009), carriage returns
    // (0x000D), and/or spaces (0x0020), and whose parent is an Element whose resolved value for
    // "white-space" is "pre-line".
    // AD-HOC: We use the equivalent "white-space-collapse" longhand property instead of "white-space" shorthand
    white_space_collapse == keyword::PRESERVE_BREAKS
        && data_consists_of(main_thread, node, |code_unit| matches!(code_unit, 0x09 | 0x0D | 0x20))
}

/// https://w3c.github.io/editing/docs/execCommand/#collapsed-whitespace-node
pub(crate) fn is_collapsed_whitespace_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // 1. If node is not a whitespace node, return false.
    if !is_whitespace_node(main_thread, node) {
        return false;
    }

    // 2. If node's data is the empty string, return true.
    if node.read(main_thread).data().units().is_empty() {
        return true;
    }

    // 3. Let ancestor be node's parent.
    // 4. If ancestor is null, return true.
    let Some(mut ancestor) = node.parent() else {
        return true;
    };

    // 5. If the "display" property of some ancestor of node has resolved value "none", return true.
    let mut some_ancestor = node.parent();
    while let Some(current) = some_ancestor {
        let display = resolved_display(main_thread, current);
        if display.has_value && display.is_none {
            return true;
        }
        some_ancestor = current.parent();
    }

    // 6. While ancestor is not a block node and its parent is not null, set ancestor to its parent.
    while !is_block_node(main_thread, ancestor)
        && let Some(parent) = ancestor.parent()
    {
        ancestor = parent;
    }

    // 7. Let reference be node.
    let mut reference = node;

    // 8. While reference is a descendant of ancestor:
    while is_descendant_of(reference, ancestor) {
        // 1. Let reference be the node before it in tree order.
        reference = previous_in_pre_order(reference).expect("a descendant has a node before it");

        // 2. If reference is a block node or a br, return true.
        if is_block_node(main_thread, reference) || is_br(reference) {
            return true;
        }

        // 3. If reference is a Text node that is not a whitespace node, or is an img, break from
        //    this loop.
        if (is_text(reference) && !is_whitespace_node(main_thread, reference)) || is_img(reference) {
            break;
        }
    }

    // 9. Let reference be node.
    let mut reference = node;

    // 10. While reference is a descendant of ancestor:
    while is_descendant_of(reference, ancestor) {
        // 1. Let reference be the node after it in tree order, or null if there is no such node.
        // NOTE: Both steps below and the loop condition require a reference, so break if it's null.
        let Some(next) = next_in_pre_order(reference, None) else {
            break;
        };
        reference = next;

        // 2. If reference is a block node or a br, return true.
        if is_block_node(main_thread, reference) || is_br(reference) {
            return true;
        }

        // 3. If reference is a Text node that is not a whitespace node, or is an img, break from
        //    this loop.
        if (is_text(reference) && !is_whitespace_node(main_thread, reference)) || is_img(reference) {
            break;
        }
    }

    // 11. Return false.
    false
}

/// https://w3c.github.io/editing/docs/execCommand/#extraneous-line-break
pub(crate) fn is_extraneous_line_break(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // An extraneous line break is a br
    if !is_br(node) {
        return false;
    }

    // ...except that a br that is the sole child of an li is not extraneous.
    let parent = node.parent();
    if let Some(parent) = parent
        && is_li(parent)
        && parent.first_child().is_some_and(|child| child.next_sibling().is_none())
    {
        return false;
    }

    // ...that has no visual effect, in that removing it from the DOM would not change layout,

    // AD-HOC: If node's parent is a block node, and node either has no next sibling or its next sibling is a block
    //         node, and its previous sibling is a visible inline node but not a <br>, node is extraneous.
    if let Some(parent) = parent
        && is_block_node(main_thread, parent)
        && let Some(previous_sibling) = node.previous_sibling()
        && node
            .next_sibling()
            .is_none_or(|next_sibling| is_block_node(main_thread, next_sibling))
        && is_visible_node(main_thread, previous_sibling)
        && is_inline_node(main_thread, previous_sibling)
        && !is_br(previous_sibling)
    {
        return true;
    }

    // FIXME: implement more cases that would cause removing a <br> not to have any effect on the layout.

    false
}

/// https://w3c.github.io/editing/docs/execCommand/#visible
pub(crate) fn is_visible_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // excluding any node with an inclusive ancestor Element whose "display" property has resolved
    // value "none".
    // NB: Only Elements have a display of their own; on any other node, resolved_display() answers
    //     with the nearest inclusive ancestor Element's display. So, walking the ancestor Elements
    //     covers every node in between. The display of node itself also feeds the block-node check
    //     below. So, it's resolved once here — rather than a second time there.
    let mut node_display = ResolvedDisplay::default();
    let mut ancestor = Some(node);
    while let Some(current) = ancestor {
        ancestor = current.parent();
        if !current.is_element() {
            continue;
        }
        let display = hooks::resolved_display(main_thread, current);
        if current == node {
            node_display = display;
        }
        if display.has_value && display.is_none {
            return false;
        }
    }

    // Something is visible if it is a node that either is a block node,
    let is_block = if node.is_element() {
        is_block_display(node_display)
    } else {
        is_block_node(main_thread, node)
    };
    if is_block {
        return true;
    }

    // or a Text node that is not a collapsed whitespace node,
    if is_text(node) && !is_collapsed_whitespace_node(main_thread, node) {
        return true;
    }

    // or an img,
    if is_img(node) {
        return true;
    }

    // or a br that is not an extraneous line break,
    if is_br(node) && !is_extraneous_line_break(main_thread, node) {
        return true;
    }

    // or any node with a visible descendant;
    // NOTE: We call into is_visible_node() recursively, so check children instead of descendants.
    has_visible_children(main_thread, node)
}

/// https://w3c.github.io/editing/docs/execCommand/#invisible
pub(crate) fn is_invisible_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // Something is invisible if it is a node that is not visible.
    !is_visible_node(main_thread, node)
}

pub(crate) fn has_visible_children(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    let mut child = node.first_child();
    while let Some(current) = child {
        if is_visible_node(main_thread, current) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

/// https://w3c.github.io/editing/docs/execCommand/#collapsed-line-break
pub(crate) fn is_collapsed_line_break(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // A collapsed line break is a br
    if !is_br(node) {
        return false;
    }

    // that begins a line box which has nothing else in it, and therefore has zero height.
    // AD-HOC: We check this on the DOM level by seeing if the next node is neither a non-empty text node nor a <br>.
    //         The line box can continue after the end of the inline ancestors of the br, so look at the nodes that
    //         follow it in tree order within its block.
    //         The line box ends at the end of an inline editing host.
    let mut block = block_node_of_node(main_thread, node);
    if let Some(editing_host) = editability::editing_host(main_thread, node)
        && block.is_none_or(|block| is_inclusive_ancestor_of(block, editing_host))
    {
        block = Some(editing_host);
    }
    let mut following = next_in_pre_order(node, block);
    while let Some(current) = following {
        following = next_in_pre_order(current, block);
        if is_text(current) {
            if is_whitespace_node(main_thread, current) {
                continue;
            }
            return false;
        }
        if !current.is_element() {
            continue;
        }
        if !is_inline_node(main_thread, current) {
            return true;
        }
        if editing_ignores_content(current) {
            return false;
        }
    }
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#collapsed-block-prop
pub(crate) fn is_collapsed_block_prop(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // A collapsed block prop is either a collapsed line break that is not an extraneous line break,
    if is_collapsed_line_break(main_thread, node) && !is_extraneous_line_break(main_thread, node) {
        return true;
    }

    // or an Element that is an inline node
    if !node.is_element() || !is_inline_node(main_thread, node) {
        return false;
    }

    // and whose children are all either invisible or collapsed block props
    let mut has_collapsed_block_prop = false;
    let mut child = node.first_child();
    while let Some(current) = child {
        let child_is_collapsed_block_prop = is_collapsed_block_prop(main_thread, current);
        if !is_invisible_node(main_thread, current) && !child_is_collapsed_block_prop {
            return false;
        }
        has_collapsed_block_prop |= child_is_collapsed_block_prop;
        child = current.next_sibling();
    }

    // and that has at least one child that is a collapsed block prop.
    has_collapsed_block_prop
}

/// https://w3c.github.io/editing/docs/execCommand/#block-start-point
pub(crate) fn is_block_start_point(main_thread: &mut MainThread<'_>, node: NodeRef, offset: u32) -> bool {
    // A boundary point (node, offset) is a block start point if either node's parent is null and offset is zero;
    if node.parent().is_none() && offset == 0 {
        return true;
    }

    // or node has a child with index offset − 1, and that child is either a visible block node or a visible br.
    // AD-HOC: Test block-ness first, as in is_block_end_point().
    let Some(offset_minus_one_child) = offset
        .checked_sub(1)
        .and_then(|index| child_at_index(node, index as usize))
    else {
        return false;
    };
    (is_block_node(main_thread, offset_minus_one_child) || is_br(offset_minus_one_child))
        && is_visible_node(main_thread, offset_minus_one_child)
}

/// https://w3c.github.io/editing/docs/execCommand/#block-end-point
pub(crate) fn is_block_end_point(main_thread: &mut MainThread<'_>, node: NodeRef, offset: u32) -> bool {
    // A boundary point (node, offset) is a block end point if either node's parent is null and offset is node's length;
    if node.parent().is_none() && offset as usize == node.read(main_thread).length() {
        return true;
    }

    // or node has a child with index offset, and that child is a visible block node.
    // AD-HOC: Test block-ness first. Both conditions are side-effect free, and is_visible_node() resolves style for
    //         every inclusive ancestor, while is_block_node() rejects a non-Element outright.
    child_at_index(node, offset as usize)
        .is_some_and(|child| is_block_node(main_thread, child) && is_visible_node(main_thread, child))
}

/// https://w3c.github.io/editing/docs/execCommand/#block-boundary-point
pub(crate) fn is_block_boundary_point(main_thread: &mut MainThread<'_>, node: NodeRef, offset: u32) -> bool {
    // A boundary point is a block boundary point if it is either a block start point or a block end point.
    is_block_start_point(main_thread, node, offset) || is_block_end_point(main_thread, node, offset)
}

/// https://w3c.github.io/editing/docs/execCommand/#formattable-node
pub(crate) fn is_formattable_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // A formattable node is an editable visible node that is either a Text node, an img, or a br.
    editability::is_editable(main_thread, node)
        && is_visible_node(main_thread, node)
        && (is_text(node) || is_img(node) || is_br(node))
}

/// https://w3c.github.io/editing/docs/execCommand/#in-the-same-editing-host
pub(crate) fn is_in_same_editing_host(main_thread: &MainThread<'_>, node_a: NodeRef, node_b: NodeRef) -> bool {
    // Two nodes are in the same editing host if the editing host of the first is non-null and the
    // same as the editing host of the second.
    let editing_host_a = editability::editing_host(main_thread, node_a);
    editing_host_a.is_some() && editing_host_a == editability::editing_host(main_thread, node_b)
}

const HEADING_NAMES: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

pub(crate) fn is_heading(local_name: Utf16StringUnits<'_>) -> bool {
    is_one_of(local_name, HEADING_NAMES)
}

/// https://w3c.github.io/editing/docs/execCommand/#name-of-an-element-with-inline-contents
pub(crate) fn is_name_of_an_element_with_inline_contents(local_name: Utf16StringUnits<'_>) -> bool {
    // A name of an element with inline contents is "a", "abbr", "b", "bdi", "bdo", "cite", "code", "dfn", "em", "h1",
    // "h2", "h3", "h4", "h5", "h6", "i", "kbd", "mark", "p", "pre", "q", "rp", "rt", "ruby", "s", "samp", "small",
    // "span", "strong", "sub", "sup", "u", "var", "acronym", "listing", "strike", "xmp", "big", "blink", "font",
    // "marquee", "nobr", or "tt".
    is_one_of(
        local_name,
        &[
            "a", "abbr", "b", "bdi", "bdo", "cite", "code", "dfn", "em", "h1", "h2", "h3", "h4", "h5", "h6", "i",
            "kbd", "mark", "p", "pre", "q", "rp", "rt", "ruby", "s", "samp", "small", "span", "strong", "sub", "sup",
            "u", "var", "acronym", "listing", "strike", "xmp", "big", "blink", "font", "marquee", "nobr", "tt",
        ],
    )
}

/// https://w3c.github.io/editing/docs/execCommand/#element-with-inline-contents
pub(crate) fn is_element_with_inline_contents(node: NodeRef) -> bool {
    // An element with inline contents is an HTML element whose local name is a name of an element with inline contents.
    is_html_element(node) && local_name(&node).is_some_and(is_name_of_an_element_with_inline_contents)
}

/// https://w3c.github.io/editing/docs/execCommand/#prohibited-paragraph-child-name
pub(crate) fn is_prohibited_paragraph_child_name(local_name: Utf16StringUnits<'_>) -> bool {
    // A prohibited paragraph child name is "address", "article", "aside", "blockquote", "caption", "center", "col",
    // "colgroup", "dd", "details", "dir", "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form",
    // "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "li", "listing", "menu", "nav", "ol", "p",
    // "plaintext", "pre", "section", "summary", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul", or "xmp".
    is_one_of(
        local_name,
        &[
            "address",
            "article",
            "aside",
            "blockquote",
            "caption",
            "center",
            "col",
            "colgroup",
            "dd",
            "details",
            "dir",
            "div",
            "dl",
            "dt",
            "fieldset",
            "figcaption",
            "figure",
            "footer",
            "form",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "header",
            "hgroup",
            "hr",
            "li",
            "listing",
            "menu",
            "nav",
            "ol",
            "p",
            "plaintext",
            "pre",
            "section",
            "summary",
            "table",
            "tbody",
            "td",
            "tfoot",
            "th",
            "thead",
            "tr",
            "ul",
            "xmp",
        ],
    )
}

/// https://w3c.github.io/editing/docs/execCommand/#prohibited-paragraph-child
pub(crate) fn is_prohibited_paragraph_child(node: NodeRef) -> bool {
    // A prohibited paragraph child is an HTML element whose local name is a prohibited paragraph child name.
    is_html_element(node) && local_name(&node).is_some_and(is_prohibited_paragraph_child_name)
}

/// https://w3c.github.io/editing/docs/execCommand/#non-list-single-line-container
pub(crate) fn is_non_list_single_line_container(node: NodeRef) -> bool {
    // A non-list single-line container is an HTML element with local name "address", "div", "h1", "h2", "h3", "h4",
    // "h5", "h6", "listing", "p", "pre", or "xmp".
    is_html_element_named(
        node,
        &[
            "address", "div", "h1", "h2", "h3", "h4", "h5", "h6", "listing", "p", "pre", "xmp",
        ],
    )
}

/// https://w3c.github.io/editing/docs/execCommand/#single-line-container
pub(crate) fn is_single_line_container(node: NodeRef) -> bool {
    // A single-line container is either a non-list single-line container, or an HTML element with local name "li",
    // "dt", or "dd".
    is_non_list_single_line_container(node) || is_html_element_named(node, &["li", "dt", "dd"])
}

/// https://w3c.github.io/editing/docs/execCommand/#formattable-block-name
pub(crate) fn is_formattable_block_name(local_name: Utf16StringUnits<'_>) -> bool {
    // A formattable block name is "address", "dd", "div", "dt", "h1", "h2", "h3", "h4", "h5", "h6", "p", or "pre".
    if is_one_of(
        local_name,
        &[
            "address", "dd", "div", "dt", "h1", "h2", "h3", "h4", "h5", "h6", "p", "pre",
        ],
    ) {
        return true;
    }

    // INTEROP: Browsers also support the formatBlock command with these sectioning and grouping elements.
    is_additional_formattable_block_name(local_name)
}

pub(crate) fn is_additional_formattable_block_name(local_name: Utf16StringUnits<'_>) -> bool {
    is_one_of(
        local_name,
        &[
            "article",
            "aside",
            "blockquote",
            "footer",
            "header",
            "hgroup",
            "main",
            "nav",
            "section",
        ],
    )
}

/// https://w3c.github.io/editing/docs/execCommand/#removeformat-candidate
pub(crate) fn is_remove_format_candidate(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // A removeFormat candidate is an editable HTML element with local name "abbr", "acronym", "b", "bdi", "bdo", "big",
    // "blink", "cite", "code", "dfn", "em", "font", "i", "ins", "kbd", "mark", "nobr", "q", "s", "samp", "small",
    // "span", "strike", "strong", "sub", "sup", "tt", "u", or "var".
    editability::is_editable(main_thread, node)
        && is_html_element_named(
            node,
            &[
                "abbr", "acronym", "b", "bdi", "bdo", "big", "blink", "cite", "code", "dfn", "em", "font", "i", "ins",
                "kbd", "mark", "nobr", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u",
                "var",
            ],
        )
}

/// https://w3c.github.io/editing/docs/execCommand/#modifiable-element
pub(crate) fn is_modifiable_element(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NOTE: All conditions below expect an HTML element.
    if !is_html_element(node) {
        return false;
    }
    let element = node
        .read(main_thread)
        .as_element()
        .expect("an HTML element is an element");

    // A modifiable element is a b, em, i, s, span, strike, strong, sub, sup, or u element with no attributes except
    // possibly style;
    let has_no_attributes_except = |exclusions: &[&str]| {
        element
            .attributes()
            .iter()
            .all(|attribute| is_one_of(attribute.name().parts().local_name().units(), exclusions))
    };
    let name = element.local_name().units();
    if is_one_of(
        name,
        &["b", "em", "i", "s", "span", "strike", "strong", "sub", "sup", "u"],
    ) {
        return has_no_attributes_except(&["style"]);
    }

    // or a font element with no attributes except possibly style, color, face, and/or size;
    if node.class_id().is_a(NodeClassId::HTMLFontElement) {
        return has_no_attributes_except(&["style", "color", "face", "size"]);
    }

    // or an a element with no attributes except possibly style and/or href.
    node.class_id().is_a(NodeClassId::HTMLAnchorElement) && has_no_attributes_except(&["style", "href"])
}

/// A child or a parent that is_allowed_child_of_node() is asked about: a node, or the local name of an element.
#[derive(Clone, Copy)]
pub(crate) enum NodeOrName<'a> {
    Node(NodeRef),
    Name(Utf16StringUnits<'a>),
}

/// Whether some inclusive ancestor of `node` is one for which `predicate` holds.
fn has_inclusive_ancestor(node: NodeRef, predicate: impl Fn(NodeRef) -> bool) -> bool {
    core::iter::successors(Some(node), |ancestor| ancestor.parent()).any(predicate)
}

/// https://w3c.github.io/editing/docs/execCommand/#allowed-child
pub(crate) fn is_allowed_child_of_node(
    main_thread: &MainThread<'_>,
    child: NodeOrName<'_>,
    parent: NodeOrName<'_>,
) -> bool {
    let child_node = match child {
        NodeOrName::Node(node) => Some(node),
        NodeOrName::Name(_) => None,
    };
    let parent_node = match parent {
        NodeOrName::Node(node) => Some(node),
        NodeOrName::Name(_) => None,
    };
    let child_is_text = child_node.is_some_and(is_text);

    let parent_element_name = match parent {
        NodeOrName::Name(name) => Some(name),
        NodeOrName::Node(_) => parent_node.as_ref().and_then(local_name),
    };
    if let Some(parent_local_name) = parent_element_name {
        // 1. If parent is "colgroup", "table", "tbody", "tfoot", "thead", "tr", or an HTML element with local name equal to
        //    one of those, and child is a Text node whose data does not consist solely of space characters, return false.
        let parent_is_table_like = is_one_of(
            parent_local_name,
            &["colgroup", "table", "tbody", "tfoot", "thead", "tr"],
        );
        if parent_is_table_like
            && let Some(child_node) = child_node
            && child_is_text
            && !data_consists_of(main_thread, child_node, is_ascii_whitespace)
        {
            return false;
        }

        // 2. If parent is "script", "style", "plaintext", or "xmp", or an HTML element with local name equal to one of
        //    those, and child is not a Text node, return false.
        if !child_is_text && is_one_of(parent_local_name, &["script", "style", "plaintext", "xmp"]) {
            return false;
        }
    }

    // 3. If child is a document, DocumentFragment, or DocumentType, return false.
    if child_node.is_some_and(|child_node| {
        matches!(
            child_node.node_type(),
            NodeType::DOCUMENT_NODE | NodeType::DOCUMENT_FRAGMENT_NODE | NodeType::DOCUMENT_TYPE_NODE
        )
    }) {
        return false;
    }

    // 4. If child is an HTML element, set child to the local name of child.
    let child_local_name = match child {
        NodeOrName::Name(name) => name,
        NodeOrName::Node(_) => {
            let Some(child_node) = child_node.as_ref().filter(|child_node| is_html_element(**child_node)) else {
                // 5. If child is not a string, return true.
                return true;
            };
            local_name(child_node).expect("an HTML element has a local name")
        }
    };

    // 6. If parent is an HTML element:
    let mut parent_local_name = match parent {
        NodeOrName::Name(name) => Some(name),
        NodeOrName::Node(_) => None,
    };
    if let Some(parent_html_element) = parent_node
        .as_ref()
        .filter(|parent_node| is_html_element(**parent_node))
    {
        // 1. If child is "a", and parent or some ancestor of parent is an a, return false.
        if units_equal_ascii(child_local_name, "a")
            && has_inclusive_ancestor(*parent_html_element, |ancestor| {
                ancestor.class_id().is_a(NodeClassId::HTMLAnchorElement)
            })
        {
            return false;
        }

        // 2. If child is a prohibited paragraph child name and parent or some ancestor of parent is an element with
        //    inline contents, return false.
        if is_prohibited_paragraph_child_name(child_local_name)
            && has_inclusive_ancestor(*parent_html_element, is_element_with_inline_contents)
        {
            return false;
        }

        // 3. If child is "h1", "h2", "h3", "h4", "h5", or "h6", and parent or some ancestor of parent is an HTML
        //    element with local name "h1", "h2", "h3", "h4", "h5", or "h6", return false.
        if is_heading(child_local_name)
            && has_inclusive_ancestor(*parent_html_element, |ancestor| {
                is_html_element_named(ancestor, HEADING_NAMES)
            })
        {
            return false;
        }

        // 4. Let parent be the local name of parent.
        parent_local_name = local_name(parent_html_element);
    } else if let Some(parent_node) = parent_node {
        // 7. If parent is an Element or DocumentFragment, return true.
        if parent_node.is_element() || parent_node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE {
            return true;
        }
    }

    // 8. If parent is not a string, return false.
    let Some(parent_local_name) = parent_local_name else {
        return false;
    };

    // 9. If parent is on the left-hand side of an entry on the following list, then return true if child is listed on
    //    the right-hand side of that entry, and false otherwise.
    let parent_is = |name: &str| units_equal_ascii(parent_local_name, name);
    let child_is = |name: &str| units_equal_ascii(child_local_name, name);
    let child_is_one_of = |names: &[&str]| is_one_of(child_local_name, names);

    // * colgroup: col
    if parent_is("colgroup") {
        return child_is("col");
    }

    // * table: caption, col, colgroup, tbody, td, tfoot, th, thead, tr
    if parent_is("table") {
        return child_is_one_of(&[
            "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr",
        ]);
    }

    // * tbody, tfoot, thead: td, th, tr
    if is_one_of(parent_local_name, &["tbody", "tfoot", "thead"]) {
        return child_is_one_of(&["td", "th", "tr"]);
    }

    // * tr: td, th
    if parent_is("tr") {
        return child_is_one_of(&["td", "th"]);
    }

    // * dl: dt, dd
    if parent_is("dl") {
        return child_is_one_of(&["dt", "dd"]);
    }

    // * dir, ol, ul: dir, li, ol, ul
    if is_one_of(parent_local_name, &["dir", "ol", "ul"]) {
        return child_is_one_of(&["dir", "li", "ol", "ul"]);
    }

    // * hgroup: h1, h2, h3, h4, h5, h6
    if parent_is("hgroup") {
        return is_heading(child_local_name);
    }

    // 10. If child is "body", "caption", "col", "colgroup", "frame", "frameset", "head", "html", "tbody", "td",
    //     "tfoot", "th", "thead", or "tr", return false.
    if child_is_one_of(&[
        "body", "caption", "col", "colgroup", "frame", "frameset", "head", "html", "tbody", "td", "tfoot", "th",
        "thead", "tr",
    ]) {
        return false;
    }

    // 11. If child is "dd" or "dt" and parent is not "dl", return false.
    if child_is_one_of(&["dd", "dt"]) && !parent_is("dl") {
        return false;
    }

    // 12. If child is "li" and parent is not "ol" or "ul", return false.
    if child_is("li") && !parent_is("ol") && !parent_is("ul") {
        return false;
    }

    // 13. If parent is on the left-hand side of an entry on the following list and child is listed on the right-hand
    //     side of that entry, return false.

    // * a: a
    if parent_is("a") && child_is("a") {
        return false;
    }

    // * dd, dt: dd, dt
    if is_one_of(parent_local_name, &["dd", "dt"]) && child_is_one_of(&["dd", "dt"]) {
        return false;
    }

    // * h1, h2, h3, h4, h5, h6: h1, h2, h3, h4, h5, h6
    if is_heading(parent_local_name) && is_heading(child_local_name) {
        return false;
    }

    // * li: li
    if parent_is("li") && child_is("li") {
        return false;
    }

    // * nobr: nobr
    if parent_is("nobr") && child_is("nobr") {
        return false;
    }

    // * All names of an element with inline contents: all prohibited paragraph child names
    if is_name_of_an_element_with_inline_contents(parent_local_name)
        && is_prohibited_paragraph_child_name(child_local_name)
    {
        return false;
    }

    // * td, th: caption, col, colgroup, tbody, td, tfoot, th, thead, tr
    if is_one_of(parent_local_name, &["td", "th"])
        && child_is_one_of(&[
            "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr",
        ])
    {
        return false;
    }

    // 14. Return true.
    true
}

// The exports below answer for the editing algorithms that are still in C++.

/// Runs `steps` with the main thread token and `node`.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread from an FFI entry point.
unsafe fn with_node<R>(node: &NodeCell, steps: impl FnOnce(&mut MainThread<'_>, NodeRef) -> R) -> R {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    steps(&mut main_thread, node)
}

/// The local name that C++ passes as the raw word of a string.
///
/// # Safety
///
/// `raw` must be the raw word of a live string.
unsafe fn name_of_raw(raw: usize) -> ak::Utf16FlyString {
    // SAFETY: Guaranteed by the caller.
    unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) }
}

/// https://w3c.github.io/editing/docs/execCommand/#block-node
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_block_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_block_node) }
}

/// https://w3c.github.io/editing/docs/execCommand/#inline-node
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_inline_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_inline_node) }
}

/// https://w3c.github.io/editing/docs/execCommand/#visible
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_visible_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_visible_node) }
}

/// https://w3c.github.io/editing/docs/execCommand/#invisible
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_invisible_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_invisible_node) }
}

/// Whether some child of `node` is visible.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_has_visible_children(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, has_visible_children) }
}

/// https://w3c.github.io/editing/docs/execCommand/#whitespace-node
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_whitespace_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_whitespace_node) }
}

/// https://w3c.github.io/editing/docs/execCommand/#extraneous-line-break
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_extraneous_line_break(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_extraneous_line_break) }
}

/// https://w3c.github.io/editing/docs/execCommand/#collapsed-line-break
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_collapsed_line_break(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_collapsed_line_break) }
}

/// https://w3c.github.io/editing/docs/execCommand/#collapsed-block-prop
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_collapsed_block_prop(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_collapsed_block_prop) }
}

/// https://w3c.github.io/editing/docs/execCommand/#formattable-node
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_formattable_node(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_formattable_node) }
}

/// https://w3c.github.io/editing/docs/execCommand/#modifiable-element
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_modifiable_element(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |main_thread, node| is_modifiable_element(main_thread, node)) }
}

/// https://w3c.github.io/editing/docs/execCommand/#removeformat-candidate
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_remove_format_candidate(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |main_thread, node| is_remove_format_candidate(main_thread, node)) }
}

/// https://w3c.github.io/editing/docs/execCommand/#prohibited-paragraph-child
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_prohibited_paragraph_child(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |_, node| is_prohibited_paragraph_child(node)) }
}

/// https://w3c.github.io/editing/docs/execCommand/#non-list-single-line-container
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_non_list_single_line_container(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |_, node| is_non_list_single_line_container(node)) }
}

/// https://w3c.github.io/editing/docs/execCommand/#single-line-container
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_single_line_container(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |_, node| is_single_line_container(node)) }
}

/// Whether `node` is atomic content, whose descendants take no part in editing.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_ignores_content(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, |_, node| editing_ignores_content(node)) }
}

/// https://w3c.github.io/editing/docs/execCommand/#block-node-of
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_block_node_of_node(node: &NodeCell) -> *mut NodeCell {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            block_node_of_node(main_thread, node).map_or(core::ptr::null_mut(), |block| {
                core::ptr::from_ref(block.cell()).cast_mut()
            })
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#in-the-same-editing-host
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_in_same_editing_host(node_a: &NodeCell, node_b: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node_a, |main_thread, node_a| {
            // SAFETY: The node is live.
            let node_b = NodeRef::from_cell(node_b, main_thread);
            is_in_same_editing_host(main_thread, node_a, node_b)
        })
    }
}

/// Whether the boundary point (`node`, `offset`) is a block start point, a block end point or a block boundary point,
/// as `which` says.
/// https://w3c.github.io/editing/docs/execCommand/#block-boundary-point
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BlockPoint {
    Start,
    End,
    Boundary,
}

/// Whether the boundary point (`node`, `offset`) is the kind of block point `which` names.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_block_point(node: &NodeCell, offset: u32, which: BlockPoint) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| match which {
            BlockPoint::Start => is_block_start_point(main_thread, node, offset),
            BlockPoint::End => is_block_end_point(main_thread, node, offset),
            BlockPoint::Boundary => is_block_boundary_point(main_thread, node, offset),
        })
    }
}

/// A question about a local name that C++ asks.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LocalNameQuestion {
    /// https://w3c.github.io/editing/docs/execCommand/#formattable-block-name
    IsFormattableBlockName,
    /// A name that browsers also take as a formattable block name.
    IsAdditionalFormattableBlockName,
    /// https://w3c.github.io/editing/docs/execCommand/#prohibited-paragraph-child-name
    IsProhibitedParagraphChildName,
    /// Whether the name is that of a heading, h1 to h6.
    IsHeading,
}

/// The answer to `question` about the local name that C++ passes as the raw word `raw_name` of a string.
///
/// # Safety
///
/// `raw_name` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_local_name_is(raw_name: usize, question: LocalNameQuestion) -> bool {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { name_of_raw(raw_name) };
    let name = name.as_units();
    match question {
        LocalNameQuestion::IsFormattableBlockName => is_formattable_block_name(name),
        LocalNameQuestion::IsAdditionalFormattableBlockName => is_additional_formattable_block_name(name),
        LocalNameQuestion::IsProhibitedParagraphChildName => is_prohibited_paragraph_child_name(name),
        LocalNameQuestion::IsHeading => is_heading(name),
    }
}

/// Whether the child, a node or else the local name that C++ passes as the raw word `child_name` of a string, is an
/// allowed child of the parent, a node or else the local name `parent_name`.
/// https://w3c.github.io/editing/docs/execCommand/#allowed-child
///
/// # Safety
///
/// Each node must be null or live, each name must be the raw word of a live string where its node is null, and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_allowed_child_of_node(
    child_node: *const NodeCell,
    child_name: usize,
    parent_node: *const NodeCell,
    parent_name: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let child_name = (child_node.is_null()).then(|| unsafe { name_of_raw(child_name) });
    // SAFETY: Guaranteed by the caller.
    let parent_name = (parent_node.is_null()).then(|| unsafe { name_of_raw(parent_name) });
    fn as_node_or_name<'a>(
        main_thread: &MainThread<'_>,
        node: *const NodeCell,
        name: Option<&'a ak::Utf16FlyString>,
    ) -> NodeOrName<'a> {
        match name {
            Some(name) => NodeOrName::Name(name.as_units()),
            // SAFETY: The node is live where it is not null.
            None => NodeOrName::Node(unsafe { NodeRef::from_cell(&*node, main_thread) }),
        }
    }
    let child = as_node_or_name(&main_thread, child_node, child_name.as_ref());
    let parent = as_node_or_name(&main_thread, parent_node, parent_name.as_ref());
    is_allowed_child_of_node(&main_thread, child, parent)
}
