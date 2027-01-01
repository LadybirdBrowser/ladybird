/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums;
use crate::css::css_pixels::{CssPixelFraction, CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts::{self, NodeShape};
use crate::painting::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX;
use crate::painting::ffi::{FfiChromeMetrics, ScrollDirection};
use crate::painting::host::{FfiHitTestQueryCallbacks, RootBackgroundSource};
use crate::painting::paint_read::{PaintRead, PaintRow};
use crate::painting::paintable_data::PaintableFlag;
use crate::painting::paintable_geometry;
use crate::painting::record::RecordingInputs;
use crate::painting::space::{PagePoint, PageRect, Space};
use crate::painting::style_queries;
use libgfx_rust::Color;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarData {
    pub(crate) gutter_rect: CssPixelRect,
    pub(crate) thumb_rect: CssPixelRect,
    pub(crate) track_rect: CssPixelRect,
    pub(crate) thumb_travel_to_scroll_ratio: CssPixelFraction,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PhysicalAxes {
    pub(crate) horizontal: bool,
    pub(crate) vertical: bool,
}

impl PhysicalAxes {
    fn along(self, direction: ScrollDirection) -> bool {
        match direction {
            ScrollDirection::Horizontal => self.horizontal,
            ScrollDirection::Vertical => self.vertical,
        }
    }
}

fn primary_size(size: CssPixelSize, direction: ScrollDirection) -> CssPixels {
    match direction {
        ScrollDirection::Horizontal => size.width,
        ScrollDirection::Vertical => size.height,
    }
}

fn primary_offset(point: CssPixelPoint, direction: ScrollDirection) -> CssPixels {
    match direction {
        ScrollDirection::Horizontal => point.x,
        ScrollDirection::Vertical => point.y,
    }
}

struct AxisView<'r> {
    primary_offset: &'r mut CssPixels,
    primary_size: &'r mut CssPixels,
    secondary_offset: &'r mut CssPixels,
    secondary_size: &'r mut CssPixels,
}

fn axis_view(rect: &mut CssPixelRect, direction: ScrollDirection) -> AxisView<'_> {
    match direction {
        ScrollDirection::Horizontal => AxisView {
            primary_offset: &mut rect.x,
            primary_size: &mut rect.width,
            secondary_offset: &mut rect.y,
            secondary_size: &mut rect.height,
        },
        ScrollDirection::Vertical => AxisView {
            primary_offset: &mut rect.y,
            primary_size: &mut rect.height,
            secondary_offset: &mut rect.x,
            secondary_size: &mut rect.width,
        },
    }
}

pub(crate) fn is_chrome_mirrored(arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    arena.node_style_if_live(slot).is_some_and(|style| {
        let writing_mode = style.writing_mode();
        (writing_mode == css_enums::writing_mode::HORIZONTAL_TB && style.direction() == css_enums::direction::RTL)
            || writing_mode == css_enums::writing_mode::VERTICAL_RL
            || writing_mode == css_enums::writing_mode::SIDEWAYS_RL
    })
}

pub(crate) fn physical_resize_axes(arena: &impl PaintRead, slot: NodeSlotId) -> PhysicalAxes {
    let Some(style) = arena.node_style_if_live(slot) else {
        return PhysicalAxes::default();
    };
    let box_values = style.box_values();
    if box_values.resize == css_enums::resize::NONE {
        return PhysicalAxes::default();
    }
    if style.display().is_inline_outside() && style.display().is_flow_inside() {
        return PhysicalAxes::default();
    }

    let horizontal_writing_mode = style.writing_mode() == css_enums::writing_mode::HORIZONTAL_TB;
    let overflow_allows_resize =
        |overflow| overflow != css_enums::overflow::VISIBLE && overflow != css_enums::overflow::CLIP;
    PhysicalAxes {
        horizontal: overflow_allows_resize(style.overflow_x())
            && (box_values.resize == css_enums::resize::BOTH
                || box_values.resize == css_enums::resize::HORIZONTAL
                || (box_values.resize == css_enums::resize::INLINE && horizontal_writing_mode)
                || (box_values.resize == css_enums::resize::BLOCK && !horizontal_writing_mode)),
        vertical: overflow_allows_resize(style.overflow_y())
            && (box_values.resize == css_enums::resize::BOTH
                || box_values.resize == css_enums::resize::VERTICAL
                || (box_values.resize == css_enums::resize::INLINE && !horizontal_writing_mode)
                || (box_values.resize == css_enums::resize::BLOCK && horizontal_writing_mode)),
    }
}

pub(crate) fn has_resizer(arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    if !arena.paintable_row_is_populated(slot)
        || arena.node_kind_if_live(slot) == Some(NodeKind::Viewport)
        || arena.node_is_generated_for_pseudo_element(slot)
    {
        return false;
    }
    let axes = physical_resize_axes(arena, slot);
    axes.horizontal || axes.vertical
}

/// What a box does with a scroll that reaches the boundary of its scroll range, along each physical axis.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollBoundaryBehavior {
    /// The scroll is passed on to the scrollers around the box.
    pub(crate) chains_to_ancestors: PhysicalAxes,
    pub(crate) shows_overscroll_effect: PhysicalAxes,
}

// https://drafts.csswg.org/css-overscroll-1/#overscroll-behavior-properties
// NB: The viewport's own overscroll behavior is the one the layout pass propagated to it from the root element.
pub(crate) fn scroll_boundary_behavior(arena: &impl PaintRead, slot: NodeSlotId) -> ScrollBoundaryBehavior {
    let unrestricted = ScrollBoundaryBehavior {
        chains_to_ancestors: PhysicalAxes {
            horizontal: true,
            vertical: true,
        },
        shows_overscroll_effect: PhysicalAxes {
            horizontal: true,
            vertical: true,
        },
    };
    // An element that is not scroll container must accept but ignore the values of this property.
    let Some(row) = arena.node(slot) else {
        return unrestricted;
    };
    if !node_facts::kind_is_box(row.kind())
        || !node_facts::kind_and_style_make_scroll_container(row.kind(), row.style())
    {
        return unrestricted;
    }
    let Some(style) = row.style() else {
        return unrestricted;
    };

    use css_enums::overscroll_behavior::{AUTO, CHAIN, CONTAIN};
    let misc_interaction = style.misc_interaction();
    // contain: The element must not perform non-local boundary default actions such as scroll chaining. This value
    //          must not modify the behavior of how local boundary default actions should behave, such as showing any
    //          overscroll affordances.
    // none: This value implies the same behavior as contain and in addition this element must also not perform local
    //       boundary default actions such as showing any overscroll affordances.
    // chain: The element may perform non-local boundary default actions such as scroll chaining. However, the element
    //        must not perform local boundary default actions, such as showing any overscroll affordances.
    let chains = |value: u8| value == AUTO || value == CHAIN;
    let shows_overscroll_effect = |value: u8| value == AUTO || value == CONTAIN;
    ScrollBoundaryBehavior {
        chains_to_ancestors: PhysicalAxes {
            horizontal: chains(misc_interaction.overscroll_behavior_x),
            vertical: chains(misc_interaction.overscroll_behavior_y),
        },
        shows_overscroll_effect: PhysicalAxes {
            horizontal: shows_overscroll_effect(misc_interaction.overscroll_behavior_x),
            vertical: shows_overscroll_effect(misc_interaction.overscroll_behavior_y),
        },
    }
}

// A scroll container that keeps the scrolls along some axis to itself gets a scroll node even when it has nothing to
// scroll, so that the compositor stops passing a scroll on at it.
pub(crate) fn keeps_scrolls_along_some_axis(arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    let chains_to_ancestors = scroll_boundary_behavior(arena, slot).chains_to_ancestors;
    !chains_to_ancestors.horizontal || !chains_to_ancestors.vertical
}

// NB: The viewport's own overflow is the one the layout pass propagated to it, as applied to the viewport.
pub(crate) fn wheel_scrollable_axes(arena: &impl PaintRead, slot: NodeSlotId) -> PhysicalAxes {
    let Some(style) = arena.node_style_if_live(slot) else {
        return PhysicalAxes::default();
    };
    let allows_wheel_scrolling =
        |overflow| overflow == css_enums::overflow::AUTO || overflow == css_enums::overflow::SCROLL;
    let mut axes = PhysicalAxes {
        horizontal: allows_wheel_scrolling(style.overflow_x()),
        vertical: allows_wheel_scrolling(style.overflow_y()),
    };
    if !axes.horizontal && !axes.vertical {
        return axes;
    }

    let Some(scrollable_overflow) = paintable_geometry::page_scrollable_overflow_rect(arena, slot) else {
        return PhysicalAxes::default();
    };
    let scrollport = paintable_geometry::page_padding_box_rect(arena, slot);
    axes.horizontal &= scrollable_overflow.width() > scrollport.width();
    axes.vertical &= scrollable_overflow.height() > scrollport.height();
    axes
}

pub(crate) fn scroll_offset_bounds(arena: &impl PaintRead, slot: NodeSlotId) -> Option<(CssPixelPoint, CssPixelPoint)> {
    let overflow = paintable_geometry::page_scrollable_overflow_rect(arena, slot)?.on_page();
    let scrollport = paintable_geometry::page_padding_box_rect(arena, slot).on_page();
    let zero = CssPixels::from_raw(0);
    let minimum = CssPixelPoint::new(
        (overflow.left() - scrollport.left()).min(zero),
        (overflow.top() - scrollport.top()).min(zero),
    );
    let maximum = CssPixelPoint::new(
        (overflow.right() - scrollport.right()).max(zero),
        (overflow.bottom() - scrollport.bottom()).max(zero),
    );
    Some((minimum, maximum))
}

pub(crate) fn minimum_scroll_offset(arena: &impl PaintRead, slot: NodeSlotId) -> CssPixelPoint {
    scroll_offset_bounds(arena, slot).map_or(CssPixelPoint::default(), |(minimum, _)| minimum)
}

pub(crate) fn maximum_scroll_offset(arena: &impl PaintRead, slot: NodeSlotId) -> CssPixelPoint {
    scroll_offset_bounds(arena, slot).map_or(CssPixelPoint::default(), |(_, maximum)| maximum)
}

pub(crate) fn scrollbar_is_hidden(arena: &impl PaintRead, slot: NodeSlotId, direction: ScrollDirection) -> bool {
    let flag = match direction {
        ScrollDirection::Horizontal => PaintableFlag::HorizontalScrollbarHidden,
        ScrollDirection::Vertical => PaintableFlag::VerticalScrollbarHidden,
    };
    arena.paintable_data(slot).has_flag(flag)
}

pub(crate) struct ChromeGeometry<'a, Arena: PaintRead> {
    pub(crate) arena: &'a Arena,
    pub(crate) metrics: FfiChromeMetrics,
}

impl<'a, Arena: PaintRead> ChromeGeometry<'a, Arena> {
    pub(crate) fn for_recording(arena: &'a Arena, inputs: &RecordingInputs) -> Self {
        Self {
            arena,
            metrics: inputs.uncaptured.chrome_metrics,
        }
    }

    pub(crate) fn for_hit_test_query(arena: &'a Arena, callbacks: &FfiHitTestQueryCallbacks) -> Self {
        Self {
            arena,
            metrics: callbacks.chrome_metrics,
        }
    }

    fn wheel_scrollable_axes(&self, slot: NodeSlotId) -> PhysicalAxes {
        wheel_scrollable_axes(self.arena, slot)
    }

    pub(crate) fn page_resizer_rect(&self, slot: NodeSlotId) -> Option<PageRect> {
        if !has_resizer(self.arena, slot) {
            return None;
        }
        let padding_rect = paintable_geometry::page_padding_box_rect(self.arena, slot).on_page();
        let gripper_size = self.metrics.resize_gripper_size;
        let x = if is_chrome_mirrored(self.arena, slot) {
            padding_rect.x
        } else {
            padding_rect.right() - gripper_size
        };
        Some(PageRect::new(CssPixelRect::new(
            x,
            padding_rect.bottom() - gripper_size,
            gripper_size,
            gripper_size,
        )))
    }

    pub(crate) fn resizer_contains(&self, slot: NodeSlotId, point: PagePoint) -> bool {
        if !self.arena.paintable_row_is_populated(slot) {
            return false;
        }
        let Some(mut rect) = self.page_resizer_rect(slot).map(PageRect::on_page) else {
            return false;
        };
        let border = paintable_geometry::committed_border(self.arena, slot);
        if is_chrome_mirrored(self.arena, slot) {
            rect.x -= border.left;
            rect.width += border.left;
        } else {
            rect.width += border.right;
        }
        rect.height += border.bottom;
        rect.contains_point(point.on_page())
    }

    fn available_scrollbar_length(&self, slot: NodeSlotId, direction: ScrollDirection) -> CssPixels {
        if !self.arena.paintable_row_is_populated(slot) {
            return CssPixels::from_raw(0);
        }
        let mut length = primary_size(
            paintable_geometry::page_padding_box_rect(self.arena, slot).size(),
            direction,
        );
        let axes = self.wheel_scrollable_axes(slot);
        let other_axis_scrolls = match direction {
            ScrollDirection::Horizontal => axes.vertical,
            ScrollDirection::Vertical => axes.horizontal,
        };
        if has_resizer(self.arena, slot) {
            length -= self.metrics.resize_gripper_size;
        } else if other_axis_scrolls {
            length -= self.metrics.scroll_gutter_thickness;
        }
        length
    }

    pub(crate) fn page_scrollbar_rect(
        &self,
        slot: NodeSlotId,
        direction: ScrollDirection,
        with_gutter: bool,
    ) -> Option<PageRect> {
        if !self.arena.paintable_row_is_populated(slot) {
            return None;
        }
        let axes = self.wheel_scrollable_axes(slot);
        if !axes.along(direction) {
            return None;
        }
        let style = self.arena.node_style_if_live(slot)?;
        if style.misc_interaction().scrollbar_width == css_enums::scrollbar_width::NONE {
            return None;
        }

        let metrics = self.metrics;
        let adjusting_for_resizer = has_resizer(self.arena, slot);
        let mirrored = is_chrome_mirrored(self.arena, slot);
        let rect_thickness = if with_gutter {
            metrics.scroll_gutter_thickness
        } else {
            metrics.scroll_thumb_thickness_thin + metrics.scroll_thumb_padding_thin
        };
        let zero = CssPixels::from_raw(0);
        let mut rect = paintable_geometry::page_padding_box_rect(self.arena, slot).on_page();
        match direction {
            ScrollDirection::Horizontal => {
                if !adjusting_for_resizer && axes.vertical {
                    rect.width = (rect.width - metrics.scroll_gutter_thickness).max(zero);
                    if mirrored {
                        rect.x += metrics.scroll_gutter_thickness;
                    }
                } else if adjusting_for_resizer {
                    rect.width = self.available_scrollbar_length(slot, direction);
                    if mirrored {
                        rect.x += metrics.resize_gripper_size;
                    }
                }
                rect.y = (rect.bottom() - rect_thickness).max(rect.y);
                rect.height = rect_thickness;
            }
            ScrollDirection::Vertical => {
                if adjusting_for_resizer {
                    rect.height = self.available_scrollbar_length(slot, direction);
                }
                if !mirrored {
                    rect.x = (rect.right() - rect_thickness).max(rect.x);
                }
                rect.width = rect_thickness;
            }
        }
        Some(PageRect::new(rect))
    }

    /// The parts of a scrollbar of the box in `slot`, in `space`.
    pub(crate) fn compute_scrollbar_data(
        &self,
        slot: NodeSlotId,
        direction: ScrollDirection,
        enlarged: bool,
        space: Space,
    ) -> Option<ScrollbarData> {
        let arena = self.arena;
        let metrics = self.metrics;
        if !arena.paintable_row_is_populated(slot) {
            return None;
        }
        let style = arena.node_style_if_live(slot)?;
        let overflow = match direction {
            ScrollDirection::Horizontal => style.overflow_x(),
            ScrollDirection::Vertical => style.overflow_y(),
        };
        if overflow != css_enums::overflow::SCROLL && !self.wheel_scrollable_axes(slot).along(direction) {
            return None;
        }
        if arena.paintable_data(slot).own_scroll_node_index == VISUAL_VIEWPORT_NODE_INDEX {
            return None;
        }
        // NB: A box that keeps its scrolls has a scroll node even when it has nothing to scroll.
        if arena.node_kind_if_live(slot) != Some(NodeKind::Viewport)
            && !paintable_geometry::has_scrollable_overflow(arena, slot)
        {
            return None;
        }
        let overflow_length = primary_size(
            paintable_geometry::page_scrollable_overflow_rect(arena, slot)?.size(),
            direction,
        );
        if overflow_length == CssPixels::from_raw(0) {
            return None;
        }
        let scrollbar_rect = self.page_scrollbar_rect(slot, direction, enlarged)?.in_space(space);
        let (thumb_thickness, thumb_margin) = if enlarged {
            (
                metrics.scroll_thumb_thickness,
                (metrics.scroll_gutter_thickness - metrics.scroll_thumb_thickness) / 2,
            )
        } else {
            (metrics.scroll_thumb_thickness_thin, metrics.scroll_thumb_padding_thin)
        };
        let usable_length =
            (primary_size(scrollbar_rect.size(), direction) - thumb_margin * 2).max(CssPixels::from_raw(0));
        let scrollport_size = primary_size(paintable_geometry::page_padding_box_rect(arena, slot).size(), direction);
        let min_thumb_length = usable_length.min(metrics.scroll_thumb_min_length);
        let overflows = overflow_length > scrollport_size;
        // NB: A thumb whose length is a whole number of pixels keeps it wherever it is rounded to on its track. The thumb
        //     of a box that overflows leaves room to drag it.
        let max_thumb_length = if overflows {
            usable_length.ceil() - CssPixels::from_integer(1)
        } else {
            usable_length.floor()
        };
        let thumb_length = usable_length
            .mul_by_fraction(CssPixelFraction::ratio_of(scrollport_size, overflow_length))
            .round()
            .min(max_thumb_length)
            .max(min_thumb_length);
        let ratio = if overflows {
            CssPixelFraction::ratio_of(usable_length - thumb_length, overflow_length - scrollport_size)
        } else {
            CssPixelFraction::zero()
        };
        let mut thumb_rect = scrollbar_rect;
        let thumb = axis_view(&mut thumb_rect, direction);
        *thumb.primary_size = thumb_length;
        *thumb.secondary_size = thumb_thickness;
        let minimum_offset = primary_offset(minimum_scroll_offset(arena, slot), direction);
        *thumb.primary_offset += thumb_margin - minimum_offset.mul_by_fraction(ratio);
        if enlarged || (direction == ScrollDirection::Vertical && is_chrome_mirrored(arena, slot)) {
            *thumb.secondary_offset += thumb_margin;
        }
        Some(ScrollbarData {
            gutter_rect: if enlarged {
                scrollbar_rect
            } else {
                CssPixelRect::default()
            },
            thumb_rect,
            track_rect: scrollbar_rect,
            thumb_travel_to_scroll_ratio: ratio,
        })
    }
}

pub(crate) fn is_canvas_background_source(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
) -> bool {
    style_queries::node_is_root_element(arena, slot)
        || (root_background_source.use_body_background_properties && root_background_source.body_layout_node == slot)
}

#[derive(Clone, Copy)]
pub(crate) struct ScrollbarColors {
    pub thumb: Color,
    // The thumb is stroked with this, so that it stays visible over whatever the scrollbar is drawn on.
    pub thumb_outline: Color,
    pub track: Color,
}

/// The color behind what `slot` paints, as far as background colors tell: the canvas's, with the backgrounds of `slot`
/// and its ancestors composited over it. Background images, and content of other boxes painted underneath, don't count.
fn estimated_backdrop_color(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
    canvas_background_color: Color,
) -> Color {
    let mut ancestors = Vec::new();
    let mut current = Some(slot);
    while let Some(ancestor) = current {
        ancestors.push(ancestor);
        current = arena.node_parent_if_live(ancestor);
    }
    let mut background_color = canvas_background_color;
    for ancestor in ancestors.into_iter().rev() {
        if is_canvas_background_source(arena, ancestor, root_background_source) {
            continue;
        }
        let Some(style) = arena.node_style_if_live(ancestor) else {
            continue;
        };
        let color = Color(style.background_color());
        if color.alpha() != 0 {
            background_color = background_color.blend(color);
        }
    }
    background_color
}

pub(crate) fn scrollbar_colors_for_paint(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
    canvas_background_color: Color,
) -> ScrollbarColors {
    let Some(style) = arena.node_style_if_live(slot) else {
        return ScrollbarColors {
            thumb: Color::TRANSPARENT,
            thumb_outline: Color::TRANSPARENT,
            track: Color::TRANSPARENT,
        };
    };
    // https://drafts.csswg.org/css-scrollbars/#scrollbar-color
    // UAs must apply the scrollbar-color value set on the root element to the viewport.
    let color_style = if arena.node_kind_if_live(slot) == Some(NodeKind::Viewport) {
        style_queries::document_element_box_under(arena, slot)
            .and_then(|root| arena.node_style_if_live(root))
            .unwrap_or(style)
    } else {
        style
    };
    let colors = color_style.inherited_ui().scrollbar_color;
    if !colors.is_auto {
        let thumb = Color(colors.thumb_color);
        return ScrollbarColors {
            thumb,
            thumb_outline: thumb.lightened(1.2),
            track: Color(colors.track_color),
        };
    }

    let background_color = estimated_backdrop_color(arena, slot, root_background_source, canvas_background_color);
    let black_thumb = Color::from_rgb(0, 0, 0).with_alpha(128);
    let white_thumb = Color::from_rgb(255, 255, 255).with_alpha(128);
    let black_contrast = background_color.contrast_ratio(background_color.blend(black_thumb));
    let white_contrast = background_color.contrast_ratio(background_color.blend(white_thumb));
    let (thumb, thumb_outline) = if black_contrast >= white_contrast {
        (black_thumb, white_thumb)
    } else {
        (white_thumb, black_thumb)
    };
    // The background guessed above is what's behind the scroll container, which isn't always what's under the
    // scrollbar: Content of the opposite lightness can cover it. An outline in the opposite color to the thumb's keeps
    // the thumb visible over that content too.
    ScrollbarColors {
        thumb,
        thumb_outline: thumb_outline.with_alpha(64),
        track: thumb.with_alpha(25),
    }
}
