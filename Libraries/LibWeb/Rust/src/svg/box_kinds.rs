/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The principal boxes of the SVG elements whose classes work them out in Rust, see dom/element_steps.rs.

use crate::css::style::bridge::ElementBoxKind;
use crate::dom::element::Element;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;

fn has_flat_tree_ancestor(element: Element<'_>, class: NodeClassId) -> bool {
    core::iter::successors(flat_tree_parent(NodeRef::from(element.node())), |&node| {
        flat_tree_parent(node)
    })
    .any(|ancestor| ancestor.class_id().is_a(class))
}

pub(crate) fn text(element: Element<'_>) -> ElementBoxKind {
    // https://svgwg.org/svg2-draft/text.html#TextLayoutAlgorithm
    // The used value of the 'display' property on an element that is a descendant of a text content block element and
    // is not a correctly parented text content child element or 'a' element must be none.
    if has_flat_tree_ancestor(element, NodeClassId::SVGTextElement) {
        return ElementBoxKind::NoBox;
    }
    ElementBoxKind::SvgText
}

pub(crate) fn tspan(element: Element<'_>) -> ElementBoxKind {
    // Text must be within an SVG <text> element.
    if has_flat_tree_ancestor(element, NodeClassId::SVGTextElement) {
        return ElementBoxKind::SvgText;
    }
    ElementBoxKind::NoBox
}

pub(crate) fn a(element: Element<'_>) -> ElementBoxKind {
    // https://svgwg.org/svg2-draft/text.html#TextLayoutAlgorithm
    // The 'text' element is treated as a block element and its descendant 'tspan', 'textPath' and 'a' elements are
    // treated as inline elements.
    // NB: So, an <a> inside a text content element renders its text as a <tspan> does.
    if has_flat_tree_ancestor(element, NodeClassId::SVGTextContentElement) {
        return ElementBoxKind::SvgText;
    }
    ElementBoxKind::SvgGraphics
}

pub(crate) fn foreign_object(element: Element<'_>) -> ElementBoxKind {
    // NB: A mask or a pattern renders its content only where it is referenced, and foreign content is not part of
    //     that rendering. Thus a foreignObject in a never-rendered subtree gets no box.
    if is_in_never_rendered_subtree(element.node()) {
        return ElementBoxKind::NoBox;
    }
    ElementBoxKind::SvgForeignObject
}

pub(crate) fn symbol(element: Element<'_>) -> ElementBoxKind {
    if is_never_rendered_element(element.node()) {
        return ElementBoxKind::NoBox;
    }
    ElementBoxKind::SvgGraphics
}

/// https://svgwg.org/svg2-draft/render.html#TermNeverRenderedElement
fn is_never_rendered_element(element: Node<'_>) -> bool {
    // Any element type that is never directly rendered, regardless of context or display style value. It includes the
    // following elements: ‘clipPath’, ‘defs’, ‘desc’, ‘linearGradient’, ‘marker’, ‘mask’, ‘metadata’, ‘pattern’,
    // ‘radialGradient’, ‘script’, ‘style’ and ‘title’; it also includes a ‘symbol’ element that is not the instance root
    // of a use-element shadow tree.
    if element.class_id() == NodeClassId::SVGSymbolElement {
        return !element.parent().is_some_and(|parent| {
            parent.is_shadow_root()
                && parent
                    .host()
                    .is_some_and(|host| host.class_id().is_a(NodeClassId::SVGUseElement))
        });
    }

    // https://drafts.csswg.org/filter-effects-1/#FilterElement
    // filter elements are never rendered directly; their only usage is as something that can be referenced using the
    // filter property.
    matches!(
        element.class_id(),
        NodeClassId::SVGClipPathElement
            | NodeClassId::SVGDefsElement
            | NodeClassId::SVGDescElement
            | NodeClassId::SVGFilterElement
            | NodeClassId::SVGLinearGradientElement
            | NodeClassId::SVGMarkerElement
            | NodeClassId::SVGMaskElement
            | NodeClassId::SVGMetadataElement
            | NodeClassId::SVGPatternElement
            | NodeClassId::SVGRadialGradientElement
            | NodeClassId::SVGScriptElement
            | NodeClassId::SVGStyleElement
            | NodeClassId::SVGTitleElement
    )
}

/// Whether `element`, an SVG element, or one of its ancestors is a never-rendered element.
pub(crate) fn is_in_never_rendered_subtree(element: Node<'_>) -> bool {
    // NB: A use-element shadow tree is rendered where its host is, so the walk continues at the host.
    core::iter::successors(Some(element), |element| {
        let parent = element.parent()?;
        let parent = if parent.is_shadow_root() {
            parent.host()?
        } else {
            parent
        };
        parent.class_id().is_a(NodeClassId::SVGElement).then_some(parent)
    })
    .any(is_never_rendered_element)
}
