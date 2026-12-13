/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The principal boxes of the SVG elements whose classes work them out in Rust, see dom/element_steps.rs.

use crate::css::style::bridge::ElementBoxKind;
use crate::dom::element::Element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;

fn has_flat_tree_ancestor_text_element(element: Element<'_>) -> bool {
    core::iter::successors(flat_tree_parent(NodeRef::from(element.node())), |&node| {
        flat_tree_parent(node)
    })
    .any(|ancestor| ancestor.class_id().is_a(NodeClassId::SVGTextElement))
}

pub(crate) fn text(element: Element<'_>) -> ElementBoxKind {
    // https://svgwg.org/svg2-draft/text.html#TextLayoutAlgorithm
    // The used value of the 'display' property on an element that is a descendant of a text content block element and
    // is not a correctly parented text content child element or 'a' element must be none.
    if has_flat_tree_ancestor_text_element(element) {
        return ElementBoxKind::NoBox;
    }
    ElementBoxKind::SvgText
}

pub(crate) fn tspan(element: Element<'_>) -> ElementBoxKind {
    // Text must be within an SVG <text> element.
    if has_flat_tree_ancestor_text_element(element) {
        return ElementBoxKind::SvgText;
    }
    ElementBoxKind::NoBox
}

pub(crate) fn symbol(element: Element<'_>) -> ElementBoxKind {
    // https://svgwg.org/svg2-draft/render.html#TermNeverRenderedElement
    // [..] it also includes a ‘symbol’ element that is not the instance root of a use-element shadow tree.
    let is_direct_child_of_use_shadow_tree = element.node().parent().is_some_and(|parent| {
        let parent = NodeRef::from(parent);
        parent.is_shadow_root()
            && parent
                .host()
                .is_some_and(|host| host.class_id().is_a(NodeClassId::SVGUseElement))
    });
    if !is_direct_child_of_use_shadow_tree {
        return ElementBoxKind::NoBox;
    }
    ElementBoxKind::SvgGraphics
}
