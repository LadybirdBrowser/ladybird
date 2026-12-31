/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::paint_read::{GeometryRead, PaintRow};
use libgfx_rust::WindingRule;

pub(crate) const fn has_paintable(kind: NodeKind) -> bool {
    !matches!(
        kind,
        NodeKind::Unset
            | NodeKind::BreakNode
            | NodeKind::WordBreakOpportunityNode
            | NodeKind::GeneratedTextNode
            | NodeKind::Node
            | NodeKind::TextNode
    )
}

pub(crate) fn is_fragmented_inline(arena: &impl GeometryRead, node: NodeSlotId) -> bool {
    arena.node(node).is_some_and(PaintRow::is_fragmented_inline)
}

pub(crate) fn has_lines(arena: &impl GeometryRead, node: NodeSlotId) -> bool {
    let Some(kind) = arena.node_kind_if_live(node) else {
        return false;
    };
    match kind {
        NodeKind::Viewport
        | NodeKind::BlockContainer
        | NodeKind::LegendBox
        | NodeKind::TableWrapper
        | NodeKind::TextAreaBox
        | NodeKind::TextInputBox
        | NodeKind::RangeInputBox
        | NodeKind::ListItemMarkerBox
        | NodeKind::SVGForeignObjectBox => true,
        NodeKind::ListItemBox => !is_fragmented_inline(arena, node),
        _ => false,
    }
}

pub(crate) const fn is_svg(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SVGGraphicsBox
            | NodeKind::SVGGeometryBox
            | NodeKind::SVGTextBox
            | NodeKind::SVGTextPathBox
            | NodeKind::SVGImageBox
            | NodeKind::SVGMaskBox
            | NodeKind::SVGClipBox
            | NodeKind::SVGMarkerBox
            | NodeKind::SVGPatternBox
    )
}

pub(crate) const fn is_svg_path(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SVGGeometryBox | NodeKind::SVGTextBox | NodeKind::SVGTextPathBox
    )
}

// https://svgwg.org/svg2-draft/text.html#TextRenderingOrder
// Since the fill-rule property does not apply to SVG text elements, the specific order of the subpaths within the
// equivalent path does not matter.
// https://drafts.csswg.org/css-masking-1/#the-clip-rule
// AD-HOC: CSS Masking applies clip-rule to graphics elements in a clipPath, but a text clip needs the same glyph
//         interiors as painted text for web compatibility.
pub(crate) fn svg_winding_rule(kind: NodeKind, rule: u8) -> WindingRule {
    if kind == NodeKind::SVGGeometryBox && rule == crate::css::css_enums::fill_rule::EVENODD {
        WindingRule::EvenOdd
    } else {
        WindingRule::Nonzero
    }
}

pub(crate) const fn supports_svg_masking(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SVGGraphicsBox
            | NodeKind::SVGGeometryBox
            | NodeKind::SVGTextBox
            | NodeKind::SVGTextPathBox
            | NodeKind::SVGImageBox
            | NodeKind::SVGMaskBox
            | NodeKind::SVGClipBox
            | NodeKind::SVGForeignObjectBox
    )
}
