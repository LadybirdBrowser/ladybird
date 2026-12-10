/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The assorted common algorithms of the editing specification: what kind of node a node is to the editing commands,
//! and whether it is visible.
//! https://w3c.github.io/editing/docs/execCommand/#assorted-common-algorithms

use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::css::css_enums::{keyword, keyword_from_ascii_case_insensitive};
use crate::css::css_pixels::{CssPixels, FIXED_POINT_DENOMINATOR};
use crate::css::declaration_block::DeclarationBlockHeader;
use crate::css::property_metadata::{longhands_for_shorthand, property_id, property_is_shorthand};
use crate::css::serialize::shorthand_value_of_longhands;
use crate::css::style_compute::{absolute_size_font_mapping, font_family_is_monospace};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::editability;
use crate::dom::hooks::{self, CreatedElementName, DIRECTIONALITY_LTR, ResolvedDisplay};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::{NodeRef, NullableNodeRef};
use crate::dom::range::{
    RangeCell, RangeException, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point,
    range_boundary_points, range_common_ancestor, range_contains_node, set_the_start_or_end,
};
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::units_equal_ascii;
use crate::editing::command_values::{
    Command, effective_command_value, is_indentation_element, is_simple_indentation_element,
    is_simple_modifiable_element, specified_command_value, standard_inline_indeterminate, standard_inline_value,
    subscript_or_superscript_indeterminate,
};
use crate::editing::history;
use crate::html::directionality::directionality;
use crate::html::presentational_hints::parse_legacy_font_size;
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

/// The resolved value of the property numbered `property` of the nearest inclusive ancestor of `node` that is an
/// Element. This allows for passing in a Text node.
pub(crate) fn resolved_value(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    property: u16,
) -> Option<RetainedStyleValueData> {
    let element = nearest_inclusive_ancestor_element(node)?;
    hooks::resolved_value(main_thread, element, property)
}

/// The value that the declarations `block` set the property numbered `property` to, and whether they do so with
/// !important, as getPropertyValue() finds it: a shorthand has a value where the block sets all of its longhands with
/// the same importance.
/// https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
pub(crate) fn declared_value(block: &DeclarationBlockHeader, property: u16) -> Option<(StyleValueArc, bool)> {
    if !property_is_shorthand(property) {
        return block
            .properties()
            .iter()
            .find(|declaration| declaration.property_id == property)
            .map(|declaration| (declaration.value.clone(), declaration.important));
    }
    let mut important = None;
    let mut longhand_values = Vec::new();
    for &longhand in longhands_for_shorthand(property) {
        let (value, longhand_important) = declared_value(block, longhand)?;
        if important.is_some_and(|important| important != longhand_important) {
            return None;
        }
        important = Some(longhand_important);
        longhand_values.push(RetainedStyleValueData::from_arc(value));
    }
    Some((shorthand_value_of_longhands(property, longhand_values)?, important?))
}

/// The value that the style attribute of `element` sets the property numbered `property` to, if it sets it.
pub(crate) fn property_in_style_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    property: u16,
) -> Option<StyleValueArc> {
    let block = hooks::inline_style_declarations(main_thread, element)?;
    declared_value(&block, property).map(|(value, _)| value)
}

/// Whether `value` is `keyword`, or a list of values that contains `keyword`.
pub(crate) fn value_contains_keyword(value: &StyleValueData, keyword: u16) -> bool {
    match value {
        StyleValueData::ValueList { values, .. } => values.as_slice().iter().any(
            |value| matches!(value.data(), StyleValueData::Keyword { keyword: candidate } if *candidate == keyword),
        ),
        StyleValueData::Keyword { keyword: candidate } => *candidate == keyword,
        _ => false,
    }
}

/// NB: This is CSS::StyleComputer::default_user_font_size(), 16px.
const DEFAULT_USER_FONT_SIZE: CssPixels = CssPixels::from_raw(16 * FIXED_POINT_DENOMINATOR);

/// The size of medium at node, which absolute-size keywords and legacy font sizes scale: 13px where node's font-family
/// is just monospace, as it is for every font size there, and the default font size otherwise.
pub(crate) fn medium_font_size_at(main_thread: &mut MainThread<'_>, node: NodeRef) -> CssPixels {
    if resolved_value(main_thread, node, property_id::FONT_FAMILY)
        .is_some_and(|font_family| font_family_is_monospace(font_family.data()))
    {
        return CssPixels::from_integer(13);
    }
    DEFAULT_USER_FONT_SIZE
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
    // OPTIMIZATION: Test the kind of node first, so that no style is resolved for nodes that cannot match.
    (is_text(node) || is_img(node) || is_br(node))
        && editability::is_editable(main_thread, node)
        && is_visible_node(main_thread, node)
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

/// A boundary point: a node and an offset into it.
pub(crate) type BoundaryPoint = (NodeRef, u32);

/// The index of `node`, as a boundary point's offset.
fn index_of(main_thread: &MainThread<'_>, node: NodeRef) -> u32 {
    u32::try_from(node.read(main_thread).index()).expect("an index fits in an unsigned long")
}

/// The length of `node`, as a boundary point's offset.
fn length_of(main_thread: &MainThread<'_>, node: NodeRef) -> u32 {
    u32::try_from(node.read(main_thread).length()).expect("a length fits in an unsigned long")
}

/// https://w3c.github.io/editing/docs/execCommand/#follows-a-line-break
pub(crate) fn follows_a_line_break(main_thread: &mut MainThread<'_>, mut node: NodeRef) -> bool {
    // 1. Let offset be zero.
    let mut offset = 0u32;

    // 2. While (node, offset) is not a block boundary point:
    while !is_block_boundary_point(main_thread, node, offset) {
        // 1. If node has a visible child with index offset minus one, return false.
        if let Some(offset_minus_one_child) = offset
            .checked_sub(1)
            .and_then(|index| child_at_index(node, index as usize))
            && is_visible_node(main_thread, offset_minus_one_child)
        {
            return false;
        }

        // 2. If offset is zero or node has no children, set offset to node's index, then set node
        //    to its parent.
        if offset == 0 || node.first_child().is_none() {
            offset = index_of(main_thread, node);
            node = node
                .parent()
                .expect("a node that is not at a block boundary point has a parent");
        }
        // 3. Otherwise, set node to its child with index offset minus one, then set offset to
        //    node's length.
        else {
            node = child_at_index(node, (offset - 1) as usize).expect("node has a child with index offset minus one");
            offset = length_of(main_thread, node);
        }
    }

    // 3. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#precedes-a-line-break
pub(crate) fn precedes_a_line_break(main_thread: &mut MainThread<'_>, mut node: NodeRef) -> bool {
    // 1. Let offset be node's length.
    let mut offset = length_of(main_thread, node);

    // 2. While (node, offset) is not a block boundary point:
    while !is_block_boundary_point(main_thread, node, offset) {
        // 1. If node has a visible child with index offset, return false.
        if let Some(offset_child) = child_at_index(node, offset as usize)
            && is_visible_node(main_thread, offset_child)
        {
            return false;
        }

        // 2. If offset is node's length or node has no children, set offset to one plus node's
        //    index, then set node to its parent.
        if offset == length_of(main_thread, node) || node.first_child().is_none() {
            offset = index_of(main_thread, node) + 1;
            node = node
                .parent()
                .expect("a node that is not at a block boundary point has a parent");
        }
        // 3. Otherwise, set node to its child with index offset and set offset to zero.
        else {
            node = child_at_index(node, offset as usize).expect("node has a child with index offset");
            offset = 0;
        }
    }

    // 3. Return true;
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#previous-equivalent-point
pub(crate) fn previous_equivalent_point(
    main_thread: &mut MainThread<'_>,
    (node, offset): BoundaryPoint,
) -> Option<BoundaryPoint> {
    // 1. If node's length is zero, return null.
    if length_of(main_thread, node) == 0 {
        return None;
    }

    // 2. If offset is 0, and node's parent is not null, and node is an inline node, return (node's parent, node's
    //    index).
    if offset == 0
        && let Some(parent) = node.parent()
        && is_inline_node(main_thread, node)
    {
        return Some((parent, index_of(main_thread, node)));
    }

    // 3. If node has a child with index offset − 1, and that child's length is not zero, and that child is an inline
    //    node, return (that child, that child's length).
    // INTEROP: Positions in a select element, whose content is not editable, are not equivalent to positions outside
    //          of it.
    if let Some(child) = offset
        .checked_sub(1)
        .and_then(|index| child_at_index(node, index as usize))
    {
        let child_length = length_of(main_thread, child);
        if child_length != 0
            && is_inline_node(main_thread, child)
            && !child.class_id().is_a(NodeClassId::HTMLSelectElement)
        {
            return Some((child, child_length));
        }
    }

    // 4. Return null.
    None
}

/// https://w3c.github.io/editing/docs/execCommand/#next-equivalent-point
pub(crate) fn next_equivalent_point(
    main_thread: &mut MainThread<'_>,
    (node, offset): BoundaryPoint,
) -> Option<BoundaryPoint> {
    // 1. If node's length is zero, return null.
    let node_length = length_of(main_thread, node);
    if node_length == 0 {
        return None;
    }

    // 3. If offset is node's length, and node's parent is not null, and node is an inline node, return (node's parent,
    //    1 + node's index).
    if offset == node_length
        && let Some(parent) = node.parent()
        && is_inline_node(main_thread, node)
    {
        return Some((parent, index_of(main_thread, node) + 1));
    }

    // 5. If node has a child with index offset, and that child's length is not zero, and that child is an inline node,
    //    return (that child, 0).
    // INTEROP: Positions in a select element, whose content is not editable, are not equivalent to positions outside
    //          of it.
    if let Some(child) = child_at_index(node, offset as usize)
        && length_of(main_thread, child) != 0
        && is_inline_node(main_thread, child)
        && !child.class_id().is_a(NodeClassId::HTMLSelectElement)
    {
        return Some((child, 0));
    }

    // 7. Return null.
    None
}

/// https://w3c.github.io/editing/docs/execCommand/#first-equivalent-point
pub(crate) fn first_equivalent_point(main_thread: &mut MainThread<'_>, mut point: BoundaryPoint) -> BoundaryPoint {
    // 1. While (node, offset)'s previous equivalent point is not null, set (node, offset) to its previous equivalent
    //    point.
    while let Some(previous_point) = previous_equivalent_point(main_thread, point) {
        point = previous_point;
    }

    // 2. Return (node, offset).
    point
}

/// https://w3c.github.io/editing/docs/execCommand/#last-equivalent-point
pub(crate) fn last_equivalent_point(main_thread: &mut MainThread<'_>, mut point: BoundaryPoint) -> BoundaryPoint {
    // 1. While (node, offset)'s next equivalent point is not null, set (node, offset) to its next equivalent point.
    while let Some(next_point) = next_equivalent_point(main_thread, point) {
        point = next_point;
    }

    // 2. Return (node, offset).
    point
}

/// Where an editing selection ends at the end of `node`.
pub(crate) fn end_boundary_of_node(main_thread: &MainThread<'_>, mut node: NodeRef) -> BoundaryPoint {
    // INTEROP: Editing endpoints are inside text, before a trailing placeholder br, and after atomic content. A raw
    //          deepest-last-descendant walk would instead place the selection inside void elements or after the br.
    loop {
        if is_text(node) {
            return (node, length_of(main_thread, node));
        }
        let Some(last_child) = node.last_child() else {
            break;
        };
        if is_br(last_child) {
            return (node, index_of(main_thread, last_child));
        }
        node = last_child;
    }
    if editing_ignores_content(node)
        && !is_br(node)
        && let Some(parent) = node.parent()
    {
        return (parent, index_of(main_thread, node) + 1);
    }
    (node, 0)
}

/// https://w3c.github.io/editing/docs/execCommand/#block-extend
pub(crate) fn block_extend_a_range(
    main_thread: &mut MainThread<'_>,
    (mut start_node, mut start_offset): BoundaryPoint,
    (mut end_node, mut end_offset): BoundaryPoint,
) -> (BoundaryPoint, BoundaryPoint) {
    // 1. Let start node, start offset, end node, and end offset be the start and end nodes and offsets of range.

    // 2. If some inclusive ancestor of start node is an li, set start offset to the index of the last such li in tree
    //    order, and set start node to that li's parent.
    if let Some(li) =
        core::iter::successors(Some(start_node), |ancestor| ancestor.parent()).find(|&ancestor| is_li(ancestor))
    {
        start_offset = index_of(main_thread, li);
        start_node = li.parent().expect("an li that is an ancestor has a parent");
    }

    // 3. If (start node, start offset) is not a block start point, repeat the following steps:
    if !is_block_start_point(main_thread, start_node, start_offset) {
        loop {
            // 1. If start offset is zero, set it to start node's index, then set start node to its parent.
            if start_offset == 0 {
                start_offset = index_of(main_thread, start_node);
                start_node = start_node
                    .parent()
                    .expect("a node that is not at a block start point has a parent");
            }
            // 2. Otherwise, subtract one from start offset.
            else {
                start_offset -= 1;
            }

            // 3. If (start node, start offset) is a block boundary point, break from this loop.
            if is_block_boundary_point(main_thread, start_node, start_offset) {
                break;
            }
        }
    }

    // 4. While start offset is zero and start node's parent is not null, set start offset to start node's index, then
    //    set start node to its parent.
    while start_offset == 0
        && let Some(parent) = start_node.parent()
    {
        start_offset = index_of(main_thread, start_node);
        start_node = parent;
    }

    // 5. If some inclusive ancestor of end node is an li, set end offset to one plus the index of the last such li in
    //    tree order, and set end node to that li's parent.
    if let Some(li) =
        core::iter::successors(Some(end_node), |ancestor| ancestor.parent()).find(|&ancestor| is_li(ancestor))
    {
        end_offset = index_of(main_thread, li) + 1;
        end_node = li.parent().expect("an li that is an ancestor has a parent");
    }

    // 6. If (end node, end offset) is not a block end point, repeat the following steps:
    if !is_block_end_point(main_thread, end_node, end_offset) {
        loop {
            // 1. If end offset is end node's length, set it to one plus end node's index, then set end node to its
            //    parent.
            if end_offset == length_of(main_thread, end_node) {
                end_offset = index_of(main_thread, end_node) + 1;
                end_node = end_node
                    .parent()
                    .expect("a node that is not at a block end point has a parent");
            }
            // 2. Otherwise, add one to end offset.
            else {
                end_offset += 1;
            }

            // 3. If (end node, end offset) is a block boundary point, break from this loop.
            if is_block_boundary_point(main_thread, end_node, end_offset) {
                break;
            }
        }
    }

    // 7. While end offset is end node's length and end node's parent is not null, set end offset to one plus end node's
    //    index, then set end node to its parent.
    while end_offset == length_of(main_thread, end_node)
        && let Some(parent) = end_node.parent()
    {
        end_offset = index_of(main_thread, end_node) + 1;
        end_node = parent;
    }

    // 8. Let new range be a new range whose start and end nodes and offsets are start node, start offset, end node, and
    //    end offset.
    // 9. Return new range.
    // NB: The caller creates the range from these boundary points.
    ((start_node, start_offset), (end_node, end_offset))
}

/// The paragraph around (`text`, `offset`), for triple-click selection and spellchecking. A paragraph is delimited by
/// block nodes or <br> elements.
pub(crate) fn paragraph_bounds_containing(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: u32,
) -> (BoundaryPoint, BoundaryPoint) {
    let mut start_node = Some(text);
    let mut start_offset = offset;
    let mut end_node = Some(text);
    let mut end_offset = offset;

    // Walk backwards to find the paragraph start (a block boundary point).
    if !is_block_start_point(main_thread, text, offset) {
        while let Some(node) = start_node {
            if start_offset == 0 {
                start_offset = index_of(main_thread, node);
                start_node = node.parent();
            } else {
                start_offset -= 1;
            }
            if start_node.is_some_and(|node| is_block_boundary_point(main_thread, node, start_offset)) {
                break;
            }
        }
    }

    // Walk forwards to find the paragraph end (a block boundary point).
    if !is_block_end_point(main_thread, text, offset) {
        while let Some(node) = end_node {
            if end_offset == length_of(main_thread, node) {
                end_offset = index_of(main_thread, node) + 1;
                end_node = node.parent();
            } else {
                end_offset += 1;
            }
            if end_node.is_some_and(|node| is_block_boundary_point(main_thread, node, end_offset)) {
                break;
            }
        }
    }

    // Fallback if we couldn't find boundaries.
    let start = match start_node {
        Some(start_node) => (start_node, start_offset),
        None => (text, 0),
    };
    let end = match end_node {
        Some(end_node) => (end_node, end_offset),
        None => (text, length_of(main_thread, text)),
    };
    (start, end)
}

/// https://w3c.github.io/editing/docs/execCommand/#canonical-space-sequence
pub(crate) fn canonical_space_sequence(length: usize, non_breaking_start: bool, non_breaking_end: bool) -> Vec<u16> {
    const SPACE: u16 = 0x20;
    const NO_BREAK_SPACE: u16 = 0xA0;
    let mut n = length;

    // 1. If n is zero, return the empty string.
    if n == 0 {
        return Vec::new();
    }

    // 2. If n is one and both non-breaking start and non-breaking end are false, return a single
    //    space (U+0020).
    if n == 1 && !non_breaking_start && !non_breaking_end {
        return vec![SPACE];
    }

    // 3. If n is one, return a single non-breaking space (U+00A0).
    if n == 1 {
        return vec![NO_BREAK_SPACE];
    }

    // 4. Let buffer be the empty string.
    let mut buffer = Vec::with_capacity(n);

    // 5. If non-breaking start is true, let repeated pair be U+00A0 U+0020. Otherwise, let it be
    //    U+0020 U+00A0.
    let (first_repeated_code_unit, second_repeated_code_unit) = if non_breaking_start {
        (NO_BREAK_SPACE, SPACE)
    } else {
        (SPACE, NO_BREAK_SPACE)
    };

    // 6. While n is greater than three, append repeated pair to buffer and subtract two from n.
    // AD-HOC: Other browsers seem to fit in as many repeated pairs until the remaining length is <= 2.
    while n > 2 {
        buffer.push(first_repeated_code_unit);
        buffer.push(second_repeated_code_unit);
        n -= 2;
    }

    // 7. If n is three, append a three-code unit string to buffer depending on non-breaking start
    //    and non-breaking end:
    //
    // non-breaking start and non-breaking end false
    // U+0020 U+00A0 U+0020
    //
    // non-breaking start true, non-breaking end false
    // U+00A0 U+00A0 U+0020
    //
    // non-breaking start false, non-breaking end true
    // U+0020 U+00A0 U+00A0
    //
    // non-breaking start and non-breaking end both true
    // U+00A0 U+0020 U+00A0

    // 8. Otherwise, append a two-code unit string to buffer depending on non-breaking start and
    //    non-breaking end:
    //
    // non-breaking start and non-breaking end false
    // non-breaking start true, non-breaking end false
    // U+00A0 U+0020
    //
    // non-breaking start false, non-breaking end true
    // U+0020 U+00A0
    //
    // non-breaking start and non-breaking end both true
    // U+00A0 U+00A0

    // AD-HOC: Other browsers seem to ignore the above and deal differently with padding the remainder; the first
    //         remaining position is filled with the first character from repeated pair.
    if n > 0 {
        buffer.push(first_repeated_code_unit);
        n -= 1;
    }

    // AD-HOC: Then, the final position is set depending on the value of non-breaking end.
    if n > 0 {
        buffer.push(if non_breaking_end { NO_BREAK_SPACE } else { SPACE });
    }

    // 9. Return buffer.
    buffer
}

/// The length of `node`.
fn length_of_usize(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).length()
}

fn is_anchor(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLAnchorElement)
}

/// The code unit at `index` of the data of `text`.
fn code_unit_of(main_thread: &MainThread<'_>, text: NodeRef, index: usize) -> u16 {
    text.read(main_thread).data().units().code_unit_at(index)
}

fn is_space_or_non_breaking_space(code_unit: u16) -> bool {
    code_unit == 0x20 || code_unit == 0xA0
}

/// Whether the spaces in `text` are preserved, so that they do not collapse.
pub(crate) fn text_preserves_spaces(main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
    let Some(parent) = text.parent() else {
        return false;
    };
    resolved_keyword(main_thread, parent, property_id::WHITE_SPACE_COLLAPSE).is_some_and(|white_space_collapse| {
        matches!(
            white_space_collapse,
            keyword::PRESERVE | keyword::PRESERVE_SPACES | keyword::BREAK_SPACES
        )
    })
}

/// How the whitespace around a boundary point is canonicalized.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonicalizeWhitespaceMode {
    /// As the specification has it, where fix collapsed space is true.
    FixCollapsedSpace,
    /// As the specification has it, where fix collapsed space is false.
    KeepCollapsedSpace,
    /// INTEROP: Chromium preserves a leading collapsible space when replacing a selection exposes it across an
    ///          inline node boundary. The execCommand draft does not distinguish this case from ordinary insertion.
    AfterSelectionReplacement,
    /// INTEROP: Inserting an inline node can strand a collapsible space at the new node boundary. Chromium preserves
    ///          that space with the same non-breaking-space canonicalization used after replacing a selection.
    /// Clipboard serialization has already protected whitespace adjacent to atomic content. Normalize the insertion
    /// seam up to that content, but do not rewrite a separate whitespace seam on its other side.
    AfterNodeInsertion,
}

/// https://w3c.github.io/editing/docs/execCommand/#canonicalize-whitespace
pub(crate) fn canonicalize_whitespace(
    main_thread: &mut MainThread<'_>,
    (node, offset): BoundaryPoint,
    mode: CanonicalizeWhitespaceMode,
) {
    let fix_collapsed_space = mode == CanonicalizeWhitespaceMode::FixCollapsedSpace;
    let preserve_leading_space = matches!(
        mode,
        CanonicalizeWhitespaceMode::AfterSelectionReplacement | CanonicalizeWhitespaceMode::AfterNodeInsertion
    );

    // INTEROP: Removing whitespace must not leave an invisible text node that can trap subsequent caret navigation.
    //          Defer removing exhausted nodes until the boundary walkers have finished using them.
    with_rooted_nodes(main_thread, |main_thread, emptied_text_nodes| {
        canonicalize_whitespace_steps(
            main_thread,
            (node, offset),
            fix_collapsed_space,
            preserve_leading_space,
            emptied_text_nodes,
        );
        for index in 0..emptied_text_nodes.len() {
            let text = emptied_text_nodes.get(index);
            if text.parent().is_some() && text.read(main_thread).length() == 0 {
                history::remove_node(main_thread, text);
            }
        }
    });
}

fn canonicalize_whitespace_steps(
    main_thread: &mut MainThread<'_>,
    (node, offset): BoundaryPoint,
    fix_collapsed_space: bool,
    preserve_leading_space: bool,
    emptied_text_nodes: &mut RootedNodes<'_>,
) {
    // INTEROP: Images separate whitespace runs, and links keep their own boundary whitespace. Editing on one side
    //          must not strip a space on the other side, or rewrite an untouched separator outside a link.

    // 1. If node is neither editable nor an editing host, abort these steps.
    if !editability::is_editable_or_editing_host(main_thread, node) {
        return;
    }

    // 2. Let start node equal node and let start offset equal offset.
    let mut start_node = node;
    let mut start_offset = offset;

    // 3. Repeat the following steps:
    loop {
        // 1. If start node has a child in the same editing host with index start offset minus one,
        //    set start node to that child, then set start offset to start node's length.
        if let Some(offset_minus_one_child) = start_offset
            .checked_sub(1)
            .and_then(|index| child_at_index(start_node, index as usize))
            && is_in_same_editing_host(main_thread, start_node, offset_minus_one_child)
        {
            if editing_ignores_content(offset_minus_one_child) || is_anchor(offset_minus_one_child) {
                break;
            }
            start_node = offset_minus_one_child;
            start_offset = length_of(main_thread, start_node);
            continue;
        }

        // 2. Otherwise, if start offset is zero and start node does not follow a line break and
        //    start node's parent is in the same editing host, set start offset to start node's
        //    index, then set start node to its parent.
        if is_anchor(start_node) && start_offset == 0 {
            break;
        }
        if start_offset == 0
            && !follows_a_line_break(main_thread, start_node)
            && let Some(parent) = start_node.parent()
            && is_in_same_editing_host(main_thread, start_node, parent)
        {
            start_offset = index_of(main_thread, start_node);
            start_node = parent;
            continue;
        }

        // 3. Otherwise, if start node is a Text node and its parent's resolved value for
        //    "white-space" is neither "pre" nor "pre-wrap" and start offset is not zero and the
        //    (start offset − 1)st code unit of start node's data is a space (0x0020) or
        //    non-breaking space (0x00A0), subtract one from start offset.
        // AD-HOC: Use the white-space-collapse longhand instead of "white-space" shorthand, so that "break-spaces"
        //         preserves spaces too: https://github.com/w3c/editing/issues/486.
        if is_text(start_node) && start_offset != 0 {
            let offset_minus_one_code_unit = code_unit_of(main_thread, start_node, (start_offset - 1) as usize);
            if !text_preserves_spaces(main_thread, start_node)
                && is_space_or_non_breaking_space(offset_minus_one_code_unit)
            {
                start_offset -= 1;
                continue;
            }
        }

        // 4. Otherwise, break from this loop.
        break;
    }

    // 4. Let end node equal start node and end offset equal start offset.
    let mut end_node = start_node;
    let mut end_offset = start_offset;

    // 5. Let length equal zero.
    let mut length = 0usize;

    // 6. Let collapse spaces be true if start offset is zero and start node follows a line break,
    //    otherwise false.
    let mut collapse_spaces = start_offset == 0 && follows_a_line_break(main_thread, start_node);

    // 7. Repeat the following steps:
    loop {
        // 1. If end node has a child in the same editing host with index end offset, set end node
        //    to that child, then set end offset to zero.
        if let Some(offset_child) = child_at_index(end_node, end_offset as usize)
            && is_in_same_editing_host(main_thread, end_node, offset_child)
        {
            if editing_ignores_content(offset_child) || is_anchor(offset_child) {
                break;
            }
            end_node = offset_child;
            end_offset = 0;
            continue;
        }

        // 2. Otherwise, if end offset is end node's length and end node does not precede a line
        //    break and end node's parent is in the same editing host, set end offset to one plus
        //    end node's index, then set end node to its parent.
        let end_node_length = length_of(main_thread, end_node);
        if is_anchor(end_node) && end_offset == end_node_length {
            break;
        }
        if end_offset == end_node_length
            && !precedes_a_line_break(main_thread, end_node)
            && let Some(parent) = end_node.parent()
            && is_in_same_editing_host(main_thread, end_node, parent)
        {
            end_offset = index_of(main_thread, end_node) + 1;
            end_node = parent;
            continue;
        }

        // 3. Otherwise, if end node is a Text node and its parent's resolved value for
        //    "white-space" is neither "pre" nor "pre-wrap" and end offset is not end node's length
        //    and the end offsetth code unit of end node's data is a space (0x0020) or non-breaking
        //    space (0x00A0):
        // AD-HOC: Use the white-space-collapse longhand instead of "white-space" shorthand, so that "break-spaces"
        //         preserves spaces too: https://github.com/w3c/editing/issues/486.
        if is_text(end_node) && end_offset != end_node_length {
            let offset_code_unit = code_unit_of(main_thread, end_node, end_offset as usize);
            if !text_preserves_spaces(main_thread, end_node) && is_space_or_non_breaking_space(offset_code_unit) {
                // 1. If fix collapsed space is true, and collapse spaces is true, and the end offsetth
                //    code unit of end node's data is a space (0x0020): call deleteData(end offset, 1)
                //    on end node, then continue this loop from the beginning.
                if fix_collapsed_space && collapse_spaces && offset_code_unit == 0x20 {
                    history::delete_data(main_thread, end_node, end_offset as usize, 1);
                    if length_of(main_thread, end_node) == 0 {
                        emptied_text_nodes.push(end_node);
                    }
                    continue;
                }

                // 2. Set collapse spaces to true if the end offsetth code unit of end node's data is a
                //    space (0x0020), false otherwise.
                collapse_spaces = offset_code_unit == 0x20;

                // 3. Add one to end offset.
                end_offset += 1;

                // 4. Add one to length.
                length += 1;

                // NB: We continue the loop here since we matched every condition from step 7.3
                continue;
            }
        }

        // 4. Otherwise, break from this loop.
        break;
    }

    // 8. If fix collapsed space is true, then while (start node, start offset) is before (end node,
    //    end offset):
    if fix_collapsed_space {
        while is_before(main_thread, (start_node, start_offset), (end_node, end_offset)) {
            // 1. If end node has a child in the same editing host with index end offset − 1, set end
            //    node to that child, then set end offset to end node's length.
            if let Some(offset_minus_one_child) = end_offset
                .checked_sub(1)
                .and_then(|index| child_at_index(end_node, index as usize))
                && is_in_same_editing_host(main_thread, end_node, offset_minus_one_child)
            {
                end_node = offset_minus_one_child;
                end_offset = length_of(main_thread, end_node);
                continue;
            }

            // 2. Otherwise, if end offset is zero and end node's parent is in the same editing host,
            //    set end offset to end node's index, then set end node to its parent.
            if end_offset == 0
                && let Some(parent) = end_node.parent()
                && is_in_same_editing_host(main_thread, end_node, parent)
            {
                end_offset = index_of(main_thread, end_node);
                end_node = parent;
                continue;
            }

            // 3. Otherwise, if end node is a Text node and its parent's resolved value for
            //    "white-space" is neither "pre" nor "pre-wrap" and end offset is end node's length and
            //    the last code unit of end node's data is a space (0x0020) and end node precedes a line
            //    break:
            // AD-HOC: Use the white-space-collapse longhand instead of "white-space" shorthand, so that "break-spaces"
            //         preserves spaces too: https://github.com/w3c/editing/issues/486.
            if is_text(end_node)
                && end_offset == length_of(main_thread, end_node)
                && precedes_a_line_break(main_thread, end_node)
                && !text_preserves_spaces(main_thread, end_node)
                && end_offset != 0
                && code_unit_of(main_thread, end_node, (end_offset - 1) as usize) == 0x20
            {
                // 1. Subtract one from end offset.
                end_offset -= 1;

                // 2. Subtract one from length.
                length -= 1;

                // 3. Call deleteData(end offset, 1) on end node.
                history::delete_data(main_thread, end_node, end_offset as usize, 1);
                if length_of(main_thread, end_node) == 0 {
                    emptied_text_nodes.push(end_node);
                }

                // NB: We continue the loop here since we matched every condition from step 8.3
                continue;
            }

            // 4. Otherwise, break from this loop.
            break;
        }
    }

    // 9. Let replacement whitespace be the canonical space sequence of length length. non-breaking
    //    start is true if start offset is zero and start node follows a line break, and false
    //    otherwise. non-breaking end is true if end offset is end node's length and end node
    //    precedes a line break, and false otherwise.
    // AD-HOC: Other browsers' behavior here is to set non_breaking_start to true if length > 1, so we add that
    //         condition as well.
    // INTEROP: After deleting a selection, Chromium preserves a whitespace run that crosses an inline node boundary.
    // This matters when replacing content across wrappers or atomic inline content, where an ordinary leading space
    // would otherwise collapse against the preceding run. Ordinary insertion across the same boundary keeps the space.
    // INTEROP: A non-breaking space already separating a link from following text remains non-breaking when typing.
    let preceding_child = start_offset
        .checked_sub(1)
        .and_then(|index| child_at_index(start_node, index as usize));
    let following_text = child_at_index(start_node, start_offset as usize).filter(|&child| is_text(child));
    let preserves_link_separator = preceding_child.is_some_and(is_anchor)
        && following_text
            .is_some_and(|text| length_of(main_thread, text) != 0 && code_unit_of(main_thread, text, 0) == 0xA0);
    let follows_atomic_content = !fix_collapsed_space && preceding_child.is_some_and(editing_ignores_content);
    let non_breaking_start = (start_offset == 0 && follows_a_line_break(main_thread, start_node))
        || preserves_link_separator
        || follows_atomic_content
        || (preserve_leading_space && start_node != end_node);
    let non_breaking_end =
        end_offset == length_of(main_thread, end_node) && precedes_a_line_break(main_thread, end_node);
    let replacement_whitespace = canonical_space_sequence(length, non_breaking_start || length > 1, non_breaking_end);
    let mut replacement_whitespace = replacement_whitespace.iter().copied();

    // 10. While (start node, start offset) is before (end node, end offset):
    while is_before(main_thread, (start_node, start_offset), (end_node, end_offset)) {
        // 1. If start node has a child with index start offset, set start node to that child, then
        //    set start offset to zero.
        if let Some(child) = child_at_index(start_node, start_offset as usize) {
            start_node = child;
            start_offset = 0;
        }
        // 2. Otherwise, if start node is not a Text node or if start offset is start node's length,
        //    set start offset to one plus start node's index, then set start node to its parent.
        else if !is_text(start_node) || start_offset == length_of(main_thread, start_node) {
            start_offset = index_of(main_thread, start_node) + 1;
            start_node = start_node
                .parent()
                .expect("a node before the end of the whitespace run has a parent");
        }
        // 3. Otherwise:
        else {
            // 1. Remove the first code unit from replacement whitespace, and let element be that
            //    code unit.
            let element = replacement_whitespace
                .next()
                .expect("the replacement whitespace has a code unit for each whitespace code unit");

            // 2. If element is not the same as the start offsetth code unit of start node's data:
            if element != code_unit_of(main_thread, start_node, start_offset as usize) {
                // 1. Call insertData(start offset, element) on start node.
                history::insert_data(main_thread, start_node, start_offset as usize, &[element]);

                // 2. Call deleteData(start offset + 1, 1) on start node.
                history::delete_data(main_thread, start_node, start_offset as usize + 1, 1);
            }

            // 3. Add one to start offset.
            start_offset += 1;
        }
    }
}

/// Whether the boundary point `a` is before the boundary point `b`.
fn is_before(
    main_thread: &MainThread<'_>,
    (node_a, offset_a): BoundaryPoint,
    (node_b, offset_b): BoundaryPoint,
) -> bool {
    position_of_boundary_point(
        (node_a.read(main_thread), offset_a),
        (node_b.read(main_thread), offset_b),
    ) == RelativeBoundaryPointPosition::Before
}

/// The start and the end of the run of spaces and non-breaking spaces in `data` around `offset`.
fn whitespace_run_around(data: &Utf16StringUnits<'_>, offset: usize) -> (usize, usize) {
    let mut upstream = offset;
    while upstream > 0 && is_space_or_non_breaking_space(data.code_unit_at(upstream - 1)) {
        upstream -= 1;
    }
    let mut downstream = offset;
    while downstream < data.len() && is_space_or_non_breaking_space(data.code_unit_at(downstream)) {
        downstream += 1;
    }
    (upstream, downstream)
}

/// INTEROP: Before inserting or deleting text, browsers remove the collapsible spaces around the caret that are not
///          rendered: the spaces that follow another space, and the spaces at the start or the end of a line. This does
///          this for the whitespace sequence around offset in text, and returns the offsets of the removed spaces.
pub(crate) fn remove_collapsed_spaces_in_text_node(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    offset: usize,
) -> Vec<usize> {
    if !editability::is_editable(main_thread, text)
        || text.parent().is_none()
        || text_preserves_spaces(main_thread, text)
    {
        return Vec::new();
    }

    let length = length_of_usize(main_thread, text);
    if offset > length {
        return Vec::new();
    }

    let (upstream, downstream) = whitespace_run_around(&text.read(main_thread).data().units(), offset);
    if upstream == downstream {
        return Vec::new();
    }

    // NB: The trailing spaces of the sequence collapse if it is at the end of a line.
    let mut trailing_spaces_start = downstream;
    if downstream == length && precedes_a_line_break(main_thread, text) {
        while trailing_spaces_start > upstream && code_unit_of(main_thread, text, trailing_spaces_start - 1) == 0x20 {
            trailing_spaces_start -= 1;
        }
    }

    let mut collapsed_offsets = Vec::new();
    let mut previous_collapses =
        upstream == 0 && (follows_a_line_break(main_thread, text) || follows_collapsible_space(main_thread, text));
    {
        let data = text.read(main_thread).data().units();
        for index in upstream..downstream {
            let code_unit = data.code_unit_at(index);
            if code_unit == 0x20 && (previous_collapses || index >= trailing_spaces_start) {
                collapsed_offsets.push(index);
                continue;
            }
            previous_collapses = code_unit == 0x20;
        }
    }

    // NB: Delete each run of adjacent collapsed spaces at once, from the end, so that the offsets stay valid.
    let mut run_end = collapsed_offsets.len();
    while run_end > 0 {
        let mut run_start = run_end - 1;
        while run_start > 0 && collapsed_offsets[run_start - 1] + 1 == collapsed_offsets[run_start] {
            run_start -= 1;
        }
        history::delete_data(main_thread, text, collapsed_offsets[run_start], run_end - run_start);
        run_end = run_start;
    }
    collapsed_offsets
}

/// Whether the whitespace sequence at the start of `text` follows a collapsible space in a preceding Text node of the
/// same line.
fn follows_collapsible_space(main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
    let block = block_node_of_node(main_thread, text);
    let mut node = previous_in_pre_order(text);
    while let Some(current) = node
        && Some(current) != block
    {
        node = previous_in_pre_order(current);
        if is_inclusive_ancestor_of(current, text) {
            continue;
        }
        if is_text(current) {
            let previous_length = length_of_usize(main_thread, current);
            if previous_length == 0 {
                continue;
            }
            return !text_preserves_spaces(main_thread, current)
                && code_unit_of(main_thread, current, previous_length - 1) == 0x20;
        }
        if !current.class_id().is_a(NodeClassId::Element)
            || !is_inline_node(main_thread, current)
            || editing_ignores_content(current)
        {
            return false;
        }
    }
    false
}

/// The offset that `offset` becomes once the code units at `removed_offsets` are removed.
fn offset_after_removing(removed_offsets: &[usize], offset: u32) -> u32 {
    let removed_before_offset = removed_offsets
        .iter()
        .filter(|&&removed_offset| removed_offset < offset as usize)
        .count();
    offset - u32::try_from(removed_before_offset).expect("fewer code units are removed before an offset than it counts")
}

/// INTEROP: After inserting or deleting text, browsers do not canonicalize a whitespace sequence across node boundaries.
///          They rebalance the whitespace around offset within its Text node only. The sequence alternates between
///          non-breaking spaces and spaces, a sequence of two or more starts with a non-breaking space, and there is a
///          non-breaking space at the start of the Text node and at its end, unless a sibling Text node that starts with
///          visible text follows it.
pub(crate) fn rebalance_whitespace_in_text_node(main_thread: &mut MainThread<'_>, text: NodeRef, offset: usize) {
    if !editability::is_editable(main_thread, text)
        || text.parent().is_none()
        || text_preserves_spaces(main_thread, text)
    {
        return;
    }

    let length = length_of_usize(main_thread, text);
    if offset > length {
        return;
    }

    let (upstream, downstream) = whitespace_run_around(&text.read(main_thread).data().units(), offset);
    if upstream == downstream {
        return;
    }

    let next_text_starts_with_visible_text = text.next_sibling().is_some_and(|next| {
        is_text(next)
            && length_of_usize(main_thread, next) > 0
            && !is_space_or_non_breaking_space(code_unit_of(main_thread, next, 0))
    });
    let starts_with_non_breaking_space = upstream == 0;
    let ends_with_non_breaking_space = downstream == length && !next_text_starts_with_visible_text;

    const SPACE: u16 = 0x20;
    const NO_BREAK_SPACE: u16 = 0xA0;
    let mut previous = 0u16;
    for index in upstream..downstream {
        let replacement = if (index == upstream && starts_with_non_breaking_space)
            || (index + 1 == downstream && ends_with_non_breaking_space)
            || previous == SPACE
        {
            NO_BREAK_SPACE
        } else if previous == NO_BREAK_SPACE {
            SPACE
        } else if index + 1 < downstream {
            NO_BREAK_SPACE
        } else {
            SPACE
        };
        previous = replacement;

        if code_unit_of(main_thread, text, index) == replacement {
            continue;
        }
        history::insert_data(main_thread, text, index, &[replacement]);
        history::delete_data(main_thread, text, index + 1, 1);
    }
}

/// The alignment of a block, as the justify commands have it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyAlignment {
    Center,
    Justify,
    Left,
    Right,
}

/// https://w3c.github.io/editing/docs/execCommand/#alignment-value
pub(crate) fn alignment_value_of_node(main_thread: &mut MainThread<'_>, mut node: Option<NodeRef>) -> JustifyAlignment {
    // 1. While node is neither null nor an Element, or it is an Element but its "display" property has resolved value
    //    "inline" or "none", set node to its parent.
    let is_display_inline_or_none = |main_thread: &mut MainThread<'_>, node: NodeRef| {
        let display = resolved_display(main_thread, node);
        display.has_value && ((display.is_inline_outside && display.is_flow_inside) || display.is_none)
    };
    while let Some(current) = node
        && (!current.is_element() || is_display_inline_or_none(main_thread, current))
    {
        node = current.parent();
    }

    // 2. If node is not an Element, return "left".
    let Some(element) = node else {
        return JustifyAlignment::Left;
    };

    // 3. If node's "text-align" property has resolved value "start", return "left" if the directionality of node is
    //    "ltr", "right" if it is "rtl".
    let Some(text_align_value) = resolved_keyword(main_thread, element, property_id::TEXT_ALIGN) else {
        return JustifyAlignment::Left;
    };
    let is_ltr = |main_thread: &mut MainThread<'_>| directionality(main_thread, element) == DIRECTIONALITY_LTR;
    if text_align_value == keyword::START {
        return if is_ltr(main_thread) {
            JustifyAlignment::Left
        } else {
            JustifyAlignment::Right
        };
    }

    // 4. If node's "text-align" property has resolved value "end", return "right" if the directionality of node is
    //    "ltr", "left" if it is "rtl".
    if text_align_value == keyword::END {
        return if is_ltr(main_thread) {
            JustifyAlignment::Right
        } else {
            JustifyAlignment::Left
        };
    }

    // 5. If node's "text-align" property has resolved value "center", "justify", "left", or "right", return that value.
    // INTEROP: The align attribute maps to the internal "text-align" values that also align block-level descendants.
    //          Browsers give these the alignment value of the matching regular "text-align" value.
    match text_align_value {
        keyword::CENTER | keyword::_WEBKIT_CENTER => JustifyAlignment::Center,
        keyword::JUSTIFY => JustifyAlignment::Justify,
        keyword::LEFT | keyword::_WEBKIT_LEFT => JustifyAlignment::Left,
        keyword::RIGHT | keyword::_WEBKIT_RIGHT => JustifyAlignment::Right,
        // 6. Return "left".
        _ => JustifyAlignment::Left,
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#remove-extraneous-line-breaks-at-the-end-of
pub(crate) fn remove_extraneous_line_breaks_at_the_end_of_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. Let ref be node.
    let mut reference = node;

    // 2. While ref has children, set ref to its lastChild.
    while let Some(last_child) = reference.last_child() {
        reference = last_child;
    }

    // 3. While ref is invisible but not an extraneous line break, and ref does not equal node, set
    //    ref to the node before it in tree order.
    while is_invisible_node(main_thread, reference)
        && !is_extraneous_line_break(main_thread, reference)
        && reference != node
    {
        reference = previous_in_pre_order(reference).expect("a descendant of node has a node before it");
    }

    // 4. If ref is an editable extraneous line break:
    if editability::is_editable(main_thread, reference) && is_extraneous_line_break(main_thread, reference) {
        // 1. While ref's parent is editable and invisible, set ref to its parent.
        while let Some(parent) = reference.parent()
            && editability::is_editable(main_thread, parent)
            && is_invisible_node(main_thread, parent)
        {
            reference = parent;
        }

        // 2. Remove ref from its parent.
        history::remove_node(main_thread, reference);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#remove-extraneous-line-breaks-before
pub(crate) fn remove_extraneous_line_breaks_before_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. Let ref be the previousSibling of node.
    // 2. If ref is null, abort these steps.
    let Some(mut reference) = node.previous_sibling() else {
        return;
    };

    // 3. While ref has children, set ref to its lastChild.
    while let Some(last_child) = reference.last_child() {
        reference = last_child;
    }

    // 4. While ref is invisible but not an extraneous line break, and ref does not equal node's
    //    parent, set ref to the node before it in tree order.
    while is_invisible_node(main_thread, reference)
        && !is_extraneous_line_break(main_thread, reference)
        && Some(reference) != node.parent()
    {
        reference = previous_in_pre_order(reference).expect("a node after node's parent has a node before it");
    }

    // 5. If ref is an editable extraneous line break, remove it from its parent.
    if editability::is_editable(main_thread, reference) && is_extraneous_line_break(main_thread, reference) {
        history::remove_node(main_thread, reference);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#effectively-contained
pub(crate) fn is_effectively_contained_in_range(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    range: &RangeCell,
) -> bool {
    let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
    let (start_node, end_node) = (NodeRef::from(start_node), NodeRef::from(end_node));

    // A node node is effectively contained in a range range if range is not collapsed, and at least one of the
    // following holds:
    if start_node == end_node && start_offset == end_offset {
        return false;
    }

    // * node is contained in range.
    if range_contains_node(main_thread, range, node.read(main_thread)) {
        return true;
    }

    // * node is range's start node, it is a Text node, and its length is different from range's start offset.
    if node == start_node && is_text(node) && length_of(main_thread, node) != start_offset {
        return true;
    }

    // * node is range's end node, it is a Text node, and range's end offset is not 0.
    if node == end_node && is_text(node) && end_offset != 0 {
        return true;
    }

    // * node has at least one child; and all its children are effectively contained in range;
    let Some(first_child) = node.first_child() else {
        return false;
    };

    // OPTIMIZATION: The two conditions below are tested before the children, so that a node whose edge cuts a Text node
    //               is rejected without descending into its subtree.
    // and either range's start node is not a descendant of node or is not a Text node or range's start offset is zero;
    if is_descendant_of(start_node, node) && is_text(start_node) && start_offset != 0 {
        return false;
    }

    // and either range's end node is not a descendant of node or is not a Text node or range's end offset is its end
    // node's length.
    if is_descendant_of(end_node, node) && is_text(end_node) && end_offset != length_of(main_thread, end_node) {
        return false;
    }

    core::iter::successors(Some(first_child), |child| child.next_sibling())
        .all(|child| is_effectively_contained_in_range(main_thread, child, range))
}

/// The kind of node effectively contained in a range that C++ asks for.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectivelyContainedFilter {
    Any,
    Formattable,
    RemoveFormatCandidate,
    Editable,
    EditableElement,
}

impl EffectivelyContainedFilter {
    fn matches(self, main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
        match self {
            Self::Any => true,
            Self::Formattable => is_formattable_node(main_thread, node),
            Self::RemoveFormatCandidate => is_remove_format_candidate(main_thread, node),
            Self::Editable => editability::is_editable(main_thread, node),
            Self::EditableElement => editability::is_editable(main_thread, node) && node.is_element(),
        }
    }
}

/// The node whose inclusive descendants are traversed for the nodes effectively contained in `range`.
fn effectively_contained_traversal_root(main_thread: &MainThread<'_>, range: &RangeCell) -> NodeRef {
    // A node can still be "effectively contained" in range even if it's not actually contained within the range; so we
    // need to traverse the highest effectively contained ancestor of the common ancestor container.
    // See: https://w3c.github.io/editing/docs/execCommand/#effectively-contained
    let mut traversal_root = NodeRef::from(range_common_ancestor(main_thread, range));
    while let Some(parent) = traversal_root.parent()
        && is_effectively_contained_in_range(main_thread, parent, range)
    {
        traversal_root = parent;
    }
    traversal_root
}

/// The first node in tree order after `after`, or from `root` on where `after` is none, of the inclusive descendants of
/// `root` that is effectively contained in `range` and matches `filter`.
fn next_node_effectively_contained(
    main_thread: &mut MainThread<'_>,
    range: &RangeCell,
    root: NodeRef,
    after: Option<NodeRef>,
    filter: EffectivelyContainedFilter,
) -> Option<NodeRef> {
    let mut node = match after {
        Some(after) => next_in_pre_order(after, Some(root)),
        None => Some(root),
    };
    while let Some(current) = node {
        // NB: We cannot skip children here since if a descendant is not effectively contained within a range, its
        //     children might still be.
        if is_effectively_contained_in_range(main_thread, current, range) && filter.matches(main_thread, current) {
            return Some(current);
        }
        node = next_in_pre_order(current, Some(root));
    }
    None
}

/// Runs `callback` on each formattable node that is effectively contained in `range`, in tree order, until it returns
/// false.
pub(crate) fn for_each_formattable_node_effectively_contained(
    main_thread: &mut MainThread<'_>,
    range: &RangeCell,
    mut callback: impl FnMut(&mut MainThread<'_>, NodeRef) -> bool,
) {
    let root = effectively_contained_traversal_root(main_thread, range);
    let filter = EffectivelyContainedFilter::Formattable;
    let mut node = next_node_effectively_contained(main_thread, range, root, None, filter);
    while let Some(current) = node {
        if !callback(main_thread, current) {
            return;
        }
        node = next_node_effectively_contained(main_thread, range, root, Some(current), filter);
    }
}

/// The number that `units` spell between leading and trailing ASCII whitespace, as AK's to_number<float>() reads it:
/// digits with an optional sign, fraction and exponent, and no infinity or NaN.
fn parse_number_f32(units: &[u16]) -> Option<f32> {
    let is_whitespace = |unit: &u16| matches!(*unit, 0x09..=0x0D | 0x20);
    let start = units.iter().position(|unit| !is_whitespace(unit))?;
    let end = units.iter().rposition(|unit| !is_whitespace(unit))? + 1;
    let units = &units[start..end];
    // NB: Rust's parser also reads infinity and NaN, which only letters other than e spell.
    if !units
        .iter()
        .all(|&unit| matches!(unit, 0x30..=0x39 | 0x2B | 0x2D | 0x2E | 0x45 | 0x65))
    {
        return None;
    }
    let string: String = units.iter().map(|&unit| char::from(unit as u8)).collect();
    string.parse().ok()
}

/// The pixel size of `font_size`, a value of the fontSize command or of "font-size", for a medium font size of
/// `medium_font_size`.
fn font_size_to_pixel_size(font_size: &[u16], medium_font_size: CssPixels) -> CssPixels {
    // If the font size ends in 'px', interpret the preceding as a number and return it.
    if let Some(number) = font_size
        .strip_suffix(&[u16::from(b'p'), u16::from(b'x')])
        .and_then(parse_number_f32)
    {
        return CssPixels::nearest_value_for_f32(number);
    }

    // Try to map the font size directly to a keyword (e.g. medium or x-large)
    // If that failed, try to interpret it as a legacy font size (e.g. 1 through 7)
    let Some(keyword) = keyword_from_ascii_case_insensitive(font_size).or_else(|| parse_legacy_font_size(font_size))
    else {
        // If that also failed, give up
        return medium_font_size;
    };

    // Return scaled pixel size, or give up if the keyword is not an absolute-size
    absolute_size_font_mapping(keyword, medium_font_size).unwrap_or(medium_font_size)
}

/// The pixel size of the font size that a font element whose size attribute is set to `size` has, for a medium font
/// size of `medium_font_size`.
fn pixel_size_of_legacy_font_size(size: u8, medium_font_size: CssPixels) -> CssPixels {
    // NB: The string of a number names no keyword, so only the rules for parsing a legacy font size read it.
    parse_legacy_font_size(&[u16::from(b'0' + size)])
        .and_then(|keyword| absolute_size_font_mapping(keyword, medium_font_size))
        .unwrap_or(medium_font_size)
}

/// https://w3c.github.io/editing/docs/execCommand/#legacy-font-size-for
pub(crate) fn legacy_font_size(pixel_size: i32, medium_font_size: CssPixels) -> u8 {
    // 1. Let returned size be 1.
    let mut returned_size = 1u8;

    // 2. While returned size is less than 7:
    while returned_size < 7 {
        // 1. Let lower bound be the resolved value of "font-size" in pixels of a font element whose size attribute is
        //    set to returned size.
        let lower_bound = pixel_size_of_legacy_font_size(returned_size, medium_font_size).to_float();

        // 2. Let upper bound be the resolved value of "font-size" in pixels of a font element whose size attribute is
        //    set to one plus returned size.
        let upper_bound = pixel_size_of_legacy_font_size(returned_size + 1, medium_font_size).to_float();

        // 3. Let average be the average of upper bound and lower bound.
        let average = (lower_bound + upper_bound) / 2.0;

        // 4. If pixel size is less than average, return the one-code unit string consisting of the digit returned size.
        if (pixel_size as f32) < average {
            return returned_size;
        }

        // 5. Add one to returned size.
        returned_size += 1;
    }

    // 3. Return "7".
    7
}

/// Whether the white-space of `node` preserves line breaks.
fn preserves_line_breaks(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    resolved_keyword(main_thread, node, property_id::WHITE_SPACE_COLLAPSE).is_some_and(|white_space_collapse| {
        matches!(
            white_space_collapse,
            keyword::PRESERVE | keyword::PRESERVE_BREAKS | keyword::BREAK_SPACES
        )
    })
}

/// Whether nothing visible precedes `point` on its line, i.e. whether `point` is at the start of a block, or follows a
/// br or a preserved newline.
fn is_at_start_of_line(main_thread: &mut MainThread<'_>, point: BoundaryPoint) -> bool {
    let ends_with_preserved_newline = |main_thread: &mut MainThread<'_>, node: NodeRef| {
        if !is_text(node) {
            return false;
        }
        let length = length_of_usize(main_thread, node);
        length > 0
            && code_unit_of(main_thread, node, length - 1) == u16::from(b'\n')
            && preserves_line_breaks(main_thread, node)
    };

    let (mut node, mut offset) = point;
    if is_text(node) {
        if offset > 0 {
            return code_unit_of(main_thread, node, offset as usize - 1) == u16::from(b'\n')
                && preserves_line_breaks(main_thread, node);
        }
        offset = index_of(main_thread, node);
        let Some(parent) = node.parent() else {
            return true;
        };
        node = parent;
    }

    while !is_block_start_point(main_thread, node, offset) {
        let child = offset
            .checked_sub(1)
            .and_then(|index| child_at_index(node, index as usize));
        // NB: A visible inline element such as a span can end with a br or a preserved newline, so look into it.
        // OPTIMIZATION: Test for children first, which needs no style.
        if let Some(child) = child
            && child.first_child().is_none()
            && is_visible_node(main_thread, child)
        {
            return ends_with_preserved_newline(main_thread, child);
        }
        match child {
            Some(child) => {
                offset = length_of(main_thread, child);
                node = child;
            }
            None => {
                if is_block_node(main_thread, node) || editability::is_editing_host(main_thread, node) {
                    return true;
                }
                offset = index_of(main_thread, node);
                let Some(parent) = node.parent() else {
                    return true;
                };
                node = parent;
            }
        }
    }
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#active-range
pub(crate) fn active_range(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<NonNull<RangeCell>> {
    // The active range is the range of the selection given by calling getSelection() on the context object. (Thus the
    // active range may be null.)
    hooks::selection_range(main_thread, document)
}

/// Where a range that a move preserves came from: the active range, or the mutation-tracked range at an index of the
/// registry of the node document of the moved node, which is looked up again after the move, as the move may allocate.
#[derive(Clone, Copy)]
enum PreservedRangeSource {
    ActiveRange,
    MutationTracked(usize),
}

/// A range that a move preserves, with its boundary points as they were before the move, whose nodes the caller roots.
#[derive(Clone, Copy)]
struct PreservedRange {
    source: PreservedRangeSource,
    start_offset: u32,
    end_offset: u32,
}

/// https://w3c.github.io/editing/docs/execCommand/#preserving-ranges
///
/// `active_range` is the active range of the node document of `node`, which the caller looked up.
pub(crate) fn move_node_preserving_ranges(
    main_thread: &mut MainThread<'_>,
    active_range: Option<NonNull<RangeCell>>,
    node: NodeRef,
    new_parent: NodeRef,
    new_index: u32,
) {
    // To move a node to a new location, preserving ranges, remove the node from its original parent
    // (if any), then insert it in the new location. In doing so, follow these rules instead of
    // those defined by the insert and remove algorithms:

    // NB: Preserve the active selection range and internal mutation-tracked ranges. Script-created ranges retain the
    //     DOM remove-and-insert behavior exposed by other engines. Root the boundary containers, because removing the
    //     subtree can trigger garbage collection before the ranges are restored.
    let document = node.document();
    with_rooted_nodes(main_thread, |main_thread, boundary_nodes| {
        let mut preserved_ranges: Vec<PreservedRange> = Vec::new();
        let mut preserve_range = |main_thread: &MainThread<'_>,
                                  boundary_nodes: &mut RootedNodes<'_>,
                                  range: NonNull<RangeCell>,
                                  source: PreservedRangeSource| {
            // SAFETY: The range is live: the selection holds the active range, and C++ roots each tracked range.
            let range = unsafe { range.as_ref() };
            let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
            let (start_node, end_node) = (NodeRef::from(start_node), NodeRef::from(end_node));
            if start_node.document() != document {
                return;
            }
            boundary_nodes.push(start_node);
            boundary_nodes.push(end_node);
            preserved_ranges.push(PreservedRange {
                source,
                start_offset,
                end_offset,
            });
        };
        if let Some(range) = active_range {
            preserve_range(main_thread, boundary_nodes, range, PreservedRangeSource::ActiveRange);
        }
        for index in 0..history::mutation_tracked_range_count(document) {
            let range = history::mutation_tracked_range(document, index);
            if Some(range) == active_range {
                continue;
            }
            preserve_range(
                main_thread,
                boundary_nodes,
                range,
                PreservedRangeSource::MutationTracked(index),
            );
        }

        // 1. Let node be the moved node, old parent and old index be the old parent (which may be null)
        //    and index, and new parent and new index be the new parent and index.
        let old_parent = node.parent();
        let old_index = index_of(main_thread, node);
        if old_parent.is_some() {
            history::remove_node(main_thread, node);
        }

        let new_next_sibling = child_at_index(new_parent, new_index as usize);
        history::insert_node_before(main_thread, node, new_parent, new_next_sibling);

        for (index, preserved_range) in preserved_ranges.iter().enumerate() {
            let adjust_boundary = |(mut boundary_node, mut boundary_offset): BoundaryPoint| -> BoundaryPoint {
                // 2. If a boundary point's node is the same as or a descendant of node, leave it unchanged, so it
                //    moves to the new location.

                // 3. If a boundary point's node is new parent and its offset is greater than new index, add one to
                //    its offset.
                if boundary_node == new_parent && boundary_offset > new_index {
                    boundary_offset += 1;
                }

                // 4. If a boundary point's node is old parent and its offset is old index or old index + 1, set its
                //    node to new parent and preserve its position relative to the moved node.
                if Some(boundary_node) == old_parent
                    && (boundary_offset == old_index || boundary_offset == old_index + 1)
                {
                    boundary_node = new_parent;
                    boundary_offset = new_index + (boundary_offset - old_index);
                }

                // 5. If a boundary point's node is old parent and its offset is greater than old index + 1, subtract
                //    one from its offset.
                if Some(boundary_node) == old_parent && boundary_offset > old_index + 1 {
                    boundary_offset -= 1;
                }
                (boundary_node, boundary_offset)
            };
            let start = adjust_boundary((boundary_nodes.get(2 * index), preserved_range.start_offset));
            let end = adjust_boundary((boundary_nodes.get(2 * index + 1), preserved_range.end_offset));

            let range = match preserved_range.source {
                PreservedRangeSource::ActiveRange => active_range.expect("the active range was preserved"),
                PreservedRangeSource::MutationTracked(index) => history::mutation_tracked_range(document, index),
            };
            set_the_start_and_end(main_thread, range, start, end);
        }
    });
}

/// Sets the start of `range` to `start` and then its end to `end`, as setStart() and setEnd() do, neither of which may
/// throw.
fn set_the_start_and_end(
    main_thread: &mut MainThread<'_>,
    range: NonNull<RangeCell>,
    start: BoundaryPoint,
    end: BoundaryPoint,
) {
    // SAFETY: The range is live, see move_node_preserving_ranges().
    let core = unsafe { range.as_ref() }.core();
    for (point, start_or_end) in [(start, StartOrEnd::Start), (end, StartOrEnd::End)] {
        let exception = set_the_start_or_end(main_thread, core, point.0.read(main_thread), point.1, start_or_end);
        assert!(exception == RangeException::None, "a preserved boundary point is valid");
    }
    // NB: C++ told the owner document, the selection and the highlights of the range after setting each of the start
    //     and the end. Telling them once after both leaves them as telling them twice did.
    hooks::range_boundary_points_set(main_thread, range);
}

/// Moves the children of `node` into its parent before it, preserving ranges, then removes `node`.
pub(crate) fn unwrap_node_preserving_ranges(
    main_thread: &mut MainThread<'_>,
    active_range: Option<NonNull<RangeCell>>,
    node: NodeRef,
) {
    let parent = node.parent().expect("an unwrapped node has a parent");
    while let Some(first_child) = node.first_child() {
        let index = index_of(main_thread, node);
        move_node_preserving_ranges(main_thread, active_range, first_child, parent, index);
    }
    history::remove_node(main_thread, node);
}

/// https://w3c.github.io/editing/docs/execCommand/#preserving-its-descendants
pub(crate) fn remove_node_preserving_its_descendants(
    main_thread: &mut MainThread<'_>,
    active_range: Option<NonNull<RangeCell>>,
    node: NodeRef,
) {
    // To remove a node node while preserving its descendants, split the parent of node's children if it has any.
    if node.first_child().is_some() {
        with_rooted_nodes(main_thread, |main_thread, children| {
            let mut child = node.first_child();
            while let Some(current) = child {
                children.push(current);
                child = current.next_sibling();
            }
            split_the_parent_of_nodes(main_thread, active_range, children.as_slice());
        });
        return;
    }

    // If it has no children, instead remove it from its parent.
    history::remove_node(main_thread, node);
}

/// https://w3c.github.io/editing/docs/execCommand/#split-the-parent
///
/// The caller roots the nodes of `node_list`.
pub(crate) fn split_the_parent_of_nodes(
    main_thread: &mut MainThread<'_>,
    active_range: Option<NonNull<RangeCell>>,
    node_list: &[NodeRef],
) {
    // 1. Let original parent be the parent of the first member of node list.
    let first_node = *node_list.first().expect("the node list is not empty");
    let last_node = *node_list.last().expect("the node list is not empty");
    let original_parent = first_node
        .parent()
        .expect("the first member of the node list has a parent");

    // 2. If original parent is not editable or its parent is null, do nothing and abort these steps.
    let Some(parent_of_original_parent) = original_parent.parent() else {
        return;
    };
    if !editability::is_editable(main_thread, original_parent) {
        return;
    }

    // 3. If the first child of original parent is in node list, remove extraneous line breaks before original parent.
    let first_child = original_parent.first_child().expect("original parent has children");
    let first_child_in_nodes_list = node_list.contains(&first_child);
    if first_child_in_nodes_list {
        remove_extraneous_line_breaks_before_node(main_thread, original_parent);
    }

    // 4. If the first child of original parent is in node list, and original parent follows a line break, set follows
    //    line break to true. Otherwise, set follows line break to false.
    let follows_line_break = first_child_in_nodes_list && follows_a_line_break(main_thread, original_parent);

    // 5. If the last child of original parent is in node list, and original parent precedes a line break, set precedes
    //    line break to true. Otherwise, set precedes line break to false.
    let last_child = original_parent.last_child().expect("original parent has children");
    let last_child_in_nodes_list = node_list.contains(&last_child);
    let precedes_line_break = last_child_in_nodes_list && precedes_a_line_break(main_thread, original_parent);

    // 6. If the first child of original parent is not in node list, but its last child is:
    let mut original_parent_index = index_of(main_thread, original_parent);
    let document = original_parent.document();
    if !first_child_in_nodes_list && last_child_in_nodes_list {
        // 1. For each node in node list, in reverse order, insert node into the parent of original parent immediately
        //    after original parent, preserving ranges.
        for &node in node_list.iter().rev() {
            move_node_preserving_ranges(
                main_thread,
                active_range,
                node,
                parent_of_original_parent,
                original_parent_index + 1,
            );
        }

        // 2. If precedes line break is true, and the last member of node list does not precede a line break, call
        //    createElement("br") on the context object and insert the result immediately after the last member of node
        //    list.
        if precedes_line_break && !precedes_a_line_break(main_thread, last_node) {
            let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
            let parent = last_node
                .parent()
                .expect("the last member of the node list has a parent");
            history::insert_node_before(main_thread, br, parent, None);
        }

        // 3. Remove extraneous line breaks at the end of original parent.
        remove_extraneous_line_breaks_at_the_end_of_node(main_thread, original_parent);

        // 4. Abort these steps.
        return;
    }

    // 7. If the first child of original parent is not in node list:
    if !first_child_in_nodes_list {
        with_rooted_nodes(main_thread, |main_thread, rooted| {
            // 1. Let cloned parent be the result of calling cloneNode(false) on original parent.
            let cloned_parent = history::clone_node(main_thread, original_parent);
            rooted.push(cloned_parent);

            // 2. If original parent has an id attribute, unset it.
            history::remove_attribute(main_thread, original_parent, &ak::Utf16FlyString::from_utf8("id"));

            // 3. Insert cloned parent into the parent of original parent immediately before original parent.
            let parent = original_parent.parent().expect("original parent has a parent");
            history::insert_node_before(main_thread, cloned_parent, parent, Some(original_parent));
            original_parent_index = index_of(main_thread, original_parent);

            // 4. While the previousSibling of the first member of node list is not null, append the first child of
            //    original parent as the last child of cloned parent, preserving ranges.
            while first_node.previous_sibling().is_some() {
                let child = original_parent.first_child().expect("original parent has children");
                let index = u32::try_from(cloned_parent.read(main_thread).length()).expect("a length fits in 32 bits");
                move_node_preserving_ranges(main_thread, active_range, child, cloned_parent, index);
            }
        });
    }

    // 8. For each node in node list, insert node into the parent of original parent immediately before original parent,
    //    preserving ranges.
    for &node in node_list {
        move_node_preserving_ranges(
            main_thread,
            active_range,
            node,
            parent_of_original_parent,
            original_parent_index,
        );
        original_parent_index += 1;
    }

    // 9. If follows line break is true, and the first member of node list does not follow a line break, call
    //    createElement("br") on the context object and insert the result immediately before the first member of node
    //    list.
    if follows_line_break && !follows_a_line_break(main_thread, first_node) {
        let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
        let parent = first_node
            .parent()
            .expect("the first member of the node list has a parent");
        history::insert_node_before(main_thread, br, parent, Some(first_node));
    }

    // 10. If the last member of node list is an inline node other than a br, and the first child of original parent is
    //     a br, and original parent is not an inline node, remove the first child of original parent from original
    //     parent.
    if let Some(original_parent_first_child) = original_parent.first_child()
        && is_inline_node(main_thread, last_node)
        && !is_br(last_node)
        && is_br(original_parent_first_child)
        && !is_inline_node(main_thread, original_parent)
    {
        history::remove_node(main_thread, original_parent_first_child);
    }

    // 11. If original parent has no children:
    if original_parent.first_child().is_none() {
        // 1. Remove original parent from its parent.
        history::remove_node(main_thread, original_parent);

        // 2. If precedes line break is true, and the last member of node list does not precede a line break, call
        //    createElement("br") on the context object and insert the result immediately after the last member of node
        //    list.
        if precedes_line_break && !precedes_a_line_break(main_thread, last_node) {
            let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
            let parent = last_node
                .parent()
                .expect("the last member of the node list has a parent");
            history::insert_node_before(main_thread, br, parent, last_node.next_sibling());
        }
    }
    // 12. Otherwise, remove extraneous line breaks before original parent.
    else {
        remove_extraneous_line_breaks_before_node(main_thread, original_parent);
    }

    // 13. If node list's last member's nextSibling is null, but its parent is not null, remove extraneous line breaks
    //     at the end of node list's last member's parent.
    if last_node.next_sibling().is_none()
        && let Some(parent) = last_node.parent()
    {
        remove_extraneous_line_breaks_at_the_end_of_node(main_thread, parent);
    }
}

fn is_list(node: NodeRef) -> bool {
    let class_id = node.class_id();
    class_id.is_a(NodeClassId::HTMLOListElement) || class_id.is_a(NodeClassId::HTMLUListElement)
}

/// https://w3c.github.io/editing/docs/execCommand/#normalize-sublists
pub(crate) fn normalize_sublists_in_node(
    main_thread: &mut MainThread<'_>,
    active_range: Option<NonNull<RangeCell>>,
    item: NodeRef,
) {
    // 1. If item is not an li or it is not editable or its parent is not editable, abort these
    //    steps.
    if !is_li(item) || !editability::is_editable(main_thread, item) {
        return;
    }
    let parent = item.parent().expect("an editable node has a parent");
    if !editability::is_editable(main_thread, parent) {
        return;
    }

    with_rooted_nodes(main_thread, |main_thread, rooted| {
        // 2. Let new item be null.
        let mut new_item: Option<NodeRef> = None;

        // 3. While item has an ol or ul child:
        while core::iter::successors(item.first_child(), |child| child.next_sibling()).any(is_list) {
            // 1. Let child be the last child of item.
            let child = item.last_child().expect("item has an ol or ul child");

            // 2. If child is an ol or ul, or new item is null and child is a Text node whose data
            //    consists of zero of more space characters:
            if is_list(child)
                || (new_item.is_none() && is_text(child) && data_consists_of(main_thread, child, is_ascii_whitespace))
            {
                // 1. Set new item to null.
                new_item = None;

                // 2. Insert child into the parent of item immediately following item, preserving
                //    ranges.
                let parent = item.parent().expect("item has a parent");
                let index = index_of(main_thread, item) + 1;
                move_node_preserving_ranges(main_thread, active_range, child, parent, index);
            }
            // 3. Otherwise:
            else {
                // 1. If new item is null, let new item be the result of calling createElement("li") on
                //    the ownerDocument of item, then insert new item into the parent of item
                //    immediately after item.
                let new_item = *new_item.get_or_insert_with(|| {
                    let li = hooks::create_html_element(main_thread, item.document(), CreatedElementName::Li);
                    rooted.push(li);
                    let parent = item.parent().expect("item has a parent");
                    history::insert_node_before(main_thread, li, parent, item.next_sibling());
                    li
                });

                // 2. Insert child into new item as its first child, preserving ranges.
                move_node_preserving_ranges(main_thread, active_range, child, new_item, 0);
            }
        }
    });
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

/// A boundary point as C++ receives it. It holds a GC::Ptr, so it crosses to C++ only by pointer.
#[repr(C)]
pub struct EditingBoundaryPoint {
    pub node: NullableNodeRef,
    pub offset: u32,
}

impl EditingBoundaryPoint {
    fn of((node, offset): BoundaryPoint) -> Self {
        Self {
            node: Some(node).into(),
            offset,
        }
    }
}

/// Which equivalent point of a boundary point C++ asks for.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EquivalentPoint {
    First,
    Last,
}

/// The first or the last equivalent point of (node, offset).
/// https://w3c.github.io/editing/docs/execCommand/#first-equivalent-point
/// https://w3c.github.io/editing/docs/execCommand/#last-equivalent-point
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_equivalent_point(
    node: &NodeCell,
    offset: u32,
    which: EquivalentPoint,
    out: &mut EditingBoundaryPoint,
) {
    // SAFETY: Guaranteed by the caller.
    *out = unsafe {
        with_node(node, |main_thread, node| {
            EditingBoundaryPoint::of(match which {
                EquivalentPoint::First => first_equivalent_point(main_thread, (node, offset)),
                EquivalentPoint::Last => last_equivalent_point(main_thread, (node, offset)),
            })
        })
    };
}

/// Where an editing selection ends at the end of the node.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_end_boundary_of_node(node: &NodeCell, out: &mut EditingBoundaryPoint) {
    // SAFETY: Guaranteed by the caller.
    *out = unsafe {
        with_node(node, |main_thread, node| {
            EditingBoundaryPoint::of(end_boundary_of_node(main_thread, node))
        })
    };
}

/// A new range of the boundary points `start` and `end`, which C++ allocates.
fn create_range(main_thread: &mut MainThread<'_>, start: BoundaryPoint, end: BoundaryPoint) -> NonNull<RangeCell> {
    hooks::create_range(main_thread, start.0, start.1, end.0, end.1)
}

/// A new range, which block-extends the range.
/// https://w3c.github.io/editing/docs/execCommand/#block-extend
///
/// # Safety
///
/// The range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_block_extend_a_range(range: &RangeCell) -> NonNull<RangeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let (start, end) = range_boundary_points(&main_thread, range);
    let (start, end) = ((NodeRef::from(start.0), start.1), (NodeRef::from(end.0), end.1));
    let (start, end) = block_extend_a_range(&mut main_thread, start, end);
    create_range(&mut main_thread, start, end)
}

/// The start and the end of a paragraph, as C++ receives them, only by pointer.
#[repr(C)]
pub struct ParagraphBounds {
    pub start: EditingBoundaryPoint,
    pub end: EditingBoundaryPoint,
}

/// The paragraph around (text, offset).
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_paragraph_bounds_containing(
    text: &NodeCell,
    offset: u32,
    out: &mut ParagraphBounds,
) {
    // SAFETY: Guaranteed by the caller.
    *out = unsafe {
        with_node(text, |main_thread, text| {
            let (start, end) = paragraph_bounds_containing(main_thread, text, offset);
            ParagraphBounds {
                start: EditingBoundaryPoint::of(start),
                end: EditingBoundaryPoint::of(end),
            }
        })
    };
}

/// A new range of the paragraph around (text, offset).
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_paragraph_range_containing(text: &NodeCell, offset: u32) -> NonNull<RangeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(text, |main_thread, text| {
            let (start, end) = paragraph_bounds_containing(main_thread, text, offset);
            create_range(main_thread, start, end)
        })
    }
}

/// Canonicalizes the whitespace around (node, offset) as `mode` has it.
/// https://w3c.github.io/editing/docs/execCommand/#canonicalize-whitespace
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_canonicalize_whitespace(
    node: &NodeCell,
    offset: u32,
    mode: CanonicalizeWhitespaceMode,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            canonicalize_whitespace(main_thread, (node, offset), mode);
        });
    }
}

/// Whether the spaces in the text node are preserved, so that they do not collapse.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_text_preserves_spaces(text: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(text, text_preserves_spaces) }
}

/// Removes the collapsed spaces of the whitespace sequence around `offset` in the text node, see
/// remove_collapsed_spaces_in_text_node(), and answers what `offset` becomes. Where `other_offset` is not null, the
/// offset it points to becomes what it is once the spaces are removed too.
///
/// # Safety
///
/// The node must be live, `other_offset` must be null or valid for reads and writes, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_collapsed_spaces_in_text_node(
    text: &NodeCell,
    offset: u32,
    other_offset: *mut u32,
) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let removed_offsets = unsafe {
        with_node(text, |main_thread, text| {
            remove_collapsed_spaces_in_text_node(main_thread, text, offset as usize)
        })
    };
    // SAFETY: Guaranteed by the caller.
    if let Some(other_offset) = unsafe { other_offset.as_mut() } {
        *other_offset = offset_after_removing(&removed_offsets, *other_offset);
    }
    offset_after_removing(&removed_offsets, offset)
}

/// Rebalances the whitespace sequence around `offset` in the text node, see rebalance_whitespace_in_text_node().
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_rebalance_whitespace_in_text_node(text: &NodeCell, offset: usize) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(text, |main_thread, text| {
            rebalance_whitespace_in_text_node(main_thread, text, offset);
        });
    }
}

/// The alignment value of the node, which may be null.
/// https://w3c.github.io/editing/docs/execCommand/#alignment-value
///
/// # Safety
///
/// The node must be null or live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_alignment_value_of_node(node: *const NodeCell) -> JustifyAlignment {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live where it is not null.
    let node = unsafe { node.as_ref() }.map(|node| unsafe { NodeRef::from_cell(node, &main_thread) });
    alignment_value_of_node(&mut main_thread, node)
}

/// Where the extraneous line breaks that C++ asks to remove are.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraneousLineBreaks {
    AtTheEndOf,
    Before,
}

/// Removes the extraneous line breaks at the end of the node, or before it.
/// https://w3c.github.io/editing/docs/execCommand/#remove-extraneous-line-breaks-at-the-end-of
/// https://w3c.github.io/editing/docs/execCommand/#remove-extraneous-line-breaks-before
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_extraneous_line_breaks(node: &NodeCell, which: ExtraneousLineBreaks) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| match which {
            ExtraneousLineBreaks::AtTheEndOf => remove_extraneous_line_breaks_at_the_end_of_node(main_thread, node),
            ExtraneousLineBreaks::Before => remove_extraneous_line_breaks_before_node(main_thread, node),
        });
    }
}

/// The node whose inclusive descendants hold the nodes effectively contained in the range, for
/// rust_editing_next_node_effectively_contained().
///
/// # Safety
///
/// The range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_effectively_contained_traversal_root(range: &RangeCell) -> *mut NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    core::ptr::from_ref(effectively_contained_traversal_root(&main_thread, range).cell()).cast_mut()
}

/// The first node after `after` in tree order, or from `root` on where `after` is null, of the inclusive descendants of
/// `root` that is effectively contained in the range and matches `filter`, or null. Where `root` is null, it is the
/// node rust_editing_effectively_contained_traversal_root() answers.
/// https://w3c.github.io/editing/docs/execCommand/#effectively-contained
///
/// # Safety
///
/// The range must be live, `root` must be null or live, `after` must be null or a live inclusive descendant of the
/// root, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_next_node_effectively_contained(
    range: &RangeCell,
    root: *const NodeCell,
    after: *const NodeCell,
    filter: EffectivelyContainedFilter,
) -> *mut NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live where it is not null.
    let root = match unsafe { root.as_ref() } {
        // SAFETY: The node is live.
        Some(root) => unsafe { NodeRef::from_cell(root, &main_thread) },
        None => effectively_contained_traversal_root(&main_thread, range),
    };
    // SAFETY: The node is live where it is not null.
    let after = unsafe { after.as_ref() }.map(|after| unsafe { NodeRef::from_cell(after, &main_thread) });
    next_node_effectively_contained(&mut main_thread, range, root, after, filter)
        .map_or(core::ptr::null_mut(), |node| {
            core::ptr::from_ref(node.cell()).cast_mut()
        })
}

/// The legacy font size for the pixel size of `font_size`, a raw AK::Utf16String that C++ hands over, for the medium
/// font size at `node`, or the default one where it is null, as the raw word of a new string, which C++ adopts.
/// https://w3c.github.io/editing/docs/execCommand/#legacy-font-size-for
///
/// # Safety
///
/// `font_size` must be the raw word of a string whose reference passes to this call, the node must be null or live,
/// and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_legacy_font_size(font_size: usize, node: *const NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let font_size = unsafe { ak::Utf16String::from_raw_owned(font_size) };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let medium_font_size = unsafe { medium_font_size_at_node_or_default(&mut main_thread, node) };
    let pixel_size = font_size_to_pixel_size(&font_size.to_utf16(), medium_font_size);
    let size = legacy_font_size(pixel_size.to_int(), medium_font_size);
    ak::Utf16String::from_ascii(&[b'0' + size]).into_raw()
}

/// The index of the size attribute of a font element whose font size is the pixel size of `quantity`, a raw
/// AK::Utf16String that C++ hands over, for the medium font size at `node`, or -1 where there is none.
///
/// # Safety
///
/// `quantity` must be the raw word of a string whose reference passes to this call, the node must be live, and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_legacy_font_size_index_of(quantity: usize, node: &NodeCell) -> i8 {
    // SAFETY: Guaranteed by the caller.
    let quantity = unsafe { ak::Utf16String::from_raw_owned(quantity) };
    // SAFETY: Guaranteed by the caller.
    let medium_font_size = unsafe { with_node(node, medium_font_size_at) };
    let pixel_size = font_size_to_pixel_size(&quantity.to_utf16(), medium_font_size).to_float();
    (1..=7u8)
        .position(|size| (pixel_size_of_legacy_font_size(size, medium_font_size).to_float() - pixel_size).abs() < 0.05)
        .map_or(-1, |index| index as i8)
}

/// The medium font size at `node`, or the default one where it is null.
///
/// # Safety
///
/// The node must be null or live.
unsafe fn medium_font_size_at_node_or_default(main_thread: &mut MainThread<'_>, node: *const NodeCell) -> CssPixels {
    // SAFETY: The node is live where it is not null.
    match unsafe { node.as_ref() } {
        // SAFETY: The node is live.
        Some(node) => medium_font_size_at(main_thread, unsafe { NodeRef::from_cell(node, main_thread) }),
        None => DEFAULT_USER_FONT_SIZE,
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#indentation-element
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_indentation_element(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_indentation_element) }
}

/// https://w3c.github.io/editing/docs/execCommand/#simple-indentation-element
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_simple_indentation_element(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_simple_indentation_element) }
}

/// https://w3c.github.io/editing/docs/execCommand/#simple-modifiable-element
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_simple_modifiable_element(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, is_simple_modifiable_element) }
}

/// Whether the style attribute of the element sets the property numbered `property`.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_style_attribute_sets(element: &NodeCell, property: u16) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            property_in_style_attribute(main_thread, element, property).is_some()
        })
    }
}

/// The command that C++ names by the raw word `raw_command` of a string.
///
/// # Safety
///
/// `raw_command` must be the raw word of a live string.
unsafe fn command_of_raw(raw_command: usize) -> Option<Command> {
    // SAFETY: Guaranteed by the caller.
    Command::from_name(unsafe { name_of_raw(raw_command) }.as_units())
}

/// The specified command value of the element for the command that C++ names by the raw word `raw_command` of a
/// string, as the raw word of a new string, which C++ adopts, or 0 where it is null.
/// https://w3c.github.io/editing/docs/execCommand/#specified-command-value
///
/// # Safety
///
/// The element must be live, `raw_command` must be the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_specified_command_value(element: &NodeCell, raw_command: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let Some(command) = (unsafe { command_of_raw(raw_command) }) else {
        return 0;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            specified_command_value(main_thread, element, command)
        })
    }
    .map_or(0, ak::Utf16String::into_raw)
}

/// The effective command value of the node for the command that C++ names by the raw word `raw_command` of a string,
/// as the raw word of a new string, which C++ adopts, or 0 where it is null.
/// https://w3c.github.io/editing/docs/execCommand/#effective-command-value
///
/// # Safety
///
/// The node must be live, `raw_command` must be the raw word of a live string, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_effective_command_value(node: &NodeCell, raw_command: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let command = unsafe { command_of_raw(raw_command) }.expect("the command has an effective command value");
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            effective_command_value(main_thread, node, command)
        })
    }
    .map_or(0, ak::Utf16String::into_raw)
}

/// Runs `steps` with the main thread token, the active range `range`, which may be null, and the command that C++
/// names by the raw word `raw_command` of a string, which must be one of those that `Command` names.
///
/// # Safety
///
/// The range must be null or live, `raw_command` must be the raw word of a live string, and the call must be made on
/// the main thread from an FFI entry point.
unsafe fn with_active_range_and_command<R>(
    range: *const RangeCell,
    raw_command: usize,
    steps: impl FnOnce(&mut MainThread<'_>, Option<&RangeCell>, Command) -> R,
) -> R {
    // SAFETY: Guaranteed by the caller.
    let command = unsafe { command_of_raw(raw_command) }.expect("the command is an inline formatting command");
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The range is live where it is not null.
    steps(&mut main_thread, unsafe { range.as_ref() }, command)
}

/// Whether the standard inline value command that C++ names by the raw word `raw_command` of a string is
/// indeterminate for the active range `range`, which may be null.
/// https://w3c.github.io/editing/docs/execCommand/#standard-inline-value-command
///
/// # Safety
///
/// The range must be null or live, `raw_command` must be the raw word of a live string, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_standard_inline_indeterminate(
    range: *const RangeCell,
    raw_command: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_active_range_and_command(range, raw_command, standard_inline_indeterminate) }
}

/// The value of the standard inline value command that C++ names by the raw word `raw_command` of a string, for the
/// active range `range`, which may be null, as the raw word of a new string, which C++ adopts.
/// https://w3c.github.io/editing/docs/execCommand/#standard-inline-value-command
///
/// # Safety
///
/// The range must be null or live, `raw_command` must be the raw word of a live string, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_standard_inline_value(range: *const RangeCell, raw_command: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_active_range_and_command(range, raw_command, standard_inline_value) }.into_raw()
}

/// Whether the subscript or the superscript command, which C++ names by the raw word `raw_command` of a string, is
/// indeterminate for the active range `range`, which may be null.
/// https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
/// https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
///
/// # Safety
///
/// The range must be null or live, `raw_command` must be the raw word of a live string, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_subscript_or_superscript_indeterminate(
    range: *const RangeCell,
    raw_command: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_active_range_and_command(range, raw_command, subscript_or_superscript_indeterminate) }
}

/// The value of the justify commands for `alignment`, as the raw word of a new string, which C++ adopts.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_justify_alignment_to_string(alignment: JustifyAlignment) -> usize {
    let value: &[u8] = match alignment {
        JustifyAlignment::Center => b"center",
        JustifyAlignment::Justify => b"justify",
        JustifyAlignment::Left => b"left",
        JustifyAlignment::Right => b"right",
    };
    ak::Utf16String::from_ascii(value).into_raw()
}

/// Whether nothing visible precedes the boundary point on its line, i.e. whether it is at the start of a block, or
/// follows a br or a preserved newline.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_is_at_start_of_line(node: &NodeCell, offset: u32) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            is_at_start_of_line(main_thread, (node, offset))
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#preserving-ranges
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_move_node_preserving_ranges(
    node: &NodeCell,
    new_parent: &NodeCell,
    new_index: u32,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            // SAFETY: The new parent is live.
            let new_parent = NodeRef::from_cell(new_parent, main_thread);
            let active_range = active_range(main_thread, node.document());
            move_node_preserving_ranges(main_thread, active_range, node, new_parent, new_index);
        });
    }
}

/// Moves the children of the node into its parent before it, preserving ranges, then removes the node.
///
/// # Safety
///
/// The node must be live and have a parent, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_unwrap_node_preserving_ranges(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            let active_range = active_range(main_thread, node.document());
            unwrap_node_preserving_ranges(main_thread, active_range, node);
        });
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#preserving-its-descendants
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_node_preserving_its_descendants(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            let active_range = active_range(main_thread, node.document());
            remove_node_preserving_its_descendants(main_thread, active_range, node);
        });
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#split-the-parent
///
/// # Safety
///
/// `nodes` must point to `count` live nodes, at least one, the first of which has a parent, and the call must be made
/// on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_split_the_parent_of_nodes(nodes: *const NodeRef, count: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let nodes = unsafe { ak::slice_from_raw_parts(nodes, count) };
    with_rooted_nodes(&mut main_thread, |main_thread, node_list| {
        node_list.reserve(nodes.len());
        for &node in nodes {
            node_list.push(node);
        }
        let active_range = active_range(main_thread, node_list.get(0).document());
        split_the_parent_of_nodes(main_thread, active_range, node_list.as_slice());
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#normalize-sublists
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_normalize_sublists_in_node(item: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(item, |main_thread, item| {
            let active_range = active_range(main_thread, item.document());
            normalize_sublists_in_node(main_thread, active_range, item);
        });
    }
}
