/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a page is dark as it is, which is what force dark leaves alone.

use crate::css::css_enums;
use crate::css::css_pixels::CssPixelRect;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts::{NodeShape, kind_is_box};
use crate::layout::viewport_propagation::root_background_source;
use crate::painting::chrome_geometry::is_canvas_background_source;
use crate::painting::force_dark::canvas_is_already_dark;
use crate::painting::paint_order::order_for_painting;
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintRow};
use crate::painting::paintable_geometry::page_rect_or_default;
use crate::painting::record::paint::background_resolution::{background_samples, canvas_background_color};
use crate::painting::style_queries::{
    alters_what_it_paints, background_layers_have_image, effective_z_index, establishes_stacking_context,
    has_css_transform, is_positioned,
};
use libgfx_rust::Color;
use std::collections::VecDeque;

/// Whether most of the viewport shows a dark background, on a canvas whose own color is `canvas_color`.
///
/// Each point takes the topmost opaque background, or the canvas where no box covers it. A background image makes the
/// color underneath it unreliable, so its points don't count toward the dark majority.
pub(crate) fn visible_page_background_is_dark(arena: &LayoutNodeArena, canvas_color: Color) -> bool {
    let source = root_background_source(arena);
    let viewport = arena.layout_root();
    let rows = &arena.paintable_rows();

    // The root's and the body's backgrounds are already in the canvas color.
    let is_in_the_canvas_color = |node| is_canvas_background_source(rows, node, source);
    let paints_an_image = |node| rows.node_style_if_live(node).is_some_and(background_layers_have_image);
    let canvas_is_dark = canvas_is_already_dark(canvas_color.blend(canvas_background_color(rows, source)))
        && ![source.root_layout_node, source.body_layout_node]
            .into_iter()
            .any(|node| is_in_the_canvas_color(node) && paints_an_image(node));

    let mut samples = Samples {
        viewport: page_rect_or_default(rows, viewport).on_page(),
        dark: if canvas_is_dark { u64::MAX } else { 0 },
        backgrounds: Vec::new(),
    };
    let mut parents = VecDeque::from([viewport]);
    while let Some(parent) = parents.pop_front() {
        for node in rows.children(parent) {
            let Some(row) = rows.node(node) else { continue };
            let is_box = kind_is_box(row.kind());
            if !is_box && row.kind() != NodeKind::InlineNode {
                continue;
            }
            let Some(style) = row.style() else { continue };
            if style.effects().opacity != 1.0 || has_css_transform(rows, node, style) || alters_what_it_paints(style) {
                continue;
            }
            parents.push_back(node);
            if !is_box {
                continue;
            }
            let color = Color(style.background_color());
            if (color.alpha() == 255 || background_layers_have_image(style))
                && style.visibility() == css_enums::visibility::VISIBLE
                && !is_in_the_canvas_color(node)
            {
                samples.cover(rows, node, color);
            }
        }
    }
    samples.dark.count_ones() > 32
}

/// The points of the viewport, one to a bit, and what they show.
struct Samples {
    viewport: CssPixelRect,
    dark: u64,
    /// The boxes whose backgrounds show, each with the points it shows at, so that overlapping boxes only need one
    /// paint-order comparison.
    backgrounds: Vec<(NodeSlotId, u64)>,
}

impl Samples {
    fn cover(&mut self, rows: &impl PaintRead, node: NodeSlotId, color: Color) {
        let (color_samples, image_samples) = background_samples(rows, node, self.viewport);
        let mut samples = image_samples | if color.alpha() == 255 { color_samples } else { 0 };
        if samples == 0 {
            return;
        }
        self.backgrounds.retain_mut(|(covering, shown)| {
            if samples & *shown != 0 {
                if paints_after(rows, node, *covering) {
                    *shown &= !samples;
                } else {
                    samples &= !*shown;
                }
            }
            *shown != 0
        });
        if samples == 0 {
            return;
        }
        self.backgrounds.push((node, samples));
        self.dark &= !samples;
        if canvas_is_already_dark(color) {
            self.dark |= samples & !image_samples;
        }
    }
}

/// Whether `node` paints after `other`, which covers the same place.
///
/// Two boxes paint in the order of the boxes that stand for them in the closest stacking context or painting group they
/// share: by stack level, negative z-indices first, then the boxes that aren't positioned, then the positioned ones and
/// other stacking contexts by z-index, and in order-modified document order within a level. And a box paints after the
/// background of any group it's in.
fn paints_after(rows: &impl PaintRead, node: NodeSlotId, other: NodeSlotId) -> bool {
    let groups = box_and_painting_groups(rows, node);
    let other_groups = box_and_painting_groups(rows, other);
    if groups.contains(&other) {
        return true;
    }
    if other_groups.contains(&node) {
        return false;
    }
    let Some((stand_in, other_stand_in)) = children_of_closest_shared(&groups, &other_groups) else {
        return true;
    };
    let (level, other_level) = (stack_level(rows, stand_in), stack_level(rows, other_stand_in));
    if level != other_level {
        return level > other_level;
    }
    comes_later_in_order_modified_document_order(rows, stand_in, other_stand_in)
}

/// `node`, and the stacking contexts and painting groups it's in, from the innermost out.
///
/// A positioned box that isn't a stacking context paints the boxes in flow inside it along with itself, so it stands
/// for them, but not for the positioned boxes inside it.
fn box_and_painting_groups(rows: &impl PaintRead, node: NodeSlotId) -> Vec<NodeSlotId> {
    let mut groups = vec![node];
    let mut innermost = node;
    for ancestor in inclusive_ancestors(rows, node).skip(1) {
        let in_flow = !is_positioned(rows, innermost) && !establishes_stacking_context(rows, innermost);
        if establishes_stacking_context(rows, ancestor) || (in_flow && is_positioned(rows, ancestor)) {
            groups.push(ancestor);
            innermost = ancestor;
        }
    }
    groups
}

fn stack_level(rows: &impl PaintRead, node: NodeSlotId) -> (u8, i32) {
    match effective_z_index(rows, node) {
        Some(z_index) if z_index < 0 => (0, z_index),
        None if !is_positioned(rows, node) && !establishes_stacking_context(rows, node) => (1, 0),
        z_index => (2, z_index.unwrap_or(0)),
    }
}

/// https://drafts.csswg.org/css-display-3/#order-modified-document-order
fn comes_later_in_order_modified_document_order(rows: &impl PaintRead, node: NodeSlotId, other: NodeSlotId) -> bool {
    let ancestors: Vec<_> = inclusive_ancestors(rows, node).collect();
    let other_ancestors: Vec<_> = inclusive_ancestors(rows, other).collect();
    if other_ancestors.contains(&node) {
        return false;
    }
    let Some((child, other_child)) = children_of_closest_shared(&ancestors, &other_ancestors) else {
        return true;
    };
    let (order, other_order) = (order_for_painting(rows, child), order_for_painting(rows, other_child));
    if order != other_order {
        return order > other_order;
    }
    std::iter::successors(Some(other_child), |&sibling| rows.node_next_sibling_if_live(sibling))
        .any(|sibling| sibling == child)
}

fn inclusive_ancestors(rows: &impl PaintRead, node: NodeSlotId) -> impl Iterator<Item = NodeSlotId> {
    std::iter::successors(Some(node), |&node| rows.node_parent_if_live(node))
}

/// The entries right inside the closest entry that two chains, each from the innermost out, share. None where they
/// share no entry, or one of them starts at it.
fn children_of_closest_shared(chain: &[NodeSlotId], other: &[NodeSlotId]) -> Option<(NodeSlotId, NodeSlotId)> {
    let (index, other_index) = chain
        .iter()
        .enumerate()
        .find_map(|(index, entry)| Some((index, other.iter().position(|other| other == entry)?)))?;
    Some((
        *chain.get(index.checked_sub(1)?)?,
        *other.get(other_index.checked_sub(1)?)?,
    ))
}
