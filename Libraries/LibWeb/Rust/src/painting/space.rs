/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the geometry of a box is measured from.
//!
//! Layout places boxes on the page, and what compares boxes with each other or tells script where they are does so
//! there. What a box paints is measured from the origin of its [`Space`] instead, which a box with a transform puts at
//! the corner of its own border box: so the box moves with everything in it by the position of its transform node alone.
//! [`PagePoint`] and [`PageRect`] keep the two apart: a position on the page becomes a plain one only by `on_page()`, or
//! by `in_space()`, which names the space.
//!
//! The content of an SVG viewport is laid out in the user space of that viewport, which stands in for the page there.

use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels, FIXED_POINT_DENOMINATOR};
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::commands::ContextRef;
use crate::painting::paint_read::PaintRead;
use crate::painting::visual_context::build::svg_viewport_transform_of;
use libgfx_rust::{FloatPoint, IntPoint};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PagePoint(CssPixelPoint);

impl PagePoint {
    pub(crate) const fn new(point: CssPixelPoint) -> Self {
        Self(point)
    }

    pub(crate) const fn on_page(self) -> CssPixelPoint {
        self.0
    }

    pub(crate) fn in_space(self, space: Space) -> CssPixelPoint {
        CssPixelPoint::new(self.0.x - space.origin_on_page.x, self.0.y - space.origin_on_page.y)
    }

    pub(crate) fn offset_from(self, other: Self) -> CssPixelPoint {
        CssPixelPoint::new(self.0.x - other.0.x, self.0.y - other.0.y)
    }

    pub(crate) fn translated_by(self, offset: CssPixelPoint) -> Self {
        Self(self.0.translated(offset.x, offset.y))
    }

    pub(crate) fn lies_in(self, rect: PageRect) -> bool {
        rect.0.contains_point(self.0)
    }

    /// Where `rect`, which is relative to this point, lies on the page.
    pub(crate) fn place(self, rect: CssPixelRect) -> PageRect {
        PageRect(rect.translated_by(self.0))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PageRect(CssPixelRect);

impl PageRect {
    pub(crate) const fn new(rect: CssPixelRect) -> Self {
        Self(rect)
    }

    pub(crate) const fn from_location_and_size(location: PagePoint, size: CssPixelSize) -> Self {
        Self(CssPixelRect::from_location_and_size(location.0, size))
    }

    pub(crate) const fn on_page(self) -> CssPixelRect {
        self.0
    }

    pub(crate) fn in_space(self, space: Space) -> CssPixelRect {
        CssPixelRect::from_location_and_size(self.location().in_space(space), self.size())
    }

    pub(crate) const fn location(self) -> PagePoint {
        PagePoint(self.0.location())
    }

    pub(crate) const fn size(self) -> CssPixelSize {
        self.0.size()
    }

    pub(crate) const fn width(self) -> CssPixels {
        self.0.width
    }

    pub(crate) const fn height(self) -> CssPixels {
        self.0.height
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// The rect that `change` makes of this one by its size and its edges, wherever it lies.
    pub(crate) fn map(self, change: impl FnOnce(CssPixelRect) -> CssPixelRect) -> Self {
        Self(change(self.0))
    }

    pub(crate) fn translated_by(self, offset: CssPixelPoint) -> Self {
        Self(self.0.translated_by(offset))
    }

    pub(crate) fn inflated(self, top: CssPixels, right: CssPixels, bottom: CssPixels, left: CssPixels) -> Self {
        Self(self.0.inflated(top, right, bottom, left))
    }

    pub(crate) fn unite(&mut self, other: Self) {
        self.0.unite(other.0);
    }
}

/// The coordinate space that a box paints in, by where its origin lies on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Space {
    origin_on_page: CssPixelPoint,
}

impl Space {
    pub(crate) const PAGE: Self = Self {
        origin_on_page: CssPixelPoint::new(CssPixels::from_raw(0), CssPixels::from_raw(0)),
    };

    /// The space that `owner` has the origin of, or the page where that is no box.
    pub(crate) fn owned_by(rows: &impl PaintRead, owner: NodeSlotId) -> Self {
        if owner.is_invalid() {
            return Self::PAGE;
        }
        rows.with_paintable_visual_context_node_handles(owner, |handles| handles.spaces)
            .map_or(Self::PAGE, |spaces| spaces.inside)
    }

    /// The space that the box in `slot` paints in.
    pub(crate) fn inside(rows: &impl PaintRead, slot: NodeSlotId) -> Self {
        Self::owned_by(rows, rows.paintable_data(slot).space_owner)
    }

    /// The space that the box in `slot` is placed in, which its transform moves it in.
    pub(crate) fn around(rows: &impl PaintRead, slot: NodeSlotId) -> Self {
        let owner = rows.paintable_data(slot).space_owner;
        if owner != slot {
            return Self::owned_by(rows, owner);
        }
        rows.with_paintable_visual_context_node_handles(slot, |handles| handles.spaces)
            .map_or(Self::PAGE, |spaces| spaces.around)
    }

    /// The space that the box in `slot` lays out its descendants in.
    pub(crate) fn of_descendants(rows: &impl PaintRead, slot: NodeSlotId) -> Self {
        let inside = Self::inside(rows, slot);
        if inside == Self::PAGE || svg_viewport_transform_of(rows, slot).is_some() {
            return Self::PAGE;
        }
        inside
    }

    pub(crate) fn float_point_on_page(self, point: FloatPoint) -> FloatPoint {
        FloatPoint {
            x: point.x + self.origin_on_page.x.to_float(),
            y: point.y + self.origin_on_page.y.to_float(),
        }
    }

    /// The matrix that takes a position on the page to its position in the space, both in CSS pixels.
    pub(crate) fn matrix_from_page(self) -> libgfx_rust::FloatMatrix4x4 {
        let origin = self.origin_on_page;
        libgfx_rust::translation_matrix(-origin.x.to_float(), -origin.y.to_float(), 0.0)
    }

    pub(crate) fn rect_on_page(self, rect: CssPixelRect) -> PageRect {
        PagePoint(self.origin_on_page).place(rect)
    }
}

/// The positions on the page that spaces can have their origins at: those that are both a whole number of device pixels
/// and a value of [`CssPixels`]. Measuring from one of them rather than from another keeps the fraction of a device pixel
/// that each position has, and so how it rounds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpaceOrigins {
    device_pixels_per_css_pixel: f64,
    /// How far apart they are along each axis, or none for a ratio that has none within `LARGEST_SPACING`.
    spacing: Option<CssPixels>,
}

impl SpaceOrigins {
    const LARGEST_SPACING: CssPixels = CssPixels::from_raw(100 * FIXED_POINT_DENOMINATOR);

    pub(crate) fn new(device_pixels_per_css_pixel: f64) -> Self {
        // A ratio like 1.1 is only near to what a double holds.
        const LARGEST_RELATIVE_ERROR: f64 = 1e-14;
        let spacing = (1..=Self::LARGEST_SPACING.raw_value())
            .map(CssPixels::from_raw)
            .find(|spacing| {
                let device_pixels = spacing.to_double() * device_pixels_per_css_pixel;
                let whole_device_pixels = device_pixels.round();
                whole_device_pixels >= 1.0
                    && (device_pixels - whole_device_pixels).abs() <= device_pixels * LARGEST_RELATIVE_ERROR
            });
        Self {
            device_pixels_per_css_pixel,
            spacing,
        }
    }

    /// The space that has the last of the origins at or before `corner` along each axis.
    pub(crate) fn space_at_or_before(self, corner: PagePoint) -> Option<Space> {
        let spacing = i64::from(self.spacing?.raw_value());
        let at_or_before = |coordinate: CssPixels| {
            let origin = i64::from(coordinate.raw_value()).div_euclid(spacing) * spacing;
            let is_representable = origin >= i64::from(i32::MIN);
            CssPixels::from_raw(if is_representable { origin } else { origin + spacing } as i32)
        };
        Some(Space {
            origin_on_page: CssPixelPoint::new(at_or_before(corner.0.x), at_or_before(corner.0.y)),
        })
    }

    /// Where the origin of `space` lies on the page, in device pixels.
    pub(crate) fn device_origin_on_page(self, space: Space) -> IntPoint {
        let device_pixels =
            |coordinate: CssPixels| (coordinate.to_double() * self.device_pixels_per_css_pixel).round() as i32;
        IntPoint {
            x: device_pixels(space.origin_on_page.x),
            y: device_pixels(space.origin_on_page.y),
        }
    }

    /// Where the origin of the space inside a box lies in the one around it, in device pixels.
    pub(crate) fn device_position_of_inside(self, spaces: SpacesOfBox) -> IntPoint {
        let inside = self.device_origin_on_page(spaces.inside);
        let around = self.device_origin_on_page(spaces.around);
        IntPoint {
            x: inside.x.saturating_sub(around.x),
            y: inside.y.saturating_sub(around.y),
        }
    }

    /// How far apart in CSS pixels two origins are that lie `offset` apart in device pixels.
    pub(crate) fn css_offset(self, offset: IntPoint) -> CssPixelPoint {
        let css_pixels = |device_pixels: i32| {
            CssPixels::nearest_value_for(f64::from(device_pixels) / self.device_pixels_per_css_pixel)
        };
        CssPixelPoint::new(css_pixels(offset.x), css_pixels(offset.y))
    }
}

/// The spaces that the values of a box's visual context nodes are given in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpacesOfBox {
    /// The space the box is placed in, which its transform moves it in.
    pub(crate) around: Space,
    /// The space the box paints in.
    pub(crate) inside: Space,
}

impl SpacesOfBox {
    pub(crate) const ON_PAGE: Self = Self {
        around: Space::PAGE,
        inside: Space::PAGE,
    };
}

/// A visual context along with the space that what is painted in it is measured from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlacedContext {
    pub(crate) context: ContextRef,
    pub(crate) space: Space,
}

impl PlacedContext {
    /// What the box in `slot` paints in.
    pub(crate) fn of_box(rows: &impl PaintRead, slot: NodeSlotId) -> Self {
        Self {
            context: rows.paintable_data(slot).accumulated_visual_context,
            space: Space::inside(rows, slot),
        }
    }

    /// What the descendants of the box in `slot` paint in.
    pub(crate) fn of_descendants_of(rows: &impl PaintRead, slot: NodeSlotId) -> Self {
        Self {
            context: rows.paintable_data(slot).accumulated_visual_context_for_descendants,
            space: Space::of_descendants(rows, slot),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::painting::display_list::device_pixels::DevicePixelConverter;

    const RATIOS: [f64; 10] = [0.5, 1.0, 1.1, 1.25, 4.0 / 3.0, 1.5, 1.7, 2.0, 2.625, 3.0];

    fn page_point(x: i32, y: i32) -> PagePoint {
        PagePoint::new(CssPixelPoint::new(CssPixels::from_raw(x), CssPixels::from_raw(y)))
    }

    #[test]
    fn origins_are_the_closest_whole_device_pixels_that_css_pixels_represent() {
        for (ratio, css_pixels, device_pixels) in [
            (0.5, 2.0, 1),
            (1.0, 1.0, 1),
            (1.1, 10.0, 11),
            (1.25, 4.0, 5),
            (4.0 / 3.0, 0.75, 1),
            (1.5, 2.0, 3),
            (2.0, 0.5, 1),
            (2.625, 8.0, 21),
            (3.0, 1.0, 3),
        ] {
            let origins = SpaceOrigins::new(ratio);
            assert_eq!(
                origins.spacing,
                Some(CssPixels::nearest_value_for(css_pixels)),
                "{ratio}"
            );
            let second = origins
                .space_at_or_before(PagePoint::new(CssPixelPoint::new(
                    CssPixels::nearest_value_for(css_pixels),
                    CssPixels::default(),
                )))
                .unwrap();
            assert_eq!(
                origins.device_origin_on_page(second),
                IntPoint { x: device_pixels, y: 0 },
                "{ratio}"
            );
        }
    }

    #[test]
    fn a_ratio_without_close_origins_has_no_space_but_the_page() {
        for ratio in [2.0_f64.sqrt(), 1.0 + 1e-9, 0.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                SpaceOrigins::new(ratio).space_at_or_before(page_point(640, 640)),
                None,
                "{ratio}"
            );
        }
    }

    #[test]
    fn an_origin_is_at_or_before_the_corner_on_either_side_of_the_page_origin() {
        let origins = SpaceOrigins::new(1.0);
        let space = origins.space_at_or_before(page_point(64 + 63, -1)).unwrap();
        assert_eq!(space.origin_on_page, page_point(64, -64).on_page());
        assert_eq!(page_point(64 + 63, -1).in_space(space), page_point(63, 63).on_page());
        let farthest = origins.space_at_or_before(page_point(i32::MAX, i32::MIN + 1)).unwrap();
        assert_eq!(farthest.origin_on_page, page_point(i32::MAX - 63, i32::MIN).on_page());
    }

    #[test]
    fn positions_round_in_a_space_as_they_do_on_the_page() {
        for ratio in RATIOS {
            let origins = SpaceOrigins::new(ratio);
            let converter = DevicePixelConverter::new(ratio);
            for corner in (-20_000..20_000).step_by(997) {
                let space = origins.space_at_or_before(page_point(corner, -corner)).unwrap();
                let origin = origins.device_origin_on_page(space);
                for distance in -200..200 {
                    let point = page_point(corner + distance, distance - corner);
                    let on_page = converter.rounded_device_point(point.on_page());
                    let in_space = converter.rounded_device_point(point.in_space(space));
                    assert_eq!(
                        (in_space.x + origin.x, in_space.y + origin.y),
                        (on_page.x, on_page.y),
                        "{ratio} {corner} {distance}"
                    );
                }
            }
        }
    }

    #[test]
    fn device_and_css_distances_between_origins_are_the_same() {
        for ratio in RATIOS {
            let origins = SpaceOrigins::new(ratio);
            for coordinate in (-2_000_000..2_000_000).step_by(99_991) {
                let spaces = SpacesOfBox {
                    around: origins.space_at_or_before(page_point(777, coordinate / 3)).unwrap(),
                    inside: origins.space_at_or_before(page_point(coordinate, 12_345)).unwrap(),
                };
                let offset = PagePoint::new(spaces.inside.origin_on_page)
                    .offset_from(PagePoint::new(spaces.around.origin_on_page));
                assert_eq!(
                    origins.css_offset(origins.device_position_of_inside(spaces)),
                    offset,
                    "{ratio} {coordinate}"
                );
            }
        }
    }
}
