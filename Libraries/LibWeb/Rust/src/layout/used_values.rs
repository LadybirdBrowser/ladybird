/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

pub use crate::css::css_pixels::{FfiCssPixelPoint, FfiCssPixelRect, FfiCssPixelSize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct OptionalCssPixels {
    pub value: CssPixels,
    pub has_value: bool,
}

impl From<Option<CssPixels>> for OptionalCssPixels {
    fn from(value: Option<CssPixels>) -> Self {
        Self {
            value: value.unwrap_or_default(),
            has_value: value.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct OptionalCssPixelRect {
    pub value: FfiCssPixelRect,
    pub has_value: bool,
}

impl From<Option<FfiCssPixelRect>> for OptionalCssPixelRect {
    fn from(value: Option<FfiCssPixelRect>) -> Self {
        Self {
            value: value.unwrap_or_default(),
            has_value: value.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct OptionalIntRect {
    pub value: libgfx_rust::IntRect,
    pub has_value: bool,
}

impl From<Option<libgfx_rust::IntRect>> for OptionalIntRect {
    fn from(value: Option<libgfx_rust::IntRect>) -> Self {
        Self {
            value: value.unwrap_or_default(),
            has_value: value.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct LineBoxFragmentCoordinate {
    pub line_box_index: usize,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct LineData {
    pub(crate) line_boxes: Vec<line_box::LineBoxData>,
    pub(crate) inline_box_pieces: Vec<inline_formatting_context::InlineBoxPieceData>,
    pub(crate) lines_after_clamp_point_rect: Option<Box<FfiCssPixelRect>>,
    pub(crate) inline_box_rects_after_clamp: Option<Box<[inline_content::ClampedInlineBoxRect]>>,
}

#[derive(Default)]
pub(crate) enum LineDataState {
    #[default]
    Empty,
    Building(Box<LineData>),
    Finished(std::sync::Arc<inline_content::InlineContent>),
}

impl LineDataState {
    /// The lines as inline content laid out at `content_inline_size` in `writing_mode`. Finishes lines still being
    /// built and keeps the result, so later calls return the same content.
    pub(crate) fn finish(
        &mut self,
        arena: &LayoutNodeArena,
        content_inline_size: CssPixels,
        writing_mode: u8,
    ) -> Option<std::sync::Arc<inline_content::InlineContent>> {
        let content = match self {
            Self::Empty => return None,
            Self::Finished(content) => return Some(content.clone()),
            Self::Building(data) => std::sync::Arc::new(inline_content::InlineContent::finish(
                std::mem::take(data.as_mut()),
                arena,
                content_inline_size,
                writing_mode,
            )),
        };
        *self = Self::Finished(content.clone());
        Some(content)
    }

    pub(crate) fn lines(&self) -> impl DoubleEndedIterator<Item = inline_content::LineRecord> + '_ {
        let (building, finished) = match self {
            Self::Empty => (&[][..], &[][..]),
            Self::Building(data) => (data.line_boxes.as_slice(), &[][..]),
            Self::Finished(data) => (&[][..], data.lines.as_slice()),
        };
        building
            .iter()
            .map(line_box::LineBoxData::retained_metrics)
            .chain(finished.iter().copied())
    }

    pub(crate) fn last_line(&self) -> Option<inline_content::LineRecord> {
        self.lines().next_back()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CommittedSvgFacts {
    pub(crate) viewport_transform: Option<svg_formatting_context::FfiAffineTransform>,
    pub(crate) additional_element_transform: Option<svg_formatting_context::FfiAffineTransform>,
    /// The object bounding box of the element that a mask, clip path or pattern box was laid out for, in that
    /// element's user space.
    pub(crate) object_bounding_box_of_resource_target: Option<libgfx_rust::FloatRect>,
    /// The masking area of a mask box, in the user space of the element it masks. An empty area disables rendering of
    /// that element.
    pub(crate) mask_area_in_target_user_space: Option<libgfx_rust::FloatRect>,
    pub(crate) resource_content_units_are_object_bounding_box: bool,
    /// The `pathLength` of a geometry element, where its element has one.
    pub(crate) author_path_length: Option<f32>,
}

/// The sizes, size constraints and box sides of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RootInputCells {
    pub(crate) content_inline_size: CssPixels,
    pub(crate) content_block_size: CssPixels,

    pub(crate) margin_left: CssPixels,
    pub(crate) margin_right: CssPixels,
    pub(crate) margin_top: CssPixels,
    pub(crate) margin_bottom: CssPixels,

    pub(crate) border_left: CssPixels,
    pub(crate) border_right: CssPixels,
    pub(crate) border_top: CssPixels,
    pub(crate) border_bottom: CssPixels,

    pub(crate) padding_left: CssPixels,
    pub(crate) padding_right: CssPixels,
    pub(crate) padding_top: CssPixels,
    pub(crate) padding_bottom: CssPixels,

    pub(crate) has_definite_inline_size: bool,
    pub(crate) has_definite_block_size: bool,
    /// A button, or the anonymous wrapper of its content, whose automatic block size was made definite only so the
    /// content can be centered within a larger min-height. Percentages inside the button still treat it as indefinite.
    pub(crate) has_definite_block_size_only_for_button_content_alignment: bool,
    pub(crate) uses_collapsing_borders_model: bool,
    /// In the collapsing borders model, whether this is the table box rather than a cell. Both store the full widths
    /// of the collapsed borders at their edges, of which only a part lies inside the box (see border_left_collapsed()
    /// and friends): the table's border area lies outside the grid, so it owns the part of an outer border on the far
    /// side of the first or last grid line, while a cell owns the part on the inner side of its grid lines.
    pub(crate) is_collapsed_borders_table_box: bool,
    /// Which sizes of the box the sizing steps that set them last took from the style of the box and the layout input
    /// its formatting context gave it alone, with no size of its contents asked for. The formatting context that
    /// places the box decides what the placed box holds of this: see [`fragment_tree::SizeHeld`].
    pub(crate) sizes_found_to_follow_layout_input: fragment_tree::SizeHeld,
}

impl RootInputCells {
    /// Resolves the left and right margins, borders and padding of `style`, with percentages against `basis`.
    pub(crate) fn resolve_horizontal_box_model(&mut self, style: &StyleValues<'_>, basis: CssPixels) {
        self.margin_left = style.margin_left().to_px(basis);
        self.margin_right = style.margin_right().to_px(basis);
        self.border_left = style.border_left_width();
        self.border_right = style.border_right_width();
        self.padding_left = style.padding_left().to_px(basis);
        self.padding_right = style.padding_right().to_px(basis);
    }

    /// Resolves the top and bottom margins, borders and padding of `style`, with percentages against `basis`.
    pub(crate) fn resolve_vertical_box_model(&mut self, style: &StyleValues<'_>, basis: CssPixels) {
        self.margin_top = style.margin_top().to_px(basis);
        self.margin_bottom = style.margin_bottom().to_px(basis);
        self.border_top = style.border_top_width();
        self.border_bottom = style.border_bottom_width();
        self.padding_top = style.padding_top().to_px(basis);
        self.padding_bottom = style.padding_bottom().to_px(basis);
    }

    pub(crate) fn set_content_inline_size(&mut self, value: CssPixels) {
        // Negative inline sizes are not allowed in CSS. We have a bug somewhere! Clamp to 0 to avoid doing too much damage.
        self.content_inline_size = clamp_to_max_dimension_value(value.max(CssPixels::default()));
        self.has_definite_inline_size = true;
        // NB: The caller says nothing about where the size comes from. So the size no longer follows the layout input,
        //     until a sizing step that knows that it does says so again.
        self.sizes_found_to_follow_layout_input = self
            .sizes_found_to_follow_layout_input
            .without(fragment_tree::SizeHeld::INLINE.with(fragment_tree::SizeHeld::INLINE_BESIDE_FLOATS));
    }

    pub(crate) fn set_content_block_size(&mut self, value: CssPixels) {
        // Negative block sizes are not allowed in CSS. We have a bug somewhere! Clamp to 0 to avoid doing too much damage.
        self.content_block_size = clamp_to_max_dimension_value(value.max(CssPixels::default()));
        self.sizes_found_to_follow_layout_input = self
            .sizes_found_to_follow_layout_input
            .without(fragment_tree::SizeHeld::BLOCK);
    }

    /// Which sizes of the box follow from its style and its layout input alone, as the sizing steps that set them
    /// last found.
    pub(crate) fn sizes_following_layout_input(&self) -> fragment_tree::SizeHeld {
        self.sizes_found_to_follow_layout_input
    }

    /// Notes whether a sizing step found `size` of the box to follow from its style and layout input alone.
    pub(crate) fn note_size_follows_layout_input(&mut self, size: fragment_tree::SizeHeld, follows: bool) {
        self.sizes_found_to_follow_layout_input = if follows {
            self.sizes_found_to_follow_layout_input.with(size)
        } else {
            self.sizes_found_to_follow_layout_input.without(size)
        };
    }

    /// Resolves every margin, border and padding of `style`, with percentages against `basis`.
    pub(crate) fn resolve_box_model(&mut self, style: &StyleValues<'_>, basis: CssPixels) {
        self.resolve_horizontal_box_model(style, basis);
        self.resolve_vertical_box_model(style, basis);
    }

    /// The content size, borders and paddings the fragment of the box shows.
    pub(crate) fn box_sides(&self) -> fragment_tree::BoxSides {
        fragment_tree::BoxSides {
            content_size: FfiCssPixelSize {
                width: self.content_inline_size,
                height: self.content_block_size,
            },
            border: geometry::Sides {
                top: self.border_top,
                right: self.border_right,
                bottom: self.border_bottom,
                left: self.border_left,
            },
            padding: geometry::Sides {
                top: self.padding_top,
                right: self.padding_right,
                bottom: self.padding_bottom,
                left: self.padding_left,
            },
            collapsing: fragment_tree::CollapsingBorders::of(
                self.uses_collapsing_borders_model,
                self.is_collapsed_borders_table_box,
            ),
        }
    }

    /// The used margins of the box.
    pub(crate) fn margins(&self) -> geometry::Sides {
        geometry::Sides {
            top: self.margin_top,
            right: self.margin_right,
            bottom: self.margin_bottom,
            left: self.margin_left,
        }
    }

    /// The sizes and box sides `link` and its fragment show, read in `frame`, with both sizes definite.
    pub(crate) fn of_committed_fragment_link(link: &fragment_tree::FragmentLink, frame: geometry::Frame) -> Self {
        let mut cells = Self {
            has_definite_block_size: true,
            ..Self::default()
        };
        cells.take_box_metrics_of_committed_link(link, frame);
        cells
    }

    /// Takes the sizes and box sides `link` and its fragment show, read in `frame`.
    pub(crate) fn take_box_metrics_of_committed_link(
        &mut self,
        link: &fragment_tree::FragmentLink,
        frame: geometry::Frame,
    ) {
        let sides = link.fragment.sides.in_frame(geometry::Frame::PHYSICAL, frame);
        let margins = link.placement.margins().in_frame(geometry::Frame::PHYSICAL, frame);
        self.set_content_inline_size(sides.content_size.width);
        self.set_content_block_size(sides.content_size.height);
        self.margin_left = margins.left;
        self.margin_right = margins.right;
        self.margin_top = margins.top;
        self.margin_bottom = margins.bottom;
        self.border_left = sides.border.left;
        self.border_right = sides.border.right;
        self.border_top = sides.border.top;
        self.border_bottom = sides.border.bottom;
        self.padding_left = sides.padding.left;
        self.padding_right = sides.padding.right;
        self.padding_top = sides.padding.top;
        self.padding_bottom = sides.padding.bottom;
    }

    /// The cells, with the sizes, size constraints and box sides they hold in frame `from` read in frame `to` instead.
    #[inline]
    pub(crate) fn in_frame(mut self, from: geometry::Frame, to: geometry::Frame) -> Self {
        if from == to {
            return self;
        }
        [self.margin_top, self.margin_right, self.margin_bottom, self.margin_left] = from.sides_in(
            [self.margin_top, self.margin_right, self.margin_bottom, self.margin_left],
            to,
        );
        [self.border_top, self.border_right, self.border_bottom, self.border_left] = from.sides_in(
            [self.border_top, self.border_right, self.border_bottom, self.border_left],
            to,
        );
        [
            self.padding_top,
            self.padding_right,
            self.padding_bottom,
            self.padding_left,
        ] = from.sides_in(
            [
                self.padding_top,
                self.padding_right,
                self.padding_bottom,
                self.padding_left,
            ],
            to,
        );
        if from.is_orthogonal_to(to) {
            std::mem::swap(&mut self.content_inline_size, &mut self.content_block_size);
            std::mem::swap(&mut self.has_definite_inline_size, &mut self.has_definite_block_size);
            // NB: The sizing steps found these for the axes of the other frame.
            self.sizes_found_to_follow_layout_input = fragment_tree::SizeHeld::NONE;
        }
        self
    }
}

macro_rules! box_metric_getters {
    ($($name:ident: $value:ty,)+) => {
        $(
            #[inline]
            fn $name(&self) -> $value {
                self.cells().$name
            }
        )+
    };
}

/// The sizes, size constraints and box sides of a box, with what derives from them, whether a cell holds them or they
/// are read as a value.
pub(crate) trait BoxMetricCells {
    /// The sizes, size constraints and box sides these metrics hold.
    fn cells(&self) -> RootInputCells;

    box_metric_getters! {
        content_inline_size: CssPixels,
        content_block_size: CssPixels,
        margin_left: CssPixels,
        margin_right: CssPixels,
        margin_top: CssPixels,
        margin_bottom: CssPixels,
        border_left: CssPixels,
        border_right: CssPixels,
        border_top: CssPixels,
        border_bottom: CssPixels,
        padding_left: CssPixels,
        padding_right: CssPixels,
        padding_top: CssPixels,
        padding_bottom: CssPixels,
        has_definite_inline_size: bool,
        has_definite_block_size: bool,
        has_definite_block_size_only_for_button_content_alignment: bool,
        uses_collapsing_borders_model: bool,
        is_collapsed_borders_table_box: bool,
    }

    fn border_left_collapsed(&self, collapsed: bool) -> CssPixels {
        if collapsed {
            collapsed_border_share(self.border_left(), true, self.is_collapsed_borders_table_box())
        } else {
            self.border_left()
        }
    }

    fn border_right_collapsed(&self, collapsed: bool) -> CssPixels {
        if collapsed {
            collapsed_border_share(self.border_right(), false, self.is_collapsed_borders_table_box())
        } else {
            self.border_right()
        }
    }

    fn border_top_collapsed(&self, collapsed: bool) -> CssPixels {
        if collapsed {
            collapsed_border_share(self.border_top(), true, self.is_collapsed_borders_table_box())
        } else {
            self.border_top()
        }
    }

    fn border_bottom_collapsed(&self, collapsed: bool) -> CssPixels {
        if collapsed {
            collapsed_border_share(self.border_bottom(), false, self.is_collapsed_borders_table_box())
        } else {
            self.border_bottom()
        }
    }

    fn border_box_left(&self, collapsed: bool) -> CssPixels {
        self.border_left_collapsed(collapsed) + self.padding_left()
    }

    fn border_box_right(&self, collapsed: bool) -> CssPixels {
        self.border_right_collapsed(collapsed) + self.padding_right()
    }

    fn border_box_top(&self, collapsed: bool) -> CssPixels {
        self.border_top_collapsed(collapsed) + self.padding_top()
    }

    fn border_box_bottom(&self, collapsed: bool) -> CssPixels {
        self.border_bottom_collapsed(collapsed) + self.padding_bottom()
    }

    fn horizontal_margin_border_padding(&self) -> CssPixels {
        self.margin_left()
            + self.border_left()
            + self.padding_left()
            + self.padding_right()
            + self.border_right()
            + self.margin_right()
    }

    fn border_box_inline_size(&self, collapsed: bool) -> CssPixels {
        self.border_box_left(collapsed) + self.content_inline_size() + self.border_box_right(collapsed)
    }

    fn border_box_block_size(&self, collapsed: bool) -> CssPixels {
        self.border_box_top(collapsed) + self.content_block_size() + self.border_box_bottom(collapsed)
    }

    fn margin_box_bottom(&self, collapsed: bool) -> CssPixels {
        self.margin_bottom() + self.border_box_bottom(collapsed)
    }

    fn margin_box_top(&self, collapsed: bool) -> CssPixels {
        self.margin_top() + self.border_box_top(collapsed)
    }

    fn margin_box_inline_size(&self, collapsed: bool) -> CssPixels {
        self.margin_left()
            + self.border_box_left(collapsed)
            + self.content_inline_size()
            + self.border_box_right(collapsed)
            + self.margin_right()
    }

    fn margin_box_block_size(&self, collapsed: bool) -> CssPixels {
        self.margin_top()
            + self.border_box_top(collapsed)
            + self.content_block_size()
            + self.margin_box_bottom(collapsed)
    }

    fn available_inner_space_or_constraints_from(&self, outer: AvailableSpace) -> AvailableSpace {
        let mut inline_size = if self.has_definite_inline_size() {
            AvailableSize::definite(self.content_inline_size())
        } else {
            AvailableSize::Indefinite
        };
        let block_size = if self.has_definite_block_size() {
            AvailableSize::definite(self.content_block_size())
        } else {
            AvailableSize::Indefinite
        };
        if inline_size == AvailableSize::Indefinite
            && matches!(outer.inline_size, AvailableSize::MinContent | AvailableSize::MaxContent)
        {
            inline_size = outer.inline_size;
        }
        AvailableSpace {
            inline_size,
            block_size,
        }
    }
}

impl BoxMetricCells for RootInputCells {
    #[inline]
    fn cells(&self) -> RootInputCells {
        *self
    }
}

impl BoxMetricCells for Cell<RootInputCells> {
    #[inline]
    fn cells(&self) -> RootInputCells {
        self.get()
    }
}

/// Writes the metrics a cell holds. Not `update`: the inherent `Cell::update` would shadow it.
pub(crate) trait BoxMetricCellsMut {
    /// Writes the metrics, which `write` sees and changes as the cell holds them.
    fn update_cells(&self, write: impl FnOnce(&mut RootInputCells));

    fn set_content_inline_size(&self, value: CssPixels) {
        self.update_cells(|cells| cells.set_content_inline_size(value));
    }

    fn set_content_block_size(&self, value: CssPixels) {
        self.update_cells(|cells| cells.set_content_block_size(value));
    }
}

impl BoxMetricCellsMut for Cell<RootInputCells> {
    fn update_cells(&self, write: impl FnOnce(&mut RootInputCells)) {
        let mut cells = self.get();
        write(&mut cells);
        self.set(cells);
    }
}

/// The part of a collapsed border that lies after its grid line (below or right of it), the rest lying before it.
/// A collapsed border "is centered on the grid line" (CSS 2.2 §17.6.2), but layout keeps box edges on whole CSS
/// pixels, so the border is split on whole pixels, an odd width giving its extra pixel to the part before the line.
/// Every box on a grid line splits the border the same way, so the shares of the boxes on both sides of the line add
/// up to the border width: a 1px border takes 1px of layout space, not a rounded-up half on each side.
/// https://www.w3.org/TR/CSS22/tables.html#collapsing-borders
pub(crate) fn collapsed_border_part_after_line(width: CssPixels) -> CssPixels {
    if width <= CssPixels::default() {
        return CssPixels::default();
    }
    (width / 2usize).floor()
}

/// The part of a collapsed border that lies before its grid line, see collapsed_border_part_after_line().
pub(crate) fn collapsed_border_part_before_line(width: CssPixels) -> CssPixels {
    if width <= CssPixels::default() {
        return CssPixels::default();
    }
    width - collapsed_border_part_after_line(width)
}

/// The part of a collapsed border of the given width that lies inside a box on the border's grid line; `start_edge`
/// says whether the line is at the box's top or left edge rather than its bottom or right one. A cell lies inside its
/// grid lines, so it owns the part after the line at its start edges and the part before the line at its end edges;
/// the table box lies around the grid and owns the opposite parts of its outer borders.
pub(crate) fn collapsed_border_share(width: CssPixels, start_edge: bool, is_table_box: bool) -> CssPixels {
    if start_edge != is_table_box {
        collapsed_border_part_after_line(width)
    } else {
        collapsed_border_part_before_line(width)
    }
}

/// The input cells of `node` before anything sizes the box: the sizes its style makes definite without layout.
pub(crate) fn cells_before_sizing(
    pass: &LayoutPass<'_>,
    node: Node,
    constraints: ContainingBlockConstraints,
) -> RootInputCells {
    assert!(!node.is_invalid());
    let facts = NodeFacts::new(pass, node);

    let style = StyleValues::for_node(pass, node);
    let percentage_basis_inline_size = constraints.percentage_basis_inline_size;
    let percentage_basis_block_size = constraints.percentage_basis_block_size;

    // NOTE: In the code below, we decide if `node` has definite inline
    // and/or block size. This attempts to cover all the *general* cases
    // where CSS considers sizes to be definite. If `node` has definite
    // values for min/max-width or min/max-height and a definite preferred
    // size in the same axis, we clamp the preferred size here as well.
    //
    // There are additional cases where CSS considers values to be
    // definite. We model all of those by considering sizes definite once
    // they are assigned through set_content_inline_size() or
    // set_content_block_size().
    let mut cells = RootInputCells::default();

    #[derive(Clone, Copy)]
    enum Axis {
        Inline,
        Block,
    }

    let containing_block_size_for_axis = |axis: Axis| match axis {
        Axis::Inline => percentage_basis_inline_size.unwrap_or_default(),
        Axis::Block => percentage_basis_block_size.unwrap_or_default(),
    };
    let containing_block_has_definite_size = |axis: Axis| match axis {
        Axis::Inline => percentage_basis_inline_size.is_some(),
        Axis::Block => percentage_basis_block_size.is_some(),
    };

    let adjust_for_box_sizing = |unadjusted: crate::layout::CssPixels, computed_size: &ComputedSize, axis: Axis| {
        // box-sizing: content-box and automatic sizes need no
        // adjustment.
        if style.box_sizing() == box_sizing::CONTENT_BOX || computed_size.is_auto() {
            return unadjusted;
        }

        // box-sizing: border-box subtracts the relevant border and
        // padding. Block-axis padding percentages also resolve against
        // the containing block's inline size.
        let inline_basis = percentage_basis_inline_size.unwrap_or_default();
        let border_and_padding = match axis {
            Axis::Inline => {
                style.border_left_width()
                    + style.padding_left().to_px(inline_basis)
                    + style.border_right_width()
                    + style.padding_right().to_px(inline_basis)
            }
            Axis::Block => {
                style.border_top_width()
                    + style.padding_top().to_px(inline_basis)
                    + style.border_bottom_width()
                    + style.padding_bottom().to_px(inline_basis)
            }
        };
        unadjusted - border_and_padding
    };

    let is_definite_size = |size: &ComputedSize, axis: Axis| -> Option<crate::layout::CssPixels> {
        // A definite size can be determined without performing
        // layout: a length, an initial-containing-block size, or a
        // percentage/formula resolved solely against definite sizes.
        if size.is_auto() {
            // The inline size of a non-flex-item block is definite when
            // it is auto and its containing block has a definite inline
            // size. This is the stretch-fit case from css-sizing-3.
            // Replaced boxes and auto-width buttons are sized from their content during layout.
            if matches!(axis, Axis::Inline)
                && !facts.is_replaced_box()
                && !facts.uses_button_layout()
                && !facts.is_floating()
                && !facts.is_absolutely_positioned()
                && facts.display().is_block_outside()
                && facts.parent_is_unfloated_flow_container()
                && containing_block_has_definite_size(Axis::Inline)
                && !formatting_context::frame_established_by(pass, node).is_orthogonal_to(pass.frame)
            {
                let available = containing_block_size_for_axis(Axis::Inline);
                return Some(clamp_to_max_dimension_value(
                    available - cells.horizontal_margin_border_padding(),
                ));
            }
            return None;
        }

        // https://drafts.csswg.org/css-sizing-3/#stretch-fit-sizing
        // NB: A stretch size is definite where percentages resolve to a definite value, and sizes the margin box to
        //     fill the containing block exactly, treating auto margins as zero.
        if size.is_stretch() && size.calc_size().is_none() {
            if !containing_block_has_definite_size(axis) {
                return None;
            }
            let inline_basis = percentage_basis_inline_size.unwrap_or_default();
            let margins_borders_and_padding = match axis {
                Axis::Inline => {
                    style.margin_left().to_px(inline_basis)
                        + style.border_left_width()
                        + style.padding_left().to_px(inline_basis)
                        + style.padding_right().to_px(inline_basis)
                        + style.border_right_width()
                        + style.margin_right().to_px(inline_basis)
                }
                Axis::Block => {
                    let (margin_top, margin_bottom) =
                        crate::layout::sizing_context::stretch_fit_block_margins(pass, node, inline_basis);
                    margin_top
                        + style.border_top_width()
                        + style.padding_top().to_px(inline_basis)
                        + style.padding_bottom().to_px(inline_basis)
                        + style.border_bottom_width()
                        + margin_bottom
                }
            };
            return Some(clamp_to_max_dimension_value(
                (containing_block_size_for_axis(axis) - margins_borders_and_padding)
                    .max(crate::layout::CssPixels::default()),
            ));
        }
        if !size.is_length_percentage() {
            return None;
        }
        if size.contains_percentage() && !containing_block_has_definite_size(axis) {
            return None;
        }
        let basis = if size.contains_percentage() {
            containing_block_size_for_axis(axis)
        } else {
            crate::layout::CssPixels::default()
        };
        Some(clamp_to_max_dimension_value(adjust_for_box_sizing(
            size.to_px(basis),
            size,
            axis,
        )))
    };

    // NB: An automatic minimum size places no limit here, where an automatic inline size would stretch the box.
    let min_inline_size = (!crate::layout::sizing_context::is_plain_auto(style.min_width()))
        .then(|| is_definite_size(style.min_width(), Axis::Inline))
        .flatten();
    let max_inline_size = is_definite_size(style.max_width(), Axis::Inline);
    let min_block_size = is_definite_size(style.min_height(), Axis::Block);
    let max_block_size = is_definite_size(style.max_height(), Axis::Block);
    let mut content_inline_size = is_definite_size(style.width(), Axis::Inline);
    let mut content_block_size = is_definite_size(style.height(), Axis::Block);

    cells.has_definite_inline_size = content_inline_size.is_some();
    cells.has_definite_block_size = content_block_size.is_some();
    if let Some(size) = content_inline_size.as_mut() {
        // NB: The maximum is applied first, so the minimum wins where it is larger.
        if let Some(maximum) = max_inline_size {
            *size = clamp_to_max_dimension_value((*size).min(maximum));
        }
        if let Some(minimum) = min_inline_size {
            *size = clamp_to_max_dimension_value((*size).max(minimum));
        }
    }
    if let Some(size) = content_block_size.as_mut() {
        // NB: The maximum is applied first, so the minimum wins where it is larger.
        if let Some(maximum) = max_block_size {
            *size = clamp_to_max_dimension_value((*size).min(maximum));
        }
        if let Some(minimum) = min_block_size {
            *size = clamp_to_max_dimension_value((*size).max(minimum));
        }
    }
    cells.content_inline_size = content_inline_size.unwrap_or_default();
    cells.content_block_size = content_block_size.unwrap_or_default();

    cells
}
