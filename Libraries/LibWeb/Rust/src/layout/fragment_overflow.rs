/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::cow_map::CowMap;
use crate::css::css_enums::{direction, overflow, positioning, writing_mode};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::display::FfiDisplay;
use crate::layout::LayoutNodeArena;
use crate::layout::fragment_tree::{Fragment, FragmentLink, OuterLinks, SvgPayload};
use crate::layout::geometry::{Frame, Side, Sides};
use crate::layout::inline_content::{InlineContent, PhysicalPlane};
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts::{self, NodeShape};
use crate::layout::svg_formatting_context::SvgGeometry;
use crate::layout::used_transform::TransformGeometry;
use crate::layout::used_values::{FfiCssPixelPoint, FfiCssPixelSize};
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintRow};
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::scrollable_overflow::{PhysicalOverflowDirections, physical_overflow_directions_of_style};
use crate::painting::visual_context::node_values;
use crate::painting::{node_painting, scroll_snap, style_queries};
use libgfx_rust::AffineTransform;
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FragmentScrollableOverflow {
    pub(crate) rect_relative_to_padding_box: CssPixelRect,
    pub(crate) has_scrollable_overflow: bool,
}

impl FragmentScrollableOverflow {
    fn padding_box_only(padding_box: CssPixelRect) -> Self {
        Self {
            rect_relative_to_padding_box: padding_box,
            has_scrollable_overflow: false,
        }
    }
}

fn inflated_by(rect: CssPixelRect, sides: Sides) -> CssPixelRect {
    if sides == Sides::default() {
        return rect;
    }
    rect.inflated(sides.top, sides.right, sides.bottom, sides.left)
}

/// The physical border box of `fragment` around its physical content box `content_box`.
pub(crate) fn physical_border_box_around(content_box: CssPixelRect, fragment: &Fragment) -> CssPixelRect {
    inflated_by(
        inflated_by(content_box, fragment.sides.padding),
        fragment.sides.border_box_edges(),
    )
}

struct BoxesRelativeToOwnPaddingBox {
    content_size: FfiCssPixelSize,
    padding_box: CssPixelRect,
    content_box: CssPixelRect,
}

impl BoxesRelativeToOwnPaddingBox {
    fn of(fragment: &Fragment) -> Self {
        let content_size = fragment.sides.content_size;
        let padding = fragment.sides.padding;
        let content_box = CssPixelRect::new(padding.left, padding.top, content_size.width, content_size.height);
        let padding_box = inflated_by(content_box, padding);
        Self {
            content_size,
            padding_box,
            content_box,
        }
    }
}

struct ContainedBoxesRelativeToContainerPaddingBox {
    content_box: CssPixelRect,
    padding_box: CssPixelRect,
    border_box: CssPixelRect,
}

impl ContainedBoxesRelativeToContainerPaddingBox {
    fn of(link: &FragmentLink, container: &BoxesRelativeToOwnPaddingBox) -> Self {
        let fragment = &link.fragment;
        let content_box = CssPixelRect::from_location_and_size(link.offset.into(), fragment.sides.content_size.into())
            .translated_by(container.content_box.location());
        let padding_box = inflated_by(content_box, fragment.sides.padding);
        Self {
            content_box,
            padding_box,
            border_box: inflated_by(padding_box, fragment.sides.border_box_edges()),
        }
    }
}

struct ContainedBoxTransformGeometry<'boxes> {
    contained: &'boxes ContainedBoxesRelativeToContainerPaddingBox,
    container: &'boxes BoxesRelativeToOwnPaddingBox,
    container_border: Sides,
    svg: Option<&'boxes SvgPayload>,
}

impl TransformGeometry for ContainedBoxTransformGeometry<'_> {
    fn content_box(&self) -> CssPixelRect {
        self.contained.content_box
    }

    fn border_box(&self) -> CssPixelRect {
        self.contained.border_box
    }

    fn scrollable_overflow_rect(&self) -> Option<CssPixelRect> {
        None
    }

    fn svg_geometry(&self) -> Option<SvgGeometry> {
        self.svg.map(|svg| svg.geometry)
    }

    fn containing_block_box(&self, coord_box: u16) -> CssPixelRect {
        use crate::css::css_enums::keyword;
        match coord_box {
            keyword::CONTENT_BOX | keyword::FILL_BOX => self.container.content_box,
            keyword::PADDING_BOX => self.container.padding_box,
            _ => inflated_by(self.container.padding_box, self.container_border),
        }
    }

    fn svg_additional_element_transform(&self) -> Option<AffineTransform> {
        self.svg?.facts.additional_element_transform.map(Into::into)
    }
}

fn contained_links(fragment: &Fragment) -> impl Iterator<Item = &FragmentLink> {
    let node = fragment.node;
    fragment.children.iter().flat_map(move |link| {
        let outer_links = (link.fragment.outer_links != OuterLinks::None)
            .then_some(&link.fragment.children)
            .into_iter()
            .flatten()
            .filter(move |outer_link| outer_link.placement.containing_block == node);
        (link.placement.containing_block == node)
            .then_some(link)
            .into_iter()
            .chain(outer_links)
    })
}

pub(crate) fn include_links_held_beside_their_containing_blocks(
    arena: &LayoutNodeArena,
    run_root: NodeSlotId,
    links: &mut [FragmentLink],
) {
    let mut held_beside: crate::fast_hash::FastMap<NodeSlotId, smallvec::SmallVec<[usize; 2]>> = Default::default();
    for (index, link) in links.iter().enumerate() {
        if !link.placement.containing_block.is_invalid() && link.placement.containing_block != run_root {
            held_beside
                .entry(link.placement.containing_block)
                .or_default()
                .push(index);
        }
    }
    for index in 0..links.len() {
        let Some(held_beside_indices) = held_beside.get(&links[index].fragment.node) else {
            continue;
        };
        let fragment = &links[index].fragment;
        let overflow = scrollable_overflow_of(
            arena,
            fragment,
            contained_links(fragment).chain(held_beside_indices.iter().map(|&held| &links[held])),
        );
        if overflow != fragment.scrollable_overflow {
            links[index].fragment = std::sync::Arc::new(fragment.with_scrollable_overflow(overflow));
        }
    }
}

fn hidden_content_is_scrollable_overflow(
    arena: &LayoutNodeArena,
    fragment_being_built: &Fragment,
    hidden_box: NodeSlotId,
) -> bool {
    let mut ancestor = arena.node_parent_if_live(hidden_box);
    while let Some(node) = ancestor {
        if node == fragment_being_built.node {
            if fragment_being_built.line_clamp.has_line_clamp_point() {
                return fragment_being_built.line_clamp.clamped_content_is_scrollable_overflow();
            }
        } else if let Some(keeps_clamped_content) = line_clamp_container_keeps_clamped_content_scrollable(arena, node) {
            return keeps_clamped_content;
        }
        ancestor = arena.node_parent_if_live(node);
    }
    false
}

fn line_clamp_container_keeps_clamped_content_scrollable(arena: &LayoutNodeArena, node: NodeSlotId) -> Option<bool> {
    use crate::css::css_enums::continue_value;
    let style = arena.node_style_if_live(node)?;
    let computed_continue = style.continue_();
    // AD-HOC: Content after the clamp point of a vertical -webkit-box stays scrollable overflow, matching other engines.
    let is_vertical_webkit_box = super::block_formatting_context::is_vertical_webkit_box(style);
    let is_line_clamp_container = (computed_continue == continue_value::COLLAPSE
        || (computed_continue == continue_value::_WEBKIT_LEGACY && is_vertical_webkit_box))
        && !node_facts::node_lays_out_in_columns(arena.data(node), style);
    is_line_clamp_container.then_some(is_vertical_webkit_box)
}

struct InlineBoxUnions {
    padding_box: CssPixelRect,
    border_box: CssPixelRect,
}

/// The preserved spaces that lines end in and that hang if they don't fit.
struct HangingSpaces<'a> {
    plane: &'a PhysicalPlane<'a>,
    content: &'a InlineContent,
    content_size: FfiCssPixelSize,
    /// The fragments that end in such spaces, in order, and the inline size of the spaces in each.
    fragments: Vec<(u32, CssPixels)>,
}

impl<'a> HangingSpaces<'a> {
    fn of(plane: &'a PhysicalPlane<'a>, content: &'a InlineContent, content_size: FfiCssPixelSize) -> Self {
        let zero = CssPixels::default();
        let mut fragments = Vec::new();
        for line in &content.lines {
            let mut remaining = line.hanging_preserved_space_inline_size;
            if remaining <= zero {
                continue;
            }
            let first_on_line = fragments.len();
            for index in (line.first_fragment..line.first_fragment + line.fragment_count).rev() {
                let fragment = &content.fragments[index as usize];
                let inline_size = remaining.min(fragment.inline_length);
                if fragment.is_text_overflow_ellipsis || inline_size <= zero {
                    continue;
                }
                fragments.push((index, inline_size));
                remaining -= inline_size;
                if remaining <= zero {
                    break;
                }
            }
            fragments[first_on_line..].reverse();
        }
        Self {
            plane,
            content,
            content_size,
            fragments,
        }
    }

    /// `rect`, which is relative to the content box and holds the fragments of `fragment_indices` on the line, without
    /// what the spaces in them let hang out of the content box. `relpos_delta` is how far relative positioning moved
    /// `rect` itself.
    fn without_overflow(
        &self,
        rect: CssPixelRect,
        relpos_delta: FfiCssPixelPoint,
        line_index: u32,
        fragment_indices: impl Iterator<Item = u32>,
    ) -> CssPixelRect {
        // https://drafts.csswg.org/css-text-3/#hanging
        // An overflowing hanging glyph should typically be considered ink overflow so as to avoid creating unnecessary
        // scrollbars
        if self.fragments.is_empty() {
            return rect;
        }
        let mut hanging = CssPixels::default();
        for index in fragment_indices {
            if let Ok(position) = self.fragments.binary_search_by_key(&index, |&(index, _)| index) {
                hanging += self.fragments[position].1;
            }
        }
        if hanging <= CssPixels::default() {
            return rect;
        }
        let delta = self.plane.delta(relpos_delta);
        let line = &self.content.lines[line_index as usize];
        let line_end = if line.direction == direction::RTL {
            Side::Left
        } else {
            Side::Right
        };
        // NB: Relative positioning moves the spaces after they were cut off at the edge of the content box. What holds
        //     nothing but such spaces past that edge ends up empty, at the edge.
        let cut = |start: CssPixels, end: CssPixels, content_edge: CssPixels| {
            let end_without_spaces = end - hanging;
            let end = if end_without_spaces > start {
                end.min(content_edge.max(end_without_spaces))
            } else {
                end.min(content_edge)
            };
            (start.min(end), end)
        };
        let (mut left, mut right) = (rect.left(), rect.right());
        let (mut top, mut bottom) = (rect.top(), rect.bottom());
        match Frame::of(self.content.writing_mode).physical_side(line_end) {
            Side::Right => (left, right) = cut(left, right, self.content_size.width + delta.x),
            Side::Bottom => (top, bottom) = cut(top, bottom, self.content_size.height + delta.y),
            Side::Left => {
                let (start, end) = cut(-right, -left, -delta.x);
                (left, right) = (-end, -start);
            }
            Side::Top => {
                let (start, end) = cut(-bottom, -top, -delta.y);
                (top, bottom) = (-end, -start);
            }
        }
        CssPixelRect::new(left, top, right - left, bottom - top)
    }
}

fn inline_box_unions(
    plane: &PhysicalPlane<'_>,
    content: &InlineContent,
    link: &FragmentLink,
    hanging_spaces: &HangingSpaces<'_>,
    content_origin: CssPixelPoint,
) -> Option<InlineBoxUnions> {
    let padding_widths = link.fragment.sides.padding;
    let border_widths = link.fragment.sides.border;
    let unite = |union: &mut Option<CssPixelRect>, rect: CssPixelRect| match union {
        None => *union = Some(rect),
        Some(_) if rect.is_empty() => {}
        Some(current) if current.is_empty() => *current = rect,
        Some(current) => current.unite(rect),
    };
    let mut padding_union = None;
    let mut border_union = None;
    for &piece_index in content.inline_boxes.piece_indices_of(link.fragment.node) {
        let piece = &content.inline_box_pieces[piece_index as usize];
        // An interrupting block's placeholder records inline geometry; the block supplies its own overflow.
        if piece.is_geometry_only_placeholder && piece.fragment_count != 0 {
            continue;
        }
        let border_rect = hanging_spaces.without_overflow(
            plane.piece_border_box_rect(piece),
            piece.relpos_delta,
            piece.line_index,
            piece.fragment_indices(),
        );
        if piece.is_geometry_only_placeholder {
            let padding_rect = inflated_by(border_rect, padding_widths);
            unite(&mut padding_union, padding_rect);
            unite(&mut border_union, inflated_by(padding_rect, border_widths));
            continue;
        }
        let physical_piece = crate::layout::inline_content::InlineBoxPieceRecord {
            present_edges: plane.piece_present_edges(piece),
            ..piece.clone()
        };
        unite(
            &mut padding_union,
            physical_piece.shrunken_by_present_edges(border_rect, border_widths.into()),
        );
        unite(&mut border_union, border_rect);
    }
    Some(InlineBoxUnions {
        padding_box: padding_union?.translated_by(content_origin),
        border_box: border_union?.translated_by(content_origin),
    })
}

/// Later updates can include links held beside their containing block, even if the
/// fragment itself has no children. Only skip the calculation when building the fragment.
pub(crate) fn initial_scrollable_overflow(arena: &LayoutNodeArena, fragment: &Fragment) -> FragmentScrollableOverflow {
    if fragment.children.is_empty()
        && fragment.line_data.is_none()
        && fragment.payload.is_none()
        && !fragment.line_clamp.has_line_clamp_point()
    {
        return FragmentScrollableOverflow::padding_box_only(BoxesRelativeToOwnPaddingBox::of(fragment).padding_box);
    }
    scrollable_overflow_of(arena, fragment, contained_links(fragment))
}

// https://drafts.csswg.org/css-overflow-3/#scrollable-overflow-calculation
fn scrollable_overflow_of<'link>(
    arena: &LayoutNodeArena,
    fragment: &Fragment,
    contained_links: impl Iterator<Item = &'link FragmentLink>,
) -> FragmentScrollableOverflow {
    scrollable_overflow_and_in_flow_area_of(arena, fragment, contained_links).0
}

/// The scrollable containing block of the scroll container `fragment`, whose content is laid out but for its absolutely
/// positioned boxes, relative to its padding box: at least that, and as far as the padding around its in-flow and floated
/// content reaches.
/// https://drafts.csswg.org/css-position-4/#scrollable-containing-block
pub(crate) fn scrollable_containing_block_of(arena: &LayoutNodeArena, fragment: &Fragment) -> CssPixelRect {
    let own = BoxesRelativeToOwnPaddingBox::of(fragment);
    let (_, in_flow_area) = scrollable_overflow_and_in_flow_area_of(arena, fragment, contained_links(fragment));
    let Some(in_flow_area) = in_flow_area else {
        return own.padding_box;
    };
    let mut rect = own.padding_box;
    rect.unite(in_flow_area);
    let directions = GeometryRead::node(arena, fragment.node)
        .and_then(|row| row.style())
        .map_or_else(Default::default, physical_overflow_directions_of_style);
    without_unreachable_region(rect, own.padding_box, directions)
}

/// The scrollable overflow of `fragment`, and for a scroll container the padding around its in-flow and floated content.
fn scrollable_overflow_and_in_flow_area_of<'link>(
    arena: &LayoutNodeArena,
    fragment: &Fragment,
    contained_links: impl Iterator<Item = &'link FragmentLink>,
) -> (FragmentScrollableOverflow, Option<CssPixelRect>) {
    let node = fragment.node;
    let own = BoxesRelativeToOwnPaddingBox::of(fragment);
    let Some(row) = GeometryRead::node(arena, node) else {
        return (FragmentScrollableOverflow::padding_box_only(own.padding_box), None);
    };
    let kind = row.kind();
    let style = row.style();

    // Replaced SVG viewports clip their content, and a box that skips its contents has none to scroll over, even where a
    // script had them laid out.
    if kind == NodeKind::SVGSVGBox || row.skips_contents() {
        return (FragmentScrollableOverflow::padding_box_only(own.padding_box), None);
    }

    let box_is_scroll_container = node_facts::kind_and_style_make_scroll_container(kind, style);
    let line_clamp = fragment.line_clamp;
    let line_clamp_clip = (line_clamp.has_line_clamp_point() && !line_clamp.clamped_content_is_scrollable_overflow())
        .then(|| {
            Frame::of(style.map_or(writing_mode::HORIZONTAL_TB, |style| style.writing_mode()))
                .half_plane_before_block_end(own.content_size)
                .translated_by(own.content_box.location())
        });
    let clip_in_flow = |rect: CssPixelRect| line_clamp_clip.map_or(rect, |clip| rect.intersected(clip));
    let overflow_directions = style.map_or_else(Default::default, physical_overflow_directions_of_style);

    // The scrollable overflow area of a box is the union of:

    // - Its own padding box.
    let mut scrollable_overflow_rect = own.padding_box;
    let mut in_flow_and_floated_content_bounds = own.content_box;

    // - All line boxes it directly contains.
    let line_content = fragment
        .line_data
        .as_deref()
        .filter(|_| node_painting::has_lines(arena, node));
    let plane = line_content.map(|content| PhysicalPlane::of(content, own.content_size));
    let hanging_spaces = line_content
        .zip(plane.as_ref())
        .map(|(content, plane)| HangingSpaces::of(plane, content, own.content_size));
    if let (Some(content), Some(plane), Some(hanging_spaces)) = (line_content, &plane, &hanging_spaces) {
        let origin = own.content_box.location();
        // A block that interrupts inline layout contributes through its own transformed box. Its line record and
        // inline fragments describe its untransformed position, not an additional CSS line box.
        let line_rects = content
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.has_block_level_box)
            .map(|(index, line)| {
                hanging_spaces.without_overflow(
                    plane.rect(line.rect),
                    FfiCssPixelPoint::default(),
                    index as u32,
                    line.first_fragment..line.first_fragment + line.fragment_count,
                )
            });
        let elided_content_rects = content.elided_content_rects().iter().map(|&(_, rect)| plane.rect(rect));
        let lines_after_clamp_point = content.lines_after_clamp_point_rect().map(|rect| plane.rect(rect));
        for line_rect in line_rects.chain(elided_content_rects).chain(lines_after_clamp_point) {
            let line_rect = line_rect.translated_by(origin);
            scrollable_overflow_rect.unite(line_rect);
            if box_is_scroll_container {
                in_flow_and_floated_content_bounds.unite_horizontally(line_rect);
                in_flow_and_floated_content_bounds.unite_vertically(line_rect);
            }
        }
        for (index, text_fragment) in content.fragments.iter().enumerate() {
            if content.lines[text_fragment.line_index as usize].has_block_level_box {
                continue;
            }
            let whole_rect = plane.fragment_rect(text_fragment);
            let mut fragment_rect = hanging_spaces.without_overflow(
                whole_rect,
                text_fragment.relpos_delta,
                text_fragment.line_index,
                std::iter::once(index as u32),
            );
            // NB: A caret among spaces that hang out of the text control stays at its edge.
            if fragment_rect == whole_rect
                && arena.node_is_in_focused_text_control(text_fragment.layout_node)
                && let Some(style_source_style) = arena.node_style_if_live(text_fragment.style_source)
            {
                // NB: Reserve one pixel of reachable inline-axis overflow for an end-of-line caret. This keeps the
                //     caret at its insertion position while allowing a text control to scroll the painted bar fully
                //     into view, matching the caret overflow accounted for by other engines.
                let one = CssPixels::from_integer(1);
                if style_source_style.writing_mode() == writing_mode::HORIZONTAL_TB {
                    if style_source_style.inline_axis_is_reverse() {
                        fragment_rect.set_left(fragment_rect.left() - one);
                    } else {
                        fragment_rect.set_right(fragment_rect.right() + one);
                    }
                } else if style_source_style.inline_axis_is_reverse() {
                    fragment_rect.set_top(fragment_rect.top() - one);
                } else {
                    fragment_rect.set_bottom(fragment_rect.bottom() + one);
                }
            }
            fragment_rect = clip_in_flow(fragment_rect.translated_by(origin));
            scrollable_overflow_rect.unite(fragment_rect);
            if box_is_scroll_container {
                in_flow_and_floated_content_bounds.unite(fragment_rect);
            }
        }
    }

    // https://drafts.csswg.org/css-grid-2/#overflow
    // The grid is also included in a grid container's scrollable overflow region.
    // INTEROP: Blink only does this when the grid container is a scroll container, so the grid does not reach the
    //          scrollable overflow of its ancestors.
    if box_is_scroll_container && let Some(tracks) = fragment.grid().and_then(|grid| grid.used_tracks.as_ref()) {
        let grid_area = tracks
            .frame
            .rect_to_physical(tracks.grid_area, own.content_size)
            .translated_by(own.content_box.location());
        // NB: A grid with tracks in one axis only, e.g. columns but no rows, still reaches the overflow in that axis.
        if grid_area.width > CssPixels::default() {
            scrollable_overflow_rect.unite_horizontally(grid_area);
            in_flow_and_floated_content_bounds.unite_horizontally(grid_area);
        }
        if grid_area.height > CssPixels::default() {
            scrollable_overflow_rect.unite_vertically(grid_area);
            in_flow_and_floated_content_bounds.unite_vertically(grid_area);
        }
    }

    // - The border boxes of all boxes for which it is the containing block and whose border boxes are positioned not
    //   wholly within its unreachable scrollable overflow region (if any),
    //   FIXME: accounting for transforms by projecting each box onto the plane of the element that establishes its
    //          3D rendering context. [CSS3-TRANSFORMS]
    // Border boxes with zero area do not affect the scrollable overflow area.
    let has_reachable_area = |rect: CssPixelRect| {
        if rect.is_empty() {
            return false;
        }
        if !box_is_scroll_container {
            return true;
        }
        let reaches_x = if overflow_directions.horizontal_axis_is_positive {
            rect.right() > own.padding_box.x
        } else {
            rect.x < own.padding_box.right()
        };
        let reaches_y = if overflow_directions.vertical_axis_is_positive {
            rect.bottom() > own.padding_box.y
        } else {
            rect.y < own.padding_box.bottom()
        };
        reaches_x && reaches_y
    };
    let container_inline_axis_is_horizontal =
        style.is_none_or(|style| style.writing_mode() == writing_mode::HORIZONTAL_TB);
    let container_frame = Frame::of(style.map_or(writing_mode::HORIZONTAL_TB, |style| style.writing_mode()));
    for link in contained_links {
        let child = &link.fragment;
        let child_node = child.node;
        let Some(child_row) = GeometryRead::node(arena, child_node) else {
            continue;
        };
        // NB: The SVG boxes a box outside SVG content contains are those of an SVG resource it references.
        // OPTIMIZATION: The content of an inline box without border and padding reaches as far as the box does.
        let sides = &child.sides;
        let is_inline_box_larger_than_its_content = child_row.kind() == NodeKind::InlineNode
            && (sides.border != Default::default() || sides.padding != Default::default());
        if (!node_facts::kind_is_box(child_row.kind()) && !is_inline_box_larger_than_its_content)
            || node_facts::kind_is_svg_box(child_row.kind())
        {
            continue;
        }

        let child_style = child_row.style();
        let child_position = child_style.map_or(positioning::STATIC, |style| style.position());
        let child_is_absolutely_positioned = matches!(child_position, positioning::ABSOLUTE | positioning::FIXED);

        // https://drafts.csswg.org/css-position/#fixed-positioning-containing-block
        // [..] As a result, parts of fixed-positioned boxes that extend outside the layout viewport/page area
        //      cannot be scrolled to and will not print.
        // FIXME: Properly establish the fixed positioning containing block for `position: fixed`
        // NB: So is the snapshot containing block of a ::view-transition.
        //     https://drafts.csswg.org/css-view-transitions-1/#snapshot-containing-block
        if child_position == positioning::FIXED
            || child_row.dom_paint_facts() & crate::layout::node_data::DomPaintFact::ViewTransitionLayer as u8 != 0
        {
            continue;
        }
        if link.placement.is_invisible_for_line_clamp()
            && !hidden_content_is_scrollable_overflow(arena, fragment, child_node)
        {
            continue;
        }

        let child_has_css_transform =
            child_style.is_some_and(|style| style_queries::has_css_transform(arena, child_node, style));
        let child_flags = child_row.flags();
        let child_is_flex_or_grid_item = child_flags & (NodeFlag::IsFlexItem as u32 | NodeFlag::IsGridItem as u32) != 0;
        let child_is_floating = !child_is_flex_or_grid_item && child_style.is_some_and(|style| style.is_floating());
        let child_display = child_style.map_or_else(FfiDisplay::block, |style| style.display());
        let child_is_fragmented_inline = child_row.is_fragmented_inline();

        let mut contained = ContainedBoxesRelativeToContainerPaddingBox::of(link, &own);
        if child_is_fragmented_inline {
            let (Some(content), Some(plane), Some(hanging_spaces)) = (line_content, &plane, &hanging_spaces) else {
                continue;
            };
            let Some(unions) = inline_box_unions(plane, content, link, hanging_spaces, own.content_box.location())
            else {
                continue;
            };
            contained.padding_box = unions.padding_box;
            contained.border_box = unions.border_box;
        }
        let untransformed_child_border_box = contained.border_box;
        // NB: Collect normal-flow bounds before filtering visible overflow, which relative positioning can move
        //     wholly before the scroll origin.
        let child_is_in_flow = !(child_is_floating || child_is_absolutely_positioned);
        if box_is_scroll_container && (child_is_in_flow || child_is_floating) {
            let mut normal_flow_border_box = untransformed_child_border_box;
            if child_position == positioning::RELATIVE {
                let inset = link.placement.insets();
                normal_flow_border_box = normal_flow_border_box.translated(-inset.left, -inset.top);
            }
            // INTEROP: The edges of in-flow and floated content, after which the container's end padding comes,
            //          are those of the margin boxes of block-level boxes, flex items and grid items, as in Blink:
            //          with their computed margins, auto counting as zero, and where they are laid out before
            //          relative positioning. Toward the end of the scrollable overflow a negative margin counts,
            //          but no further than the size of the box; toward its start, it does not.
            let child_is_block_level = child_is_flex_or_grid_item || !child_display.is_inline_outside();
            let content_box = match child_style {
                Some(style) if child_is_block_level || child_row.is_atomic_inline() => {
                    let border_box = normal_flow_border_box;
                    let margin = &style.surround().margin;
                    let basis = if container_inline_axis_is_horizontal {
                        own.content_size.width
                    } else {
                        own.content_size.height
                    };
                    let zero = CssPixels::from_raw(0);
                    // NB: An atomic inline's inline margins contribute even when its line box has zero area.
                    //     Its block-axis margins are already accounted for by the line box.
                    let (left, right) = if child_is_block_level || container_inline_axis_is_horizontal {
                        (margin.left.to_px(basis), margin.right.to_px(basis))
                    } else {
                        (zero, zero)
                    };
                    let (top, bottom) = if child_is_block_level || !container_inline_axis_is_horizontal {
                        (margin.top.to_px(basis), margin.bottom.to_px(basis))
                    } else {
                        (zero, zero)
                    };
                    // NB: Past the block end of a box in the flow of a block container, the margin that counts is
                    //     what that flow collapsed there, not the box's own: The margins of the box's contents that
                    //     collapse through its block end count too, and those that collapse through the box itself
                    //     count once.
                    let [top, right, bottom, left] = match link.placement.block_end_margin_collapsed_in_flow() {
                        Some(block_end_margin) => {
                            let mut margins = [top, right, bottom, left];
                            margins[container_frame.physical_side(Side::Bottom) as usize] = block_end_margin;
                            margins
                        }
                        None => [top, right, bottom, left],
                    };
                    let (left, right) = if overflow_directions.horizontal_axis_is_positive {
                        (left.max(zero), right.max(-border_box.width))
                    } else {
                        (left.max(-border_box.width), right.max(zero))
                    };
                    let (top, bottom) = if overflow_directions.vertical_axis_is_positive {
                        (top.max(zero), bottom.max(-border_box.height))
                    } else {
                        (top.max(-border_box.height), bottom.max(zero))
                    };
                    border_box.inflated(top, right, bottom, left)
                }
                _ => normal_flow_border_box,
            };
            // NB: Empty boxes still contribute their extents to the padding alignment bounds.
            in_flow_and_floated_content_bounds.unite_horizontally(content_box);
            in_flow_and_floated_content_bounds.unite_vertically(content_box);
        }

        // OPTIMIZATION: With normal-flow bounds accounted for, only the border box and scrollable overflow
        //               can extend the bounds. Clipping can only shrink them, but a transform can move them.
        let child_scrollable_overflow = child.scrollable_overflow.rect_relative_to_padding_box;
        let untransformed_child_scrollable_overflow = if child_is_fragmented_inline
            && child_scrollable_overflow == BoxesRelativeToOwnPaddingBox::of(child).padding_box
        {
            // NB: The fragment holds the size of an inline box on one line, which can be wider than any of its pieces.
            contained.padding_box
        } else {
            child_scrollable_overflow.translated_by(contained.padding_box.location())
        };
        if !child_has_css_transform
            && scrollable_overflow_rect.contains_rect(untransformed_child_border_box)
            && scrollable_overflow_rect.contains_rect(untransformed_child_scrollable_overflow)
        {
            continue;
        }

        let transform = child_has_css_transform
            .then(|| {
                node_values::compute_transform_against(
                    arena,
                    child_node,
                    &ContainedBoxTransformGeometry {
                        contained: &contained,
                        container: &own,
                        container_border: fragment.sides.border_box_edges(),
                        svg: child
                            .svg()
                            .filter(|_| style_queries::kind_is_svg_element_box(child_row.kind())),
                    },
                    1.0,
                )
            })
            .flatten()
            .map(|(transform, _is_invertible)| transform);
        let through_transform = |rect: CssPixelRect| {
            transform.as_ref().map_or(rect, |transform| {
                scroll_snap::map_rect_through_css_transform(transform.matrix, transform.origin, rect)
            })
        };
        let mut child_border_box = through_transform(untransformed_child_border_box);
        if !child_is_absolutely_positioned {
            child_border_box = clip_in_flow(child_border_box);
        }
        if has_reachable_area(child_border_box) {
            scrollable_overflow_rect.unite_horizontally(child_border_box);
            scrollable_overflow_rect.unite_vertically(child_border_box);
        }

        // - The scrollable overflow areas of all of the above boxes (including zero-area boxes and accounting for
        //   transforms as described above), provided they themselves have overflow: visible (i.e. do not themselves
        //   trap the overflow) and that scrollable overflow is not already clipped (e.g. by the clip property or the
        //   contain property).
        // Scrollable overflow is already clipped by the contain property.
        if child_style.is_some_and(|style| {
            style_queries::has_layout_containment(arena, child_node, style)
                || style_queries::has_paint_containment(arena, child_node, style)
        }) {
            continue;
        }

        let child_overflow_x = child_style.map_or(overflow::VISIBLE, |style| style.overflow_x());
        let child_overflow_y = child_style.map_or(overflow::VISIBLE, |style| style.overflow_y());
        if child_overflow_x == overflow::VISIBLE || child_overflow_y == overflow::VISIBLE {
            let mut child_scrollable_overflow = through_transform(untransformed_child_scrollable_overflow);
            if !child_is_absolutely_positioned {
                child_scrollable_overflow = clip_in_flow(child_scrollable_overflow);
            }
            if has_reachable_area(child_scrollable_overflow) {
                if child_overflow_x == overflow::VISIBLE {
                    scrollable_overflow_rect.unite_horizontally(child_scrollable_overflow);
                }
                if child_overflow_y == overflow::VISIBLE {
                    scrollable_overflow_rect.unite_vertically(child_scrollable_overflow);
                }
            }
        }
    }

    // FIXME: - The margin areas of grid item and flex item boxes for which the box establishes a containing block.

    // - Additional padding added to the scrollable overflow rectangle as necessary to enable scroll positions that
    //   satisfy the requirements of both place-content: start and place-content: end alignment.
    //
    // NOTE: This padding represents, within the scrollable overflow rectangle, the box’s own padding so that when its
    //       content is scrolled to its end, there is padding between the edge of its in-flow (or floated) content and
    //       the border edge of the box. It typically ends up being exactly the same size as the box's own padding,
    //       except in a few cases--such as when an out-of-flow positioned element, or the visible overflow of a
    //       descendent, has already increased the size of the scrollable overflow rectangle outside the conceptual
    //       “content edge” of the scroll container’s content.
    let mut in_flow_area = None;
    if box_is_scroll_container {
        // NB: The box's own padding surrounds its in-flow and floated content. Whatever of it falls inside the padding
        //     box, or in the unreachable scrollable overflow region, adds nothing. This matches Blink.
        let area = inflated_by(clip_in_flow(in_flow_and_floated_content_bounds), fragment.sides.padding);
        scrollable_overflow_rect.unite(area);
        in_flow_area = Some(area);
    }

    // The padding box starts at the origin. If no content expanded it, no edge can
    // extend into an unreachable region or need rounding back to the scrollport.
    if scrollable_overflow_rect == own.padding_box {
        return (
            FragmentScrollableOverflow::padding_box_only(own.padding_box),
            in_flow_area,
        );
    }

    // Additionally, due to Web-compatibility constraints (caused by authors exploiting legacy bugs to surreptitiously
    // hide content from visual readers but not search engines and/or speech output), UAs must clip any content in the
    // unreachable scrollable overflow region.
    //
    // https://drafts.csswg.org/css-overflow-3/#unreachable-scrollable-overflow-region
    // Unless otherwise adjusted (e.g. by content alignment [css-align-3]), the area beyond the scroll origin in either
    // axis is considered the unreachable scrollable overflow region: content rendered here is not accessible to the
    // reader, see § 2.2 Scrollable Overflow.
    scrollable_overflow_rect =
        without_unreachable_region(scrollable_overflow_rect, own.padding_box, overflow_directions);

    if box_is_scroll_container {
        scrollable_overflow_rect = without_overflow_that_rounds_away(
            scrollable_overflow_rect,
            own.padding_box,
            style.map_or(1.0, |style| f64::from(style.effective_zoom())),
        );
    }

    let overflow = FragmentScrollableOverflow {
        rect_relative_to_padding_box: scrollable_overflow_rect,
        has_scrollable_overflow: box_is_scroll_container && !own.padding_box.contains_rect(scrollable_overflow_rect),
    };
    (overflow, in_flow_area)
}

/// `rect` without what lies in the unreachable scrollable overflow region of a box with the padding box `padding_box`,
/// which scrolls toward `directions`.
fn without_unreachable_region(
    rect: CssPixelRect,
    padding_box: CssPixelRect,
    directions: PhysicalOverflowDirections,
) -> CssPixelRect {
    let left = if directions.horizontal_axis_is_positive {
        rect.x.max(padding_box.x)
    } else {
        rect.x
    };
    let top = if directions.vertical_axis_is_positive {
        rect.y.max(padding_box.y)
    } else {
        rect.y
    };
    let right = if directions.horizontal_axis_is_positive {
        rect.right()
    } else {
        rect.right().min(padding_box.right())
    };
    let bottom = if directions.vertical_axis_is_positive {
        rect.bottom()
    } else {
        rect.bottom().min(padding_box.bottom())
    };
    if left != rect.x || top != rect.y || right != rect.right() || bottom != rect.bottom() {
        let zero = CssPixels::from_raw(0);
        return CssPixelRect::new(left, top, (right - left).max(zero), (bottom - top).max(zero));
    }
    rect
}

/// `overflow` with each edge that passes `scrollport` by too little to change the scroll size, once both are unzoomed
/// and rounded to whole pixels, pulled back to the scrollport's edge. So, a fraction of a pixel of overflow leaves
/// nothing to scroll.
fn without_overflow_that_rounds_away(overflow: CssPixelRect, scrollport: CssPixelRect, zoom: f64) -> CssPixelRect {
    let rounds_away =
        |extent: CssPixels, size: CssPixels| extent.scaled(1.0 / zoom).round() <= size.scaled(1.0 / zoom).round();
    let mut left = overflow.left();
    let mut right = overflow.right();
    let mut top = overflow.top();
    let mut bottom = overflow.bottom();
    if right > scrollport.right() && rounds_away(right - scrollport.left(), scrollport.width) {
        right = scrollport.right();
    }
    if left < scrollport.left() && rounds_away(scrollport.right() - left, scrollport.width) {
        left = scrollport.left();
    }
    if bottom > scrollport.bottom() && rounds_away(bottom - scrollport.top(), scrollport.height) {
        bottom = scrollport.bottom();
    }
    if top < scrollport.top() && rounds_away(scrollport.bottom() - top, scrollport.height) {
        top = scrollport.top();
    }
    CssPixelRect::new(left, top, right - left, bottom - top)
}

/// The boxes whose committed links a box other than their containing block holds, by the containing block they were
/// committed with, which a containing block reads its own from without walking every other one's.
#[derive(Clone, Default)]
pub(crate) struct LinksHeldApartFromTheirContainingBlocks {
    containing_block_of: CowMap<NodeSlotId, NodeSlotId>,
    by_containing_block: CowMap<NodeSlotId, SmallVec<[NodeSlotId; 4]>>,
}

impl LinksHeldApartFromTheirContainingBlocks {
    fn insert(&mut self, node: NodeSlotId, containing_block: NodeSlotId) {
        match self.containing_block_of.insert(node, containing_block) {
            Some(previous) if previous == containing_block => return,
            Some(previous) => self.remove_from(previous, node),
            None => {}
        }
        self.by_containing_block
            .get_or_insert_with(containing_block, SmallVec::new)
            .push(node);
    }

    pub(super) fn remove(&mut self, node: NodeSlotId) {
        if let Some(containing_block) = self.containing_block_of.remove(&node) {
            self.remove_from(containing_block, node);
        }
    }

    fn remove_from(&mut self, containing_block: NodeSlotId, node: NodeSlotId) {
        let Some(nodes) = self.by_containing_block.get_mut(&containing_block) else {
            return;
        };
        if let Some(position) = nodes.iter().position(|held| *held == node) {
            nodes.swap_remove(position);
        }
        if nodes.is_empty() {
            self.by_containing_block.remove(&containing_block);
        }
    }

    fn held_apart_from(&self, containing_block: NodeSlotId) -> &[NodeSlotId] {
        self.by_containing_block
            .get(&containing_block)
            .map_or(&[], |nodes| nodes.as_slice())
    }

    fn is_empty(&self) -> bool {
        self.containing_block_of.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.containing_block_of.clear();
        self.by_containing_block.clear();
    }
}

impl LayoutNodeArena {
    pub(crate) fn request_fragment_overflow_recalculation(&mut self, node: NodeSlotId) {
        if !node.is_invalid() {
            self.scrollable_overflow.recalculation_requests.push(node);
        }
    }

    pub(crate) fn note_whether_link_is_held_apart_from_its_containing_block(
        &mut self,
        node: NodeSlotId,
        containing_block: NodeSlotId,
        is_held_apart: bool,
    ) {
        if is_held_apart {
            self.links_held_apart_from_their_containing_blocks
                .insert(node, containing_block);
            self.request_fragment_overflow_recalculation(containing_block);
        } else if !self.links_held_apart_from_their_containing_blocks.is_empty() {
            self.links_held_apart_from_their_containing_blocks.remove(node);
        }
    }

    pub(crate) fn request_fragment_overflow_recalculation_of_containing_block(&mut self, node: NodeSlotId) {
        if self.slot_is_live(node) && self.paintable_row_is_populated(node) {
            let containing_block = self.paintable_data(node).containing_block;
            self.request_fragment_overflow_recalculation(containing_block);
        }
    }

    fn committed_links_in_containing_block_fragment(
        &self,
        node: NodeSlotId,
        containing_block_fragment: u32,
    ) -> impl Iterator<Item = &FragmentLink> {
        let side_data = self.committed_side_data(node);
        let first = if side_data.containing_block_fragment == containing_block_fragment {
            self.paintable_rows
                .committed_fragment_link(node.slot_index(), node.generation())
        } else {
            None
        };
        first.into_iter().chain(
            side_data
                .box_fragments()
                .iter()
                .filter(move |fragment| fragment.containing_block_fragment == containing_block_fragment)
                .map(|fragment| &fragment.link),
        )
    }

    pub(crate) fn links_in_containing_block_fragment<'a>(
        &'a self,
        node: NodeSlotId,
        link: &'a FragmentLink,
        fragment_index: u32,
    ) -> impl Iterator<Item = &'a FragmentLink> {
        let holder_fragment = self
            .committed_link_holder(node)
            .map(|(holder, _)| holder)
            .filter(|&holder| self.slot_is_live(holder))
            .and_then(|holder| {
                self.paintable_rows
                    .committed_fragment_link(holder.slot_index(), holder.generation())
            })
            .map(|holder_link| &holder_link.fragment)
            .filter(|holder_fragment| holder_fragment.outer_links != OuterLinks::None);
        let held_apart = self.links_held_apart_from_their_containing_blocks.held_apart_from(node);
        let links_held_beside = holder_fragment
            .into_iter()
            .flat_map(|holder_fragment| holder_fragment.children.iter())
            .filter(move |held| held.placement.containing_block == node)
            .map(|held| held.fragment.node);
        let candidates = contained_links(&link.fragment)
            .map(|contained_link| contained_link.fragment.node)
            .chain(links_held_beside)
            .chain(held_apart.iter().copied());
        let mut met = crate::fast_hash::FastSet::default();
        candidates
            .filter(move |&candidate| {
                met.insert(candidate)
                    && self.slot_is_live(candidate)
                    && self.paintable_row_is_populated(candidate)
                    && self.paintable_data(candidate).containing_block == node
            })
            .flat_map(move |candidate| self.committed_links_in_containing_block_fragment(candidate, fragment_index))
    }

    fn recalculated_fragment_overflow(
        &self,
        node: NodeSlotId,
        link: &FragmentLink,
        fragment_index: u32,
    ) -> FragmentScrollableOverflow {
        let contained = self.links_in_containing_block_fragment(node, link, fragment_index);
        scrollable_overflow_of(self, &link.fragment, contained)
    }

    fn has_scrollable_overflow_in_any_fragment(&self, node: NodeSlotId) -> bool {
        self.with_committed_fragment_link(node, |link| {
            link.is_some_and(|link| link.fragment.scrollable_overflow.has_scrollable_overflow)
        }) || self
            .committed_side_data(node)
            .box_fragments()
            .iter()
            .any(|fragment| fragment.link.fragment.scrollable_overflow.has_scrollable_overflow)
    }

    fn recalculate_fragment_overflow_of(&mut self, node: NodeSlotId) -> bool {
        if !self.node_kind_if_live(node).is_some_and(node_facts::kind_is_box) {
            return false;
        }
        let Some(link) = self
            .paintable_rows
            .committed_fragment_link_cloned(node.slot_index(), node.generation())
        else {
            return false;
        };
        let had_scrollable_overflow = self.has_scrollable_overflow_in_any_fragment(node);
        let mut changed = false;
        let overflow = self.recalculated_fragment_overflow(node, &link, 0);
        if overflow != link.fragment.scrollable_overflow {
            let fragment = std::sync::Arc::new(link.fragment.with_scrollable_overflow(overflow));
            self.paintable_rows
                .replace_committed_fragment_link_keeping_its_geometry_epoch(
                    node.slot_index(),
                    node.generation(),
                    FragmentLink { fragment, ..link },
                );
            changed = true;
        }
        let box_fragments = self.committed_side_data(node).box_fragments.clone();
        if let Some(box_fragments) = box_fragments {
            let mut recalculated = (*box_fragments).clone();
            let mut any_changed = false;
            for (index, box_fragment) in recalculated.iter_mut().enumerate() {
                let overflow = self.recalculated_fragment_overflow(node, &box_fragment.link, index as u32 + 1);
                if overflow != box_fragment.link.fragment.scrollable_overflow {
                    box_fragment.link.fragment =
                        std::sync::Arc::new(box_fragment.link.fragment.with_scrollable_overflow(overflow));
                    any_changed = true;
                }
            }
            if any_changed {
                self.committed_side_data_mut(node).box_fragments = Some(std::sync::Arc::new(recalculated));
                changed = true;
            }
        }
        if changed {
            let has_scrollable_overflow = self.has_scrollable_overflow_in_any_fragment(node);
            self.scrollable_overflow.geometry_changed = true;
            self.note_scrollable_overflow_change(
                node,
                had_scrollable_overflow,
                has_scrollable_overflow,
                RowPaintChange::NONE,
            );
            self.note_scroll_offset_may_leave_range(node);
        }
        changed
    }

    fn tree_depth(&self, node: NodeSlotId) -> u32 {
        std::iter::successors(Some(node), |&ancestor| self.node_parent_if_live(ancestor)).count() as u32
    }

    pub(crate) fn recalculate_requested_fragment_overflow(&mut self) {
        if self.scrollable_overflow.recalculation_requests.is_empty() {
            return;
        }
        let requests = std::mem::take(&mut self.scrollable_overflow.recalculation_requests);
        let mut queued = crate::fast_hash::FastSet::default();
        let mut queue = std::collections::BinaryHeap::new();
        for node in requests {
            if self.slot_is_live(node) && queued.insert(node) {
                queue.push((self.tree_depth(node), node.index));
            }
        }
        while let Some((_, index)) = queue.pop() {
            let node = NodeSlotId { index };
            if !self.slot_is_live(node) || !self.paintable_row_is_populated(node) {
                continue;
            }
            if !self.recalculate_fragment_overflow_of(node) {
                continue;
            }
            let containing_block = self.paintable_data(node).containing_block;
            if !containing_block.is_invalid() && self.slot_is_live(containing_block) && queued.insert(containing_block)
            {
                queue.push((self.tree_depth(containing_block), containing_block.index));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::computed_values::ComputedLengthPercentageOrAuto;
    use crate::css::css_enums::overflow;
    use crate::css::style::layout_style::LayoutScratchStyle;
    use crate::css::style_value::RetainedStyleValueData;

    #[test]
    fn discarded_fragment_links_leave_the_containing_block_index() {
        let mut arena = LayoutNodeArena::new();
        let container = arena.allocate_for_test().slot;
        let cleared = arena.allocate_for_test().slot;
        let freed = arena.allocate_for_test().slot;
        for child in [cleared, freed] {
            arena.set_committed_fragment_link(child, FragmentLink::for_test(child), None);
            arena.note_whether_link_is_held_apart_from_its_containing_block(child, container, true);
        }
        assert_eq!(
            arena
                .links_held_apart_from_their_containing_blocks
                .held_apart_from(container),
            &[cleared, freed]
        );

        arena.clear_committed_fragment_link(cleared);
        assert_eq!(
            arena
                .links_held_apart_from_their_containing_blocks
                .held_apart_from(container),
            &[freed]
        );

        let main_thread = crate::stage::MainThread::for_test();
        arena.free_subtree(freed).tell_host(&main_thread);
        assert!(arena.links_held_apart_from_their_containing_blocks.is_empty());

        for row in [cleared, container] {
            arena.free_subtree(row).tell_host(&main_thread);
        }
    }

    #[test]
    fn overflow_percentage_margins_use_the_containing_blocks_inline_size() {
        for (mode, expected_bottom) in [
            (writing_mode::HORIZONTAL_TB, 260),
            (writing_mode::VERTICAL_LR, 310),
            (writing_mode::VERTICAL_RL, 310),
        ] {
            let mut arena = LayoutNodeArena::new();
            let container_style = LayoutScratchStyle::over_defaults(|style| {
                let box_values = style.box_mut();
                box_values.display = FfiDisplay::block();
                style.set_writing_mode(mode);
                style.set_overflow(overflow::AUTO, overflow::AUTO);
            });
            // SAFETY: The container's style outlives the child's.
            let child_style = LayoutScratchStyle::over(unsafe { container_style.style().view() }, |style| {
                style.surround_mut().margin.bottom =
                    ComputedLengthPercentageOrAuto::new(false, RetainedStyleValueData::percentage(50.0));
            });
            let root = arena.allocate_for_test().slot;
            arena.write_shape(root).set_kind(NodeKind::BlockContainer);
            let container = arena.allocate_for_test().slot;
            let child = arena.allocate_for_test().slot;
            for (node, style) in [(container, &container_style), (child, &child_style)] {
                arena.write_shape(node).set_kind(NodeKind::BlockContainer);
                arena.set_node_style(node, 0, Some(style.style()));
            }
            arena.insert_child(root, container, NodeSlotId::INVALID);
            arena.insert_child(container, child, NodeSlotId::INVALID);
            let mut container_link = FragmentLink::for_test(container);
            container_link.placement.containing_block = root;
            let fragment = std::sync::Arc::get_mut(&mut container_link.fragment).unwrap();
            fragment.sides.content_size.width = CssPixels::from_integer(100);
            fragment.sides.content_size.height = CssPixels::from_integer(200);
            fragment.sides.padding.bottom = CssPixels::from_integer(10);

            // The child link is held beside its containing block, so the initial fragment is empty.
            let initial = initial_scrollable_overflow(&arena, fragment);
            assert_eq!(initial, scrollable_overflow_of(&arena, fragment, std::iter::empty()));
            assert_eq!(
                initial.rect_relative_to_padding_box.bottom(),
                CssPixels::from_integer(210)
            );
            assert!(!initial.has_scrollable_overflow);
            fragment.scrollable_overflow = initial;

            let mut child_link = FragmentLink::for_test(child);
            let fragment = std::sync::Arc::get_mut(&mut child_link.fragment).unwrap();
            fragment.sides.content_size.width = CssPixels::from_integer(20);
            fragment.sides.content_size.height = CssPixels::from_integer(20);
            child_link.offset.y = CssPixels::from_integer(180).into();
            child_link.placement.containing_block = container;
            let mut links = [container_link, child_link];
            include_links_held_beside_their_containing_blocks(&arena, root, &mut links);
            let overflow = links[0].fragment.scrollable_overflow;
            assert!(overflow.has_scrollable_overflow);
            assert_eq!(
                overflow.rect_relative_to_padding_box.bottom(),
                CssPixels::from_integer(expected_bottom),
                "writing mode {mode}"
            );
            arena
                .free_subtree(root)
                .tell_host(&crate::stage::MainThread::for_test());
        }
    }
}
