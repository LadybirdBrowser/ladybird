/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the geometry of a box is measured from.
//!
//! Layout places boxes on the page, and what compares boxes with each other or tells script where they are does so
//! there. What a box paints is measured from the origin of its [`Space`] instead. [`PagePoint`] and [`PageRect`] keep the
//! two apart: a position on the page becomes a plain one only by `on_page()`, or by `in_space()`, which names the space.
//!
//! The content of an SVG viewport is laid out in the user space of that viewport, which stands in for the page there.

use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::commands::ContextRef;
use crate::painting::paint_read::PaintRead;
use libgfx_rust::FloatPoint;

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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Space {
    origin_on_page: CssPixelPoint,
}

impl Space {
    pub(crate) const PAGE: Self = Self {
        origin_on_page: CssPixelPoint::new(CssPixels::from_raw(0), CssPixels::from_raw(0)),
    };

    /// The space that the box in `slot` paints in.
    pub(crate) fn inside(_rows: &impl PaintRead, _slot: NodeSlotId) -> Self {
        Self::PAGE
    }

    /// The space that the box in `slot` is placed in, which its transform moves it in.
    pub(crate) fn around(_rows: &impl PaintRead, _slot: NodeSlotId) -> Self {
        Self::PAGE
    }

    /// The space that the box in `slot` lays out its descendants in.
    pub(crate) fn of_descendants(_rows: &impl PaintRead, _slot: NodeSlotId) -> Self {
        Self::PAGE
    }

    pub(crate) fn float_point_on_page(self, point: FloatPoint) -> FloatPoint {
        FloatPoint {
            x: point.x + self.origin_on_page.x.to_float(),
            y: point.y + self.origin_on_page.y.to_float(),
        }
    }

    pub(crate) fn rect_on_page(self, rect: CssPixelRect) -> PageRect {
        PagePoint(self.origin_on_page).place(rect)
    }
}

/// The spaces that the values of a box's visual context nodes are given in.
#[derive(Clone, Copy, Debug)]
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
