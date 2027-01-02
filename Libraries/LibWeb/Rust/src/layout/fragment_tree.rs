/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::layout::used_values::CommittedSvgFacts;
use crate::painting::hit_test::SvgStrokeHitRegion;
use smallvec::SmallVec;

/// Which border model a box follows, and in the collapsing borders model, whether the box is the table box or a cell:
/// the two own different parts of the collapsed borders at their edges (see `used_values::collapsed_border_share`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CollapsingBorders {
    #[default]
    Separate,
    CollapsedCell,
    CollapsedTableBox,
}

impl CollapsingBorders {
    pub(crate) fn of(uses_collapsing_borders_model: bool, is_collapsed_borders_table_box: bool) -> Self {
        match (uses_collapsing_borders_model, is_collapsed_borders_table_box) {
            (false, _) => Self::Separate,
            (true, false) => Self::CollapsedCell,
            (true, true) => Self::CollapsedTableBox,
        }
    }

    pub(crate) fn uses_collapsing_borders_model(self) -> bool {
        self != Self::Separate
    }

    pub(crate) fn is_collapsed_borders_table_box(self) -> bool {
        self == Self::CollapsedTableBox
    }
}

/// The content size, borders and paddings a fragment shows of its box, in the physical plane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BoxSides {
    pub(crate) content_size: FfiCssPixelSize,
    pub(crate) border: geometry::Sides,
    pub(crate) padding: geometry::Sides,
    pub(crate) collapsing: CollapsingBorders,
}

impl BoxSides {
    /// The sides, which frame `from` holds, as frame `to` holds them.
    pub(crate) fn in_frame(self, from: geometry::Frame, to: geometry::Frame) -> Self {
        if from == to {
            return self;
        }
        let content_size = if from.is_orthogonal_to(to) {
            FfiCssPixelSize {
                width: self.content_size.height,
                height: self.content_size.width,
            }
        } else {
            self.content_size
        };
        Self {
            content_size,
            border: self.border.in_frame(from, to),
            padding: self.padding.in_frame(from, to),
            collapsing: self.collapsing,
        }
    }

    /// The widths of the borders that lie within the border box. In the collapsing borders model, a collapsed border is
    /// centered on the grid line between two boxes, so only a part of it belongs to each (see
    /// `used_values::collapsed_border_share`).
    pub(crate) fn border_box_edges(&self) -> geometry::Sides {
        if !self.collapsing.uses_collapsing_borders_model() {
            return self.border;
        }
        let is_table_box = self.collapsing.is_collapsed_borders_table_box();
        geometry::Sides {
            top: used_values::collapsed_border_share(self.border.top, true, is_table_box),
            right: used_values::collapsed_border_share(self.border.right, false, is_table_box),
            bottom: used_values::collapsed_border_share(self.border.bottom, false, is_table_box),
            left: used_values::collapsed_border_share(self.border.left, true, is_table_box),
        }
    }
}

/// Whether fragmentation broke the box, so that its fragment continues one in an earlier fragmentainer, or continues
/// in a later one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BreakFacts {
    pub(crate) continues_from_previous: bool,
    pub(crate) continues_in_next: bool,
}

impl BreakFacts {
    pub(crate) fn box_is_broken(self) -> bool {
        self.continues_from_previous || self.continues_in_next
    }
}

/// For a line-clamp container: whether its contents hold the clamp point, and whether what follows the clamp point
/// still counts as scrollable overflow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// NB: One byte of flags rather than two bools, which keeps every fragment within a smaller allocation.
pub(crate) struct LineClampFacts(u8);

impl LineClampFacts {
    const HAS_LINE_CLAMP_POINT: u8 = 1 << 0;
    const CLAMPED_CONTENT_IS_SCROLLABLE_OVERFLOW: u8 = 1 << 1;

    pub(crate) fn new(has_line_clamp_point: bool, clamped_content_is_scrollable_overflow: bool) -> Self {
        Self(
            if has_line_clamp_point {
                Self::HAS_LINE_CLAMP_POINT
            } else {
                0
            } | if clamped_content_is_scrollable_overflow {
                Self::CLAMPED_CONTENT_IS_SCROLLABLE_OVERFLOW
            } else {
                0
            },
        )
    }

    pub(crate) fn has_line_clamp_point(self) -> bool {
        self.0 & Self::HAS_LINE_CLAMP_POINT != 0
    }

    pub(crate) fn clamped_content_is_scrollable_overflow(self) -> bool {
        self.0 & Self::CLAMPED_CONTENT_IS_SCROLLABLE_OVERFLOW != 0
    }
}

/// What the layout of a box hands its fragment for painting and the devtools besides its geometry, by the kind of
/// layout that produced it.
#[derive(Clone)]
pub(crate) enum FcPayload {
    Table(std::sync::Arc<table_formatting_context::OwnedCollapsedTableBorders>),
    TableBackgroundOverflow(geometry::Sides),
    Grid(GridPayload),
    Flex(std::sync::Arc<formatting_context::FlexLayoutData>),
    Multicol(std::sync::Arc<fragmentation::MulticolLayoutData>),
    Math(std::sync::Arc<math_formatting_context::MathPaintData>),
    Svg(std::sync::Arc<SvgPayload>),
}

#[derive(Clone, Default)]
pub(crate) struct GridPayload {
    pub(crate) layout_data: Option<std::sync::Arc<grid_formatting_context::GridLayoutData>>,
    pub(crate) used_tracks: Option<std::sync::Arc<grid_formatting_context::OwnedUsedGridTracks>>,
}

/// A part of the glyph outlines of a text content element's own text, which paints after one of the element's children.
#[derive(Clone, PartialEq)]
pub(crate) struct SvgTextSegment {
    /// The child element the part follows, or the invalid slot for the part that comes before every child element.
    pub(crate) after_child: crate::layout::node_data::NodeSlotId,
    pub(crate) path: libgfx_rust::path::Path,
    /// The glyphs of the part that a color font draws. They have no outlines for the path to hold, so they paint as
    /// glyphs.
    pub(crate) color_glyph_runs: Vec<SvgColorGlyphRun>,
}

/// A run of glyphs of a color font in SVG text, in user units.
#[derive(Clone, PartialEq)]
pub(crate) struct SvgColorGlyphRun {
    pub(crate) font: libgfx_rust::font::FontHandle,
    /// The glyphs, each positioned by the top of the font's ascent.
    pub(crate) glyphs: Vec<SvgColorGlyph>,
    /// The cells the glyphs occupy.
    pub(crate) bounds: libgfx_rust::FloatRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SvgColorGlyph {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) glyph_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SvgMarkerPlacement {
    pub(crate) marker: NodeSlotId,
    pub(crate) viewport_to_host: libgfx_rust::AffineTransform,
}

#[derive(Clone, Default)]
pub(crate) struct SvgPayload {
    pub(crate) facts: CommittedSvgFacts,
    pub(crate) geometry: svg_formatting_context::SvgGeometry,
    pub(crate) path: Option<std::sync::Arc<CommittedSvgPath>>,
    /// The path of a text content element, in the parts that paint apart: Text that follows a child element paints
    /// after that child. None where all of the element's text comes before its child elements.
    pub(crate) text_segments: Option<std::sync::Arc<Vec<SvgTextSegment>>>,
    pub(crate) text_character_cells: Option<std::sync::Arc<Vec<svg_formatting_context::FfiSvgTextCharacterCell>>>,
    /// The cells of the characters of a <text> or <tspan>'s own text nodes, without those of the elements inside it,
    /// which it's hit-tested by.
    pub(crate) text_own_character_cells: Option<std::sync::Arc<Vec<svg_formatting_context::FfiSvgTextCharacterCell>>>,
}

pub(crate) struct CommittedSvgPath {
    pub(crate) path: libgfx_rust::path::Path,
    pub(crate) marker_placements: Box<[SvgMarkerPlacement]>,
    latest_stroke_outline: std::sync::Mutex<Option<StrokeOutline>>,
}

struct StrokeOutline {
    region_it_was_built_for: SvgStrokeHitRegion,
    outline: libgfx_rust::path::Path,
}

impl CommittedSvgPath {
    pub(crate) fn new(path: libgfx_rust::path::Path) -> Self {
        Self {
            path,
            marker_placements: Box::default(),
            latest_stroke_outline: std::sync::Mutex::new(None),
        }
    }

    pub(crate) fn stroke_contains_point(&self, region: &SvgStrokeHitRegion, x: f32, y: f32) -> bool {
        let mut latest_stroke_outline = self
            .latest_stroke_outline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stroke_outline = match latest_stroke_outline.take() {
            Some(stroke_outline) if stroke_outline.region_it_was_built_for == *region => stroke_outline,
            _ => StrokeOutline {
                region_it_was_built_for: region.clone(),
                outline: region.space.outline(&self.path, &region.style),
            },
        };
        latest_stroke_outline
            .insert(stroke_outline)
            .outline
            .contains(x, y, libgfx_rust::WindingRule::Nonzero)
    }
}

impl std::ops::Deref for CommittedSvgPath {
    type Target = libgfx_rust::path::Path;

    fn deref(&self) -> &libgfx_rust::path::Path {
        &self.path
    }
}

impl PartialEq for CommittedSvgPath {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.marker_placements == other.marker_placements
    }
}

impl std::fmt::Debug for CommittedSvgPath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.path.fmt(formatter)
    }
}

/// Compares payloads as painting needs: the layout data painting reads through its allocation as the same allocations,
/// and the facts it copies as equal values.
impl PartialEq for FcPayload {
    fn eq(&self, other: &Self) -> bool {
        use std::sync::Arc;
        match (self, other) {
            (Self::Table(left), Self::Table(right)) => Arc::ptr_eq(left, right),
            (Self::TableBackgroundOverflow(left), Self::TableBackgroundOverflow(right)) => left == right,
            (Self::Grid(left), Self::Grid(right)) => {
                same_allocation(left.layout_data.as_ref(), right.layout_data.as_ref())
                    && same_allocation(left.used_tracks.as_ref(), right.used_tracks.as_ref())
            }
            (Self::Flex(left), Self::Flex(right)) => Arc::ptr_eq(left, right),
            (Self::Multicol(left), Self::Multicol(right)) => left == right,
            (Self::Math(left), Self::Math(right)) => left == right,
            (Self::Svg(left), Self::Svg(right)) => {
                left.facts == right.facts
                    && left.geometry == right.geometry
                    && same_allocation(left.path.as_ref(), right.path.as_ref())
                    && same_allocation(left.text_segments.as_ref(), right.text_segments.as_ref())
                    && same_allocation(left.text_character_cells.as_ref(), right.text_character_cells.as_ref())
                    && same_allocation(
                        left.text_own_character_cells.as_ref(),
                        right.text_own_character_cells.as_ref(),
                    )
            }
            _ => false,
        }
    }
}

impl FcPayload {
    /// Whether the payloads hold equal values, as two layouts of one box do.
    pub(crate) fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Table(left), Self::Table(right)) => left == right,
            (Self::TableBackgroundOverflow(left), Self::TableBackgroundOverflow(right)) => left == right,
            (Self::Grid(left), Self::Grid(right)) => {
                left.layout_data == right.layout_data && left.used_tracks == right.used_tracks
            }
            (Self::Flex(left), Self::Flex(right)) => left == right,
            (Self::Multicol(left), Self::Multicol(right)) => left == right,
            (Self::Math(left), Self::Math(right)) => left == right,
            (Self::Svg(left), Self::Svg(right)) => {
                left.facts == right.facts
                    && left.geometry == right.geometry
                    && left.path == right.path
                    && left.text_segments == right.text_segments
                    && left.text_character_cells == right.text_character_cells
                    && left.text_own_character_cells == right.text_own_character_cells
            }
            _ => false,
        }
    }

    fn holds_nothing(&self) -> bool {
        match self {
            Self::Grid(grid) => grid.layout_data.is_none() && grid.used_tracks.is_none(),
            Self::Svg(svg) => {
                svg.facts == CommittedSvgFacts::default()
                    && svg.geometry == Default::default()
                    && svg.path.is_none()
                    && svg.text_segments.is_none()
                    && svg.text_character_cells.is_none()
                    && svg.text_own_character_cells.is_none()
            }
            Self::Table(_) | Self::TableBackgroundOverflow(_) | Self::Flex(_) | Self::Multicol(_) | Self::Math(_) => {
                false
            }
        }
    }
}

/// What the layout of a box hands the box's fragment besides its geometry, until the fragment is built.
#[derive(Clone, Default)]
pub(crate) struct PendingPayload {
    payload: Option<std::sync::Arc<FcPayload>>,
    pub(crate) line_clamp: LineClampFacts,
}

impl PendingPayload {
    fn of_fragment(fragment: &Fragment) -> Self {
        Self {
            payload: fragment.payload.clone(),
            line_clamp: fragment.line_clamp,
        }
    }

    fn is_empty(&self) -> bool {
        self.payload.is_none() && self.line_clamp == LineClampFacts::default()
    }

    pub(crate) fn set(&mut self, payload: FcPayload) {
        debug_assert!(
            self.payload
                .as_deref()
                .is_none_or(|held| std::mem::discriminant(held) == std::mem::discriminant(&payload)),
            "the fragment of a box gets payloads of two kinds"
        );
        self.payload = Some(std::sync::Arc::new(payload));
    }

    pub(crate) fn svg_mut(&mut self) -> &mut SvgPayload {
        let empty = || FcPayload::Svg(Default::default());
        let payload = std::sync::Arc::make_mut(self.payload.get_or_insert_with(|| std::sync::Arc::new(empty())));
        let holds_svg = matches!(payload, FcPayload::Svg(_));
        debug_assert!(holds_svg, "the fragment of a box gets payloads of two kinds");
        if !holds_svg {
            *payload = empty();
        }
        let FcPayload::Svg(svg) = payload else {
            unreachable!("the payload is of the kind just made");
        };
        std::sync::Arc::make_mut(svg)
    }
}

/// Whether a fragment holds links whose containing block is outside its box, as a table box holds the rows and cells
/// its wrapper contains, and whether their offsets are final.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OuterLinks {
    #[default]
    None,
    /// The links of boxes whose containing block is that of the fragment's own box, offset as if that containing
    /// block's content box had no size, until the fragment of the containing block is built. Only a frame that reverses
    /// an axis leaves them so.
    AwaitingContainingBlockSize,
    Placed,
}

pub(crate) struct Fragment {
    pub(crate) identity: u64,
    pub(crate) node: crate::layout::node_data::NodeSlotId,
    pub(crate) sides: BoxSides,
    pub(crate) line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
    pub(crate) payload: Option<std::sync::Arc<FcPayload>>,
    pub(crate) line_clamp: LineClampFacts,
    pub(crate) breaks: BreakFacts,
    pub(crate) scrollable_overflow: fragment_overflow::FragmentScrollableOverflow,
    pub(crate) outer_links: OuterLinks,
    /// OPTIMIZATION: A boxed slice, as a fragment never adds children once built, and the capacity of a vector would
    ///               take the fragment past the size of a smaller allocation.
    pub(crate) children: Box<[FragmentLink]>,
}

const _: () = assert!(size_of::<Fragment>() == 112);

/// What the formatting context that placed a box holds of it: sizes that it took from the style of the box and the
/// layout input it gave the box alone, and facts about its place. The contents of the box, its siblings and the floats
/// beside it had no say in a held size. While the box keeps its style and gets the same layout input, another layout
/// gives it the same size, whatever changes inside or beside it.
///
/// A formatting context grants this only for the boxes it knows it sizes that way. No other box holds anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SizeHeld(u8);

impl SizeHeld {
    pub(crate) const NONE: Self = Self(0);
    /// The inline size of the border box, in the frame of the formatting context that placed the box.
    pub(crate) const INLINE: Self = Self(1);
    /// The block size of the border box.
    pub(crate) const BLOCK: Self = Self(2);
    /// Not a size: the box seals its contents off. Nothing beside the box, such as a float, reaches into them, and no
    /// margin of theirs collapses with one of its own, as for a box that establishes a formatting context.
    pub(crate) const SEALED: Self = Self(4);
    /// Not a size: the layout input of the box takes in the block size of the box that lays it out, besides its inline
    /// size. That of an absolutely positioned box may, and so does that of a box with a percentage block size.
    pub(crate) const TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK: Self = Self(8);
    /// Not a size: the parent, a block container, lays the box out in its flow, and the place of the border box in
    /// the parent follows from the boxes before it in that flow, its own style and inline size, and the inline size of
    /// the parent. No margin collapses through the box, so no margin after it joins the margins before it.
    pub(crate) const PLACE_IN_FLOW: Self = Self(16);
    /// Not a size: the place of the border box in the padding box of its containing block follows from its style, its
    /// inline size and the sizes of the containing block, as that of an absolutely positioned box with insets does.
    pub(crate) const PLACE_IN_CONTAINING_BLOCK: Self = Self(32);
    /// The inline size of the border box, as for [`Self::INLINE`], except that the floats before the box in its flow
    /// have a say in it too.
    pub(crate) const INLINE_BESIDE_FLOATS: Self = Self(64);
    /// Not a held size: the inline size of the border box fits the contents of the box, in a space that follows from
    /// the style of the box and its layout input alone. So it holds while nothing changes in the box.
    pub(crate) const INLINE_FITS_CONTENTS: Self = Self(128);

    pub(crate) fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub(crate) fn holds(self, size: Self) -> bool {
        self.0 & size.0 == size.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ItemSizing {
    #[default]
    Unknown,
    FixedGridColumns,
    FlexibleGridColumns,
    FlexColumn {
        line_has_room: bool,
        width_follows_container: bool,
    },
    FlexRowWithDefiniteBasis,
}

/// What the layout of its parent decides about how a box shows, which the link placing the box's fragment holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParentShowFacts {
    /// What the formatting context that placed the box holds of its sizes and its place, whatever changes inside or
    /// beside it.
    pub(crate) size_held: SizeHeld,
    pub(crate) item_sizing: ItemSizing,
    /// For table cells and table-column(-group) boxes: the first grid column the box occupies and the number of grid
    /// columns it spans, so painting can find the cells that originate in a column (CSS 2.2 §17.5.1).
    pub(crate) table_column_index: u32,
    pub(crate) table_column_span: u32,
    /// A cell disappears with its originating row or when every column it spans collapses (CSS 2.2 §17.5.5).
    pub(crate) hidden_by_collapsed_tracks: bool,
    /// For an absolutely positioned box: whether its position-visibility hides it, which hides its contents too.
    pub(crate) hidden_by_position_visibility: bool,
    /// Whether the box lies after the clamp point of a line-clamp container, which hides it.
    pub(crate) is_invisible_for_line_clamp: bool,
    /// The physical clip an ancestor's layout puts on the box and its contents, relative to the box's border box: empty
    /// for a box hidden after a clamp point, and the area before the block-end content edge of a line-clamp container
    /// for a float inside it.
    pub(crate) clip_decided_by_parent: Option<CssPixelRect>,
    /// For a block-level box in the flow of a block container: the margin that flow leaves past the block end of the
    /// box, which is its block-end margin, collapsed with the margins of its contents that collapse through its block
    /// end. For a box that margins collapse through, which sits past the margins before it, that is how much its
    /// block-end margin adds to them. The scrollable overflow of a scroll container ends its in-flow content there.
    pub(crate) block_end_margin_collapsed_in_flow: Option<CssPixels>,
}

impl ParentShowFacts {
    pub(crate) fn hide_after_clamp_point(&mut self) {
        self.is_invisible_for_line_clamp = true;
        self.clip_decided_by_parent = Some(CssPixelRect::default());
    }
}

/// What a link shows of its box apart from the fragment, which change what painting shows of the box while the
/// fragment stays the same: the used margins, which the placement of the box decides, and what the parent decided
/// about how the box shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShownAs {
    pub(crate) margins: geometry::Sides,
    pub(crate) facts: ParentShowFacts,
}

/// Where and how a link places its fragment, apart from its offset. Its insets and margins are physical.
///
/// OPTIMIZATION: A fragment holds a link for each of its children, and each box's row holds the link it committed, so
///               a link holds only what many boxes have: margins, a containing block, the block-end margin that
///               collapsed through, and a place on a line box. The two links share any [`RareLinkPlacement`]
///               until one of them changes it.
#[derive(Clone)]
pub(crate) struct LinkPlacement {
    margins: geometry::Sides,
    /// OPTIMIZATION: The margin and whether there is one are held apart, so the sizes held fit beside them.
    block_end_margin_collapsed_in_flow: CssPixels,
    has_block_end_margin_collapsed_in_flow: bool,
    size_held: SizeHeld,
    pub(crate) item_sizing: ItemSizing,
    pub(crate) containing_block: crate::layout::node_data::NodeSlotId,
    /// The index of the line box the box is on, or [`NOT_ON_A_LINE_BOX`]: every box of a document of inline-level
    /// boxes has one.
    containing_line_box_index: u32,
    rare: Option<std::sync::Arc<RareLinkPlacement>>,
}

const NOT_ON_A_LINE_BOX: u32 = u32::MAX;

/// The parts of a [`LinkPlacement`] that few boxes have any of: insets (a relatively positioned or sticky box), what a
/// table or a line clamp decided about how the box shows, and what the layout of an absolutely positioned box read.
#[derive(Clone, Default, PartialEq)]
struct RareLinkPlacement {
    insets: geometry::Sides,
    table_column_index: u32,
    table_column_span: u32,
    hidden_by_collapsed_tracks: bool,
    hidden_by_position_visibility: bool,
    is_invisible_for_line_clamp: bool,
    clip_decided_by_parent: Option<CssPixelRect>,
    /// Shared, as the inputs are larger than the rest of the link, and layout run cache entries keep copies of links.
    abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
    /// The default scroll shift of a box whose anchor insets its layout resolved, which commit records for the box.
    default_scroll_shift: Option<abspos_inputs::DefaultScrollShift>,
}

const _: () = assert!(size_of::<FragmentLink>() == 56);

impl PartialEq for LinkPlacement {
    fn eq(&self, other: &Self) -> bool {
        self.block_end_margin_collapsed_in_flow() == other.block_end_margin_collapsed_in_flow()
            && self.places_as_apart_from_margin_collapsed_in_flow(other)
    }
}

impl LinkPlacement {
    /// Whether this places the box as `other` does, apart from the margin the flow leaves past its block end.
    pub(crate) fn places_as_apart_from_margin_collapsed_in_flow(&self, other: &Self) -> bool {
        self.margins == other.margins
            && self.size_held == other.size_held
            && self.item_sizing == other.item_sizing
            && self.containing_block == other.containing_block
            && self.containing_line_box_index == other.containing_line_box_index
            && match (&self.rare, &other.rare) {
                (None, None) => true,
                (Some(rare), Some(other_rare)) => rare == other_rare,
                // NB: A placement can still have a rare part after its last rare value has gone.
                (Some(rare), None) | (None, Some(rare)) => **rare == RareLinkPlacement::default(),
            }
    }
}

impl LinkPlacement {
    pub(crate) fn new(
        insets: geometry::Sides,
        shown_as: ShownAs,
        containing_line_box_index: Option<u32>,
        abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
        default_scroll_shift: Option<abspos_inputs::DefaultScrollShift>,
        containing_block: crate::layout::node_data::NodeSlotId,
    ) -> Self {
        let rare = RareLinkPlacement {
            insets,
            table_column_index: shown_as.facts.table_column_index,
            table_column_span: shown_as.facts.table_column_span,
            hidden_by_collapsed_tracks: shown_as.facts.hidden_by_collapsed_tracks,
            hidden_by_position_visibility: shown_as.facts.hidden_by_position_visibility,
            is_invisible_for_line_clamp: shown_as.facts.is_invisible_for_line_clamp,
            clip_decided_by_parent: shown_as.facts.clip_decided_by_parent,
            abspos_layout_inputs,
            default_scroll_shift,
        };
        Self {
            margins: shown_as.margins,
            block_end_margin_collapsed_in_flow: shown_as.facts.block_end_margin_collapsed_in_flow.unwrap_or_default(),
            has_block_end_margin_collapsed_in_flow: shown_as.facts.block_end_margin_collapsed_in_flow.is_some(),
            size_held: shown_as.facts.size_held,
            item_sizing: shown_as.facts.item_sizing,
            containing_block,
            containing_line_box_index: containing_line_box_index.unwrap_or(NOT_ON_A_LINE_BOX),
            rare: (rare != RareLinkPlacement::default()).then(|| std::sync::Arc::new(rare)),
        }
    }

    /// The placement of a box nothing placed.
    #[cfg(test)]
    pub(crate) fn unplaced() -> Self {
        Self {
            margins: geometry::Sides::default(),
            block_end_margin_collapsed_in_flow: CssPixels::default(),
            has_block_end_margin_collapsed_in_flow: false,
            size_held: SizeHeld::NONE,
            item_sizing: ItemSizing::default(),
            containing_block: crate::layout::node_data::NodeSlotId::INVALID,
            containing_line_box_index: NOT_ON_A_LINE_BOX,
            rare: None,
        }
    }

    fn rare_mut(&mut self) -> &mut RareLinkPlacement {
        std::sync::Arc::make_mut(self.rare.get_or_insert_with(Default::default))
    }

    pub(crate) fn margins(&self) -> geometry::Sides {
        self.margins
    }

    pub(crate) fn insets(&self) -> geometry::Sides {
        self.rare
            .as_ref()
            .map_or_else(geometry::Sides::default, |rare| rare.insets)
    }

    #[cfg(test)]
    pub(crate) fn set_insets(&mut self, insets: geometry::Sides) {
        self.rare_mut().insets = insets;
    }

    /// Count the shared placement and its layout inputs once across all fragment links.
    pub(crate) fn heap_bytes(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        let Some(rare) = &self.rare else { return 0 };
        let bytes = sizer.arc_shallow(rare);
        if bytes == 0 {
            return 0;
        }
        bytes
            + rare
                .abspos_layout_inputs
                .as_ref()
                .map_or(0, |inputs| sizer.arc_shallow(inputs))
    }

    /// What the parent decided about how the box shows.
    pub(crate) fn show_facts(&self) -> ParentShowFacts {
        let rare = self.rare.as_deref();
        ParentShowFacts {
            table_column_index: rare.map_or(0, |rare| rare.table_column_index),
            table_column_span: rare.map_or(0, |rare| rare.table_column_span),
            hidden_by_collapsed_tracks: rare.is_some_and(|rare| rare.hidden_by_collapsed_tracks),
            hidden_by_position_visibility: rare.is_some_and(|rare| rare.hidden_by_position_visibility),
            is_invisible_for_line_clamp: rare.is_some_and(|rare| rare.is_invisible_for_line_clamp),
            clip_decided_by_parent: rare.and_then(|rare| rare.clip_decided_by_parent),
            block_end_margin_collapsed_in_flow: self.block_end_margin_collapsed_in_flow(),
            size_held: self.size_held,
            item_sizing: self.item_sizing,
        }
    }

    pub(crate) fn shown_as(&self) -> ShownAs {
        ShownAs {
            margins: self.margins,
            facts: self.show_facts(),
        }
    }

    pub(crate) fn is_invisible_for_line_clamp(&self) -> bool {
        self.rare.as_ref().is_some_and(|rare| rare.is_invisible_for_line_clamp)
    }

    pub(crate) fn hidden_by_collapsed_tracks(&self) -> bool {
        self.rare.as_ref().is_some_and(|rare| rare.hidden_by_collapsed_tracks)
    }

    pub(crate) fn hidden_by_position_visibility(&self) -> bool {
        self.rare
            .as_ref()
            .is_some_and(|rare| rare.hidden_by_position_visibility)
    }

    pub(crate) fn clip_decided_by_parent(&self) -> Option<CssPixelRect> {
        self.rare.as_ref().and_then(|rare| rare.clip_decided_by_parent)
    }

    pub(crate) fn set_clip_decided_by_parent(&mut self, clip: Option<CssPixelRect>) {
        if self.clip_decided_by_parent() != clip {
            self.rare_mut().clip_decided_by_parent = clip;
        }
    }

    pub(crate) fn set_block_end_margin_collapsed_in_flow(&mut self, margin: CssPixels) {
        self.block_end_margin_collapsed_in_flow = margin;
        self.has_block_end_margin_collapsed_in_flow = true;
    }

    pub(crate) fn block_end_margin_collapsed_in_flow(&self) -> Option<CssPixels> {
        self.has_block_end_margin_collapsed_in_flow
            .then_some(self.block_end_margin_collapsed_in_flow)
    }

    /// Which sizes of the box the formatting context that placed it took from its style and layout input alone.
    pub(crate) fn size_held(&self) -> SizeHeld {
        self.size_held
    }

    pub(crate) fn containing_line_box_index(&self) -> Option<u32> {
        (self.containing_line_box_index != NOT_ON_A_LINE_BOX).then_some(self.containing_line_box_index)
    }

    pub(crate) fn containing_line_box_index_mut(&mut self) -> Option<&mut u32> {
        (self.containing_line_box_index != NOT_ON_A_LINE_BOX).then_some(&mut self.containing_line_box_index)
    }

    pub(crate) fn abspos_layout_inputs(&self) -> Option<&std::sync::Arc<abspos_inputs::AbsposLayoutInputs>> {
        self.rare.as_ref().and_then(|rare| rare.abspos_layout_inputs.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn set_abspos_layout_inputs(
        &mut self,
        inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
    ) {
        self.rare_mut().abspos_layout_inputs = inputs;
    }

    pub(crate) fn default_scroll_shift(&self) -> Option<abspos_inputs::DefaultScrollShift> {
        self.rare.as_ref().and_then(|rare| rare.default_scroll_shift)
    }

    /// The placement of a box that `facts` and `cells` describe in `frame`.
    fn of_box(
        facts: &run_state::FactsDecidedByParent,
        cells: &used_values::RootInputCells,
        abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
        containing_line_box_index: Option<u32>,
        frame: geometry::Frame,
    ) -> Self {
        let insets = facts.used_insets;
        Self::new(
            geometry::Sides {
                top: insets.top,
                right: insets.right,
                bottom: insets.bottom,
                left: insets.left,
            }
            .in_frame(frame, geometry::Frame::PHYSICAL),
            ShownAs {
                margins: cells.margins().in_frame(frame, geometry::Frame::PHYSICAL),
                facts: facts.fragment_facts.show,
            },
            containing_line_box_index,
            abspos_layout_inputs,
            facts.default_scroll_shift,
            facts
                .placement
                .map_or(crate::layout::node_data::NodeSlotId::INVALID, |placement| {
                    placement.containing_block
                }),
        )
    }
}

#[derive(Clone)]
pub(crate) struct FragmentLink {
    pub(crate) fragment: std::sync::Arc<Fragment>,
    /// The physical offset of the content box of the fragment's box in the content box of its containing block.
    pub(crate) offset: FfiCssPixelPoint,
    pub(crate) placement: LinkPlacement,
}

/// The physical offset of a content box of physical size `content_size` that lies at `offset_in_frame` in the content
/// box of a containing block of physical size `containing_block_size`, which lays out its contents in `frame`.
fn physical_offset(
    offset_in_frame: FfiCssPixelPoint,
    frame: geometry::Frame,
    content_size: FfiCssPixelSize,
    containing_block_size: FfiCssPixelSize,
) -> FfiCssPixelPoint {
    if frame.is_physical() {
        return offset_in_frame;
    }
    let size_in_frame = frame.size_from_physical(content_size);
    frame
        .rect_to_physical(
            CssPixelRect::new(
                offset_in_frame.x,
                offset_in_frame.y,
                size_in_frame.width,
                size_in_frame.height,
            ),
            containing_block_size,
        )
        .location()
        .into()
}

/// A link the builder holds until the physical size of its containing block is known, with its offset in `frame`, the
/// frame in which the containing block lays out its contents.
#[derive(Clone)]
pub(crate) struct PendingLink {
    fragment: std::sync::Arc<Fragment>,
    offset_in_frame: FfiCssPixelPoint,
    frame: geometry::Frame,
    placement: LinkPlacement,
    /// The physical content size of the containing block, once the builder knows it.
    containing_block_size: Option<FfiCssPixelSize>,
}

impl PendingLink {
    /// A link of `fragment` at `offset_in_frame` in `frame`, placed as `placement` says, whose containing block's size
    /// the builder works out once it attaches the link.
    pub(crate) fn new(
        fragment: std::sync::Arc<Fragment>,
        offset_in_frame: FfiCssPixelPoint,
        frame: geometry::Frame,
        placement: LinkPlacement,
    ) -> Self {
        Self {
            fragment,
            offset_in_frame,
            frame,
            placement,
            containing_block_size: None,
        }
    }

    pub(super) fn fragment(&self) -> &Fragment {
        &self.fragment
    }

    pub(crate) fn placement(&self) -> &LinkPlacement {
        &self.placement
    }

    /// What this link places otherwise than `other`: which of the fragment, or what it holds, the offset, the frame,
    /// the placement and the containing block size differ.
    pub(crate) fn differences_from(&self, other: &Self) -> Vec<String> {
        let mut differences = Vec::new();
        if let Err(difference) =
            super::run_repeatability::compare_fragments(self.fragment.node, &other.fragment, &self.fragment)
        {
            differences.push(difference);
        }
        if self.offset_in_frame != other.offset_in_frame {
            differences.push(format!(
                "offset {:?} / {:?}",
                self.offset_in_frame, other.offset_in_frame
            ));
        }
        if self.frame != other.frame {
            differences.push("frame".to_owned());
        }
        if self.placement != other.placement {
            differences.push(format!(
                "placement {:?} / {:?}",
                self.placement.shown_as(),
                other.placement.shown_as()
            ));
        }
        if self.containing_block_size != other.containing_block_size {
            differences.push(format!(
                "containing block size {:?} / {:?}",
                self.containing_block_size, other.containing_block_size
            ));
        }
        differences
    }

    fn into_link(self, containing_block_size: FfiCssPixelSize) -> FragmentLink {
        FragmentLink {
            offset: physical_offset(
                self.offset_in_frame,
                self.frame,
                self.fragment.sides.content_size,
                containing_block_size,
            ),
            fragment: self.fragment,
            placement: self.placement,
        }
    }
}

/// The physical content size `node` committed, or none for a box without a committed fragment.
pub(crate) fn committed_content_size_of(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
) -> FfiCssPixelSize {
    if node.is_invalid() {
        return FfiCssPixelSize::default();
    }
    crate::painting::paint_read::GeometryRead::with_committed_fragment_link(pass.arena(), node, |link| {
        link.map(|link| link.fragment.sides.content_size).unwrap_or_default()
    })
}

fn same_allocation<T>(left: Option<&std::sync::Arc<T>>, right: Option<&std::sync::Arc<T>>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => std::sync::Arc::ptr_eq(left, right),
        _ => false,
    }
}

impl Fragment {
    pub(crate) fn collapsed_table_borders(
        &self,
    ) -> Option<&std::sync::Arc<table_formatting_context::OwnedCollapsedTableBorders>> {
        match self.payload.as_deref()? {
            FcPayload::Table(borders) => Some(borders),
            _ => None,
        }
    }

    pub(crate) fn grid(&self) -> Option<&GridPayload> {
        match self.payload.as_deref()? {
            FcPayload::Grid(grid) => Some(grid),
            _ => None,
        }
    }

    pub(crate) fn flex_layout_data(&self) -> Option<&std::sync::Arc<formatting_context::FlexLayoutData>> {
        match self.payload.as_deref()? {
            FcPayload::Flex(data) => Some(data),
            _ => None,
        }
    }

    pub(crate) fn multicol_layout_data(&self) -> Option<&std::sync::Arc<fragmentation::MulticolLayoutData>> {
        match self.payload.as_deref()? {
            FcPayload::Multicol(data) => Some(data),
            _ => None,
        }
    }

    pub(crate) fn math_paint_data(&self) -> Option<&std::sync::Arc<math_formatting_context::MathPaintData>> {
        match self.payload.as_deref()? {
            FcPayload::Math(data) => Some(data),
            _ => None,
        }
    }

    pub(crate) fn svg(&self) -> Option<&SvgPayload> {
        match self.payload.as_deref()? {
            FcPayload::Svg(svg) => Some(svg.as_ref()),
            _ => None,
        }
    }

    fn builds_identically_to(&self, previous: &Fragment) -> bool {
        std::ptr::eq(self, previous)
            || self.scrollable_overflow == previous.scrollable_overflow
                && self.builds_like_apart_from_overflow(previous)
    }

    fn builds_like_apart_from_overflow(&self, previous: &Fragment) -> bool {
        self.has_same_box_properties(previous)
            && self.outer_links == previous.outer_links
            && self.holds_same_contents_as(previous)
    }

    pub(crate) fn with_scrollable_overflow(
        &self,
        scrollable_overflow: fragment_overflow::FragmentScrollableOverflow,
    ) -> Self {
        self.with_scrollable_overflow_and_children(scrollable_overflow, self.children.clone())
    }

    fn with_scrollable_overflow_and_children(
        &self,
        scrollable_overflow: fragment_overflow::FragmentScrollableOverflow,
        children: Box<[FragmentLink]>,
    ) -> Self {
        Self {
            identity: self.identity,
            node: self.node,
            sides: self.sides,
            line_data: self.line_data.clone(),
            payload: self.payload.clone(),
            line_clamp: self.line_clamp,
            breaks: self.breaks,
            scrollable_overflow,
            outer_links: self.outer_links,
            children,
        }
    }

    /// Whether the fragment holds links of boxes whose containing block is `node`.
    fn holds_links_contained_by(&self, node: crate::layout::node_data::NodeSlotId) -> bool {
        self.outer_links != OuterLinks::None && self.children.iter().any(|link| link.placement.containing_block == node)
    }

    /// Whether the fragment holds the very lines and child fragments `previous` holds, placed the same way.
    // NB: Where the lines of a vertical writing mode are on the physical plane depends on the size of the content box.
    pub(crate) fn holds_same_contents_as(&self, previous: &Fragment) -> bool {
        same_allocation(self.line_data.as_ref(), previous.line_data.as_ref())
            && (self.sides.content_size == previous.sides.content_size
                || self
                    .line_data
                    .as_ref()
                    .is_none_or(|lines| lines.writing_mode == crate::css::css_enums::writing_mode::HORIZONTAL_TB))
            && self.children.len() == previous.children.len()
            && self
                .children
                .iter()
                .zip(&previous.children)
                .all(|(link, previous_link)| link.places_same_fragment_identically_to(previous_link))
    }

    /// Box properties excluding inline content and child fragments. Painting compares those
    /// separately: a new descendant fragment does not necessarily change this box's commands.
    pub(crate) fn has_same_box_properties(&self, previous: &Fragment) -> bool {
        self.has_same_box_properties_comparing_payloads(previous, FcPayload::eq)
    }

    /// Box properties excluding inline content and child fragments, with payloads compared by value.
    pub(crate) fn has_same_box_properties_comparing_payloads_by_value(&self, previous: &Fragment) -> bool {
        self.has_same_box_properties_comparing_payloads(previous, FcPayload::same_value)
    }

    /// Whether the layout handed the fragment payloads of the same values as `previous`.
    pub(crate) fn has_payloads_of_same_value_as(&self, previous: &Fragment) -> bool {
        self.has_payloads_matching(previous, FcPayload::same_value)
    }

    fn has_payloads_matching(&self, previous: &Fragment, same_payload: fn(&FcPayload, &FcPayload) -> bool) -> bool {
        self.line_clamp == previous.line_clamp
            && match (self.payload.as_deref(), previous.payload.as_deref()) {
                (None, None) => true,
                (Some(payload), Some(previous_payload)) => same_payload(payload, previous_payload),
                _ => false,
            }
    }

    fn has_same_box_properties_comparing_payloads(
        &self,
        previous: &Fragment,
        same_payload: fn(&FcPayload, &FcPayload) -> bool,
    ) -> bool {
        self.node == previous.node
            && self.sides == previous.sides
            && self.breaks == previous.breaks
            && self.has_payloads_matching(previous, same_payload)
    }

    pub(crate) fn has_same_child_placements(&self, previous: &Fragment) -> bool {
        self.children.len() == previous.children.len()
            && self
                .children
                .iter()
                .zip(&previous.children)
                .all(|(link, previous_link)| link.has_same_placement(previous_link))
    }

    pub(crate) fn has_same_child_sequence(&self, previous: &Fragment) -> bool {
        self.children.len() == previous.children.len()
            && self
                .children
                .iter()
                .zip(&previous.children)
                .all(|(a, b)| a.fragment.node == b.fragment.node)
    }

    pub(crate) fn has_same_inline_content(&self, previous: &Fragment) -> bool {
        match (&self.line_data, &previous.line_data) {
            (None, None) => true,
            (Some(content), Some(previous_content)) => {
                std::sync::Arc::ptr_eq(content, previous_content) || content == previous_content
            }
            _ => false,
        }
    }

    fn has_same_inline_item_order(&self, previous: &Fragment) -> bool {
        match (&self.line_data, &previous.line_data) {
            (Some(content), Some(previous_content)) => content.has_same_item_order(previous_content),
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LinkChange {
    pub(crate) fragment_identity_changed: bool,
    pub(crate) box_properties_changed: bool,
    pub(crate) inline_content_changed: bool,
    pub(crate) inline_item_order_changed: bool,
    pub(crate) child_sequence_changed: bool,
    pub(crate) offset_changed: bool,
    pub(crate) placement_changed: bool,
    pub(crate) shown_as_changed: bool,
    pub(crate) content_size_change: Option<(FfiCssPixelSize, FfiCssPixelSize)>,
    pub(crate) scrollable_overflow_changed: bool,
    pub(crate) had_scrollable_overflow: bool,
    pub(crate) hidden_from_display_changed: bool,
    pub(crate) paint_order_link_inputs_changed: bool,
}

impl LinkChange {
    pub(crate) fn changes_what_the_box_itself_shows(&self) -> bool {
        self.placement_changed || self.box_properties_changed || self.inline_content_changed
    }
}

impl FragmentLink {
    /// A link placing a fresh, empty fragment of `node` at the origin.
    #[cfg(test)]
    pub(crate) fn for_test(node: crate::layout::node_data::NodeSlotId) -> Self {
        Self {
            fragment: std::sync::Arc::new(Fragment {
                identity: 1,
                node,
                sides: BoxSides::default(),
                line_data: None,
                payload: None,
                line_clamp: LineClampFacts::default(),
                breaks: BreakFacts::default(),
                scrollable_overflow: Default::default(),
                outer_links: OuterLinks::None,
                children: Box::default(),
            }),
            offset: Default::default(),
            placement: LinkPlacement::unplaced(),
        }
    }

    /// The offset of the link's content box in the content box of its containing block, read in `frame`, where the
    /// containing block's content box has the physical size `containing_block_size`.
    pub(crate) fn offset_in_frame(
        &self,
        frame: geometry::Frame,
        containing_block_size: FfiCssPixelSize,
    ) -> FfiCssPixelPoint {
        if frame.is_physical() {
            return self.offset;
        }
        frame
            .rect_from_physical(
                CssPixelRect::new(
                    self.offset.x,
                    self.offset.y,
                    self.fragment.sides.content_size.width,
                    self.fragment.sides.content_size.height,
                ),
                containing_block_size,
            )
            .location()
            .into()
    }

    pub(crate) fn places_same_fragment_identically_to(&self, previous: &FragmentLink) -> bool {
        std::sync::Arc::ptr_eq(&self.fragment, &previous.fragment) && self.has_same_placement(previous)
    }

    pub(crate) fn has_same_placement(&self, previous: &FragmentLink) -> bool {
        self.fragment.node == previous.fragment.node
            && self.offset == previous.offset
            && self.placement == previous.placement
    }

    pub(crate) fn change_from(&self, previous: Option<&FragmentLink>) -> LinkChange {
        let fragment = &*self.fragment;
        let previous_fragment = previous.map(|previous| &*previous.fragment);
        let fragment_identity_changed = previous_fragment.is_none_or(|previous| previous.identity != fragment.identity);
        let new_fragment_differs_in = |is_same: fn(&Fragment, &Fragment) -> bool| {
            fragment_identity_changed && previous_fragment.is_none_or(|previous| !is_same(fragment, previous))
        };
        let inline_content_changed = new_fragment_differs_in(Fragment::has_same_inline_content);
        let content_size = fragment.sides.content_size;
        let previous_content_size = previous_fragment
            .map(|previous| previous.sides.content_size)
            .unwrap_or_default();
        let previous_scrollable_overflow = previous_fragment
            .map(|previous| previous.scrollable_overflow)
            .unwrap_or_default();
        let hidden_from_display_changed = previous.is_some_and(|previous| {
            previous.placement.hidden_by_position_visibility() != self.placement.hidden_by_position_visibility()
                || previous.placement.hidden_by_collapsed_tracks() != self.placement.hidden_by_collapsed_tracks()
        });
        LinkChange {
            fragment_identity_changed,
            box_properties_changed: new_fragment_differs_in(Fragment::has_same_box_properties),
            inline_content_changed,
            inline_item_order_changed: inline_content_changed
                && new_fragment_differs_in(Fragment::has_same_inline_item_order),
            child_sequence_changed: new_fragment_differs_in(Fragment::has_same_child_sequence),
            offset_changed: previous.is_none_or(|previous| previous.offset != self.offset),
            placement_changed: previous.is_none_or(|previous| !self.has_same_placement(previous)),
            shown_as_changed: previous
                .is_none_or(|previous| previous.placement.shown_as() != self.placement.shown_as()),
            content_size_change: (previous_content_size != content_size)
                .then_some((previous_content_size, content_size)),
            scrollable_overflow_changed: previous_scrollable_overflow != fragment.scrollable_overflow,
            had_scrollable_overflow: previous_scrollable_overflow.has_scrollable_overflow,
            hidden_from_display_changed,
            paint_order_link_inputs_changed: previous.is_none_or(|previous| {
                previous.placement.containing_block != self.placement.containing_block
                    || hidden_from_display_changed
                    || previous.fragment.collapsed_table_borders().is_some()
                        != fragment.collapsed_table_borders().is_some()
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnchorCandidate {
    pub(crate) node: crate::layout::node_data::NodeSlotId,
    pub(crate) border_box_rect: CssPixelRect,
    pub(crate) coordinate_space_box: crate::layout::node_data::NodeSlotId,
}

/// The padding-box rect of an inline box that acts as an abspos containing
/// block, spanning its first and last content lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InlineContainingBlockRect {
    pub(crate) inline_box: crate::layout::node_data::NodeSlotId,
    pub(crate) rect: CssPixelRect,
    pub(crate) coordinate_space_box: crate::layout::node_data::NodeSlotId,
}

/// Containing block info a formatting context computed for a pending abspos
/// child it does not itself register (a grid supplying its grid area to deep
/// descendants). The rect is relative to the containing block's own content
/// origin, so the contribution never rebases; it travels as-is to whichever
/// run drains the child and is joined by child-box identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AbsposContainingBlockInfoContribution {
    pub(crate) child_box: crate::layout::node_data::NodeSlotId,
    pub(crate) info: abspos_inputs::AbsposContainingBlockInfo,
}

trait PropagatedPayload {
    fn coordinate_space_box(&self) -> crate::layout::node_data::NodeSlotId;
    fn set_coordinate_space_box(&mut self, node: crate::layout::node_data::NodeSlotId);
    fn translate_by(&mut self, offset: FfiCssPixelPoint);
    /// Maps the payload from frame `from` to frame `to`, within a box whose content box has the physical size
    /// `container_size`.
    fn move_to_frame(&mut self, from: geometry::Frame, to: geometry::Frame, container_size: FfiCssPixelSize);
}

impl PropagatedPayload for abspos_inputs::PendingAbsposChild {
    fn coordinate_space_box(&self) -> crate::layout::node_data::NodeSlotId {
        self.coordinate_space_box
    }
    fn set_coordinate_space_box(&mut self, node: crate::layout::node_data::NodeSlotId) {
        self.coordinate_space_box = node;
    }
    fn translate_by(&mut self, offset: FfiCssPixelPoint) {
        self.static_position_rect =
            formatting_context::translate_static_position_rect(self.static_position_rect, offset);
    }
    fn move_to_frame(&mut self, from: geometry::Frame, to: geometry::Frame, container_size: FfiCssPixelSize) {
        self.static_position_rect = self.static_position_rect.in_frame(from, to, container_size);
    }
}

impl PropagatedPayload for InlineContainingBlockRect {
    fn coordinate_space_box(&self) -> crate::layout::node_data::NodeSlotId {
        self.coordinate_space_box
    }
    fn set_coordinate_space_box(&mut self, node: crate::layout::node_data::NodeSlotId) {
        self.coordinate_space_box = node;
    }
    fn translate_by(&mut self, offset: FfiCssPixelPoint) {
        self.rect.x += offset.x;
        self.rect.y += offset.y;
    }
    fn move_to_frame(&mut self, from: geometry::Frame, to: geometry::Frame, container_size: FfiCssPixelSize) {
        self.rect = from.rect_in(self.rect, to, container_size);
    }
}

impl PropagatedPayload for AnchorCandidate {
    fn coordinate_space_box(&self) -> crate::layout::node_data::NodeSlotId {
        self.coordinate_space_box
    }
    fn set_coordinate_space_box(&mut self, node: crate::layout::node_data::NodeSlotId) {
        self.coordinate_space_box = node;
    }
    fn translate_by(&mut self, offset: FfiCssPixelPoint) {
        self.border_box_rect.x += offset.x;
        self.border_box_rect.y += offset.y;
    }
    fn move_to_frame(&mut self, from: geometry::Frame, to: geometry::Frame, container_size: FfiCssPixelSize) {
        self.border_box_rect = from.rect_in(self.border_box_rect, to, container_size);
    }
}

/// How payloads laid out in the frame a placed box establishes map into the frame of its containing block.
#[derive(Clone, Copy)]
struct PlacedBoxFrames {
    own: geometry::Frame,
    containing_block: geometry::Frame,
    physical_content_size: FfiCssPixelSize,
}

fn propagate_payload_into_containing_block_space<Payload: PropagatedPayload>(
    payload: &mut Payload,
    placed_box: crate::layout::node_data::NodeSlotId,
    containing_block: Option<crate::layout::node_data::NodeSlotId>,
    placed_box_content_offset: FfiCssPixelPoint,
    frames: Option<PlacedBoxFrames>,
) {
    if payload.coordinate_space_box() == placed_box
        && let Some(containing_block) = containing_block
    {
        if let Some(frames) = frames {
            payload.move_to_frame(frames.own, frames.containing_block, frames.physical_content_size);
        }
        payload.translate_by(placed_box_content_offset);
        payload.set_coordinate_space_box(containing_block);
    }
}

fn propagate_payload_toward_run_root_space<Payload: PropagatedPayload>(
    payload: &mut Payload,
    run_root: crate::layout::node_data::NodeSlotId,
    placed_boxes: &PlacementsOfBuilder<'_>,
    pass: &LayoutPass<'_>,
) {
    while payload.coordinate_space_box() != run_root {
        let Some(placement) = placed_boxes.placement_of(payload.coordinate_space_box()) else {
            break;
        };
        payload.translate_by(placement.content_offset_in_containing_block);
        let containing_block = placed_boxes.placement_containing_block(pass, payload.coordinate_space_box(), run_root);
        if containing_block.is_invalid() {
            break;
        }
        payload.set_coordinate_space_box(containing_block);
    }
}

/// Moves by `offset` the payloads among `payloads` that are in the coordinate space of `space`.
fn translate_payloads_in_space_of<Payload: PropagatedPayload>(
    payloads: &mut [Payload],
    space: crate::layout::node_data::NodeSlotId,
    offset: FfiCssPixelPoint,
) {
    for payload in payloads
        .iter_mut()
        .filter(|payload| payload.coordinate_space_box() == space)
    {
        payload.translate_by(offset);
    }
}

fn sort_in_tree_order(entries: &mut [abspos_inputs::PendingAbsposChild], pass: &LayoutPass<'_>) {
    entries.sort_by(|left, right| {
        if left.child_box == right.child_box {
            std::cmp::Ordering::Equal
        } else if pass.is_before(left.child_box, right.child_box) {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });
}

/// https://drafts.csswg.org/css-anchor-position-1/#acceptable-anchor-element
/// Sorts `entries` so that the boxes of a containing block come after those of the containing blocks inside it, and in
/// tree order otherwise.
/// NB: An anchor must be laid out before the box that refers to it, and an absolutely positioned anchor may be in a
///     containing block inside the box's own: a relatively positioned inline box, whose boxes are laid out with those
///     of the block around it. Boxes in containing blocks neither of which is inside the other cannot refer to each
///     other.
fn sort_nested_containing_blocks_first(entries: &mut [abspos_inputs::PendingAbsposChild], pass: &LayoutPass<'_>) {
    use std::cmp::Ordering;
    let in_tree_order = |left: Node, right: Node| {
        if left == right {
            Ordering::Equal
        } else if pass.is_before(left, right) {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    };
    let containing_block = |entry: &abspos_inputs::PendingAbsposChild| {
        let inline_containing_block = entry.inline_containing_block();
        if inline_containing_block.is_invalid() {
            entry.containing_block()
        } else {
            inline_containing_block
        }
    };
    entries.sort_by(|left, right| {
        let (left_block, right_block) = (containing_block(left), containing_block(right));
        if left_block != right_block {
            if pass.is_ancestor(left_block, right_block, Node::INVALID) {
                return Ordering::Greater;
            }
            if pass.is_ancestor(right_block, left_block, Node::INVALID) {
                return Ordering::Less;
            }
        }
        in_tree_order(left.child_box, right.child_box)
    });
}

/// The sizes and box sides of a box, in the frame `frame`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellsInFrame {
    pub(crate) cells: used_values::RootInputCells,
    pub(crate) frame: geometry::Frame,
}

/// The slots a run placed so far, and the sizes and box sides of each placed box that may be the containing block of
/// absolutely positioned boxes, as the run placed it, keyed by slot.
#[derive(Default)]
pub(crate) struct PlacedBoxes {
    placed_slots: Vec<u32>,
    cells_of_abspos_containing_blocks: HashMap<u32, CellsInFrame>,
    /// The scrollable containing block of the run's root, where that reaches beyond its padding box, relative to the
    /// content box of the root and in the frame the root establishes.
    scrollable_containing_block_of_root: Option<geometry::LogicalRect>,
}

#[derive(Clone, Copy)]
struct PlacedBoxSlot {
    builder: u64,
    placement: run_state::BoxPlacement,
    /// The physical size of the box's content box, once the builder built the box's fragment.
    physical_content_size: Option<FfiCssPixelSize>,
}

impl Default for PlacedBoxSlot {
    fn default() -> Self {
        Self {
            builder: 0,
            placement: run_state::BoxPlacement {
                content_offset_in_containing_block: FfiCssPixelPoint::default(),
                containing_block: crate::layout::node_data::NodeSlotId::INVALID,
            },
            physical_content_size: None,
        }
    }
}

#[derive(Default)]
pub(super) struct FragmentBuilderBuffers {
    pending_fragments: HashMap<u32, PendingFragment>,
    placed_boxes: PlacedBoxes,
}

#[derive(Default)]
pub(crate) struct FragmentBuilderScratch {
    placed_box_slots: super::pass_column::PassColumn<PlacedBoxSlot>,
}

fn next_unique_identity(worker: &super::layout_pass::WorkerScratch) -> u64 {
    const IDENTITIES_PER_RESERVATION: u64 = 1024;
    static NEXT_UNRESERVED_IDENTITY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let reserved = &worker.reserved_unique_identities;
    let mut identities = reserved.replace(0..0);
    if identities.is_empty() {
        let first =
            NEXT_UNRESERVED_IDENTITY.fetch_add(IDENTITIES_PER_RESERVATION, std::sync::atomic::Ordering::Relaxed);
        identities = first..first + IDENTITIES_PER_RESERVATION;
    }
    let identity = identities.start;
    reserved.set(identity + 1..identities.end);
    identity
}

impl FragmentBuilderScratch {
    fn place(
        &self,
        builder: u64,
        node: crate::layout::node_data::NodeSlotId,
        placement: run_state::BoxPlacement,
        physical_content_size: Option<FfiCssPixelSize>,
    ) -> bool {
        self.placed_box_slots.with_row_mut(node.slot_index() as usize, |slot| {
            let was_placed_by_builder = slot.builder == builder;
            *slot = PlacedBoxSlot {
                builder,
                placement,
                physical_content_size,
            };
            was_placed_by_builder
        })
    }

    fn note_physical_content_size(
        &self,
        builder: u64,
        node: crate::layout::node_data::NodeSlotId,
        physical_content_size: FfiCssPixelSize,
    ) {
        self.placed_box_slots.with_row_mut(node.slot_index() as usize, |slot| {
            if slot.builder == builder {
                slot.physical_content_size = Some(physical_content_size);
            }
        });
    }

    fn placement_by(
        &self,
        builder: u64,
        node: crate::layout::node_data::NodeSlotId,
    ) -> Option<run_state::BoxPlacement> {
        self.placed_box_slots.with_row(node.slot_index() as usize, |slot| {
            slot.filter(|slot| slot.builder == builder).map(|slot| slot.placement)
        })
    }

    pub(super) fn cover_slots(&mut self, slot_count: usize) {
        self.placed_box_slots.cover_slots(slot_count);
    }

    /// Lets go of where the last pass placed its boxes, which no later pass reads.
    pub(super) fn trim(&mut self) {
        let covered_rows = self.placed_box_slots.covered_rows();
        self.placed_box_slots = Default::default();
        self.placed_box_slots.cover_slots(covered_rows);
    }
}

fn take_spare_fragment_builder_buffers(worker: &super::layout_pass::WorkerScratch) -> FragmentBuilderBuffers {
    worker
        .spare_fragment_builder_buffers
        .borrow_mut()
        .pop()
        .unwrap_or_default()
}

fn return_spare_fragment_builder_buffers(worker: &super::layout_pass::WorkerScratch, buffers: FragmentBuilderBuffers) {
    worker.spare_fragment_builder_buffers.borrow_mut().push(buffers);
}

pub(crate) struct PlacementsOfBuilder<'scratch> {
    scratch: &'scratch FragmentBuilderScratch,
    builder: u64,
}

impl PlacementsOfBuilder<'_> {
    pub(crate) fn placement_of(&self, node: crate::layout::node_data::NodeSlotId) -> Option<run_state::BoxPlacement> {
        self.scratch.placement_by(self.builder, node)
    }

    pub(crate) fn is_placed(&self, node: crate::layout::node_data::NodeSlotId) -> bool {
        self.placement_of(node).is_some()
    }

    /// The physical size of the content box of `node`, where the builder placed the box and built its fragment.
    fn physical_content_size_of(&self, node: crate::layout::node_data::NodeSlotId) -> Option<FfiCssPixelSize> {
        self.scratch
            .placed_box_slots
            .with_row(node.slot_index() as usize, |slot| {
                slot.filter(|slot| slot.builder == self.builder)
                    .and_then(|slot| slot.physical_content_size)
            })
    }

    /// The containing block `node` is placed in, or for a box not placed in one yet, the containing block it is laid
    /// out in, within the run rooted at `run_root`.
    pub(crate) fn placement_containing_block(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
        run_root: crate::layout::node_data::NodeSlotId,
    ) -> crate::layout::node_data::NodeSlotId {
        match self.placement_of(node) {
            Some(placement) if !placement.containing_block.is_invalid() => placement.containing_block,
            _ => formatting_context::containing_block_laid_out_in(pass, node, run_root),
        }
    }

    /// Whether the placements of the boxes from the coordinate space box `space` up lead to `run_root`.
    fn chain_of_space_reaches(
        &self,
        mut space: crate::layout::node_data::NodeSlotId,
        run_root: crate::layout::node_data::NodeSlotId,
        pass: &LayoutPass<'_>,
    ) -> bool {
        while space != run_root {
            if !self.is_placed(space) {
                return false;
            }
            space = self.placement_containing_block(pass, space, run_root);
        }
        true
    }
}

/// The fragment the box of `candidate` committed, where `candidate` builds identically to it. A fragment that continues
/// in another fragment of its box matches none.
pub(crate) fn previously_committed_fragment_matching(
    pass: &LayoutPass<'_>,
    candidate: &Fragment,
) -> Option<std::sync::Arc<Fragment>> {
    previously_committed_fragment_where(pass, candidate, Fragment::builds_identically_to)
}

fn previously_committed_fragment_like(pass: &LayoutPass<'_>, candidate: &Fragment) -> Option<std::sync::Arc<Fragment>> {
    previously_committed_fragment_where(pass, candidate, Fragment::builds_like_apart_from_overflow)
}

fn previously_committed_fragment_where(
    pass: &LayoutPass<'_>,
    candidate: &Fragment,
    matches: impl FnOnce(&Fragment, &Fragment) -> bool,
) -> Option<std::sync::Arc<Fragment>> {
    if candidate.breaks.box_is_broken() || !pass.has_committed_fragment_link(candidate.node) {
        return None;
    }
    pass.arena()
        .with_committed_fragment_link(candidate.node, |previous_link| {
            previous_link
                .filter(|previous_link| matches(candidate, &previous_link.fragment))
                .map(|previous_link| previous_link.fragment.clone())
        })
}

/// What the placement of a box shows of the box's own layout, in the frame of the run that places it: the fragment shows
/// its sizes, borders, paddings and lines, and the link shows its margins.
#[derive(Clone)]
pub(crate) struct FragmentGeometry {
    pub(crate) cells: used_values::RootInputCells,
    pub(crate) line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
}

struct PhysicalFragmentGeometry {
    sides: BoxSides,
    line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
}

impl FragmentGeometry {
    fn into_physical(self, frame: geometry::Frame) -> PhysicalFragmentGeometry {
        PhysicalFragmentGeometry {
            sides: self.cells.box_sides().in_frame(frame, geometry::Frame::PHYSICAL),
            line_data: self.line_data,
        }
    }
}

/// How the physical offsets of boxes in a content box whose contents use `frame` move as the content box goes from
/// the physical size `from` to `to`: along each axis the frame reverses, they keep their distance from the far edge.
fn shift_of_contents(frame: geometry::Frame, from: FfiCssPixelSize, to: FfiCssPixelSize) -> FfiCssPixelPoint {
    FfiCssPixelPoint {
        x: if frame.vertical_axis_is_reversed() {
            to.width - from.width
        } else {
            CssPixels::default()
        },
        y: if frame.horizontal_axis_is_reversed() {
            to.height - from.height
        } else {
            CssPixels::default()
        },
    }
}

/// A fragment like `fragment` whose links of boxes contained by `containing_block` are moved by `shift`, and whose
/// outer links are then `outer_links`.
fn fragment_with_contained_links_moved(
    pass: &LayoutPass<'_>,
    fragment: &Fragment,
    containing_block: crate::layout::node_data::NodeSlotId,
    shift: FfiCssPixelPoint,
    outer_links: OuterLinks,
) -> std::sync::Arc<Fragment> {
    let children = fragment
        .children
        .iter()
        .map(|link| {
            let mut link = link.clone();
            if link.placement.containing_block == containing_block {
                link.offset = formatting_context::point_add(link.offset, shift);
            }
            link
        })
        .collect::<Box<[FragmentLink]>>();
    let mut rebuilt = fragment.with_scrollable_overflow_and_children(fragment.scrollable_overflow, children);
    rebuilt.outer_links = outer_links;
    rebuilt_fragment(pass, rebuilt)
}

/// The links of the fragment `arrived` of `node`, for a fragment of the box at the physical content size
/// `content_size` whose contents its parent moves by the physical offset `contents_shift`. Beside that, the boxes the
/// box contains keep their offsets in the frame it lays out its contents in.
fn links_moved_to_content_size(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
    arrived: &mut std::sync::Arc<Fragment>,
    content_size: FfiCssPixelSize,
    contents_shift: FfiCssPixelPoint,
) -> Vec<FragmentLink> {
    let mut children = match std::sync::Arc::get_mut(arrived) {
        Some(fragment) => std::mem::take(&mut fragment.children).into_vec(),
        None => arrived.children.to_vec(),
    };
    if children.is_empty() {
        return children;
    }
    let shift_of_box_sides = if arrived.sides.content_size == content_size {
        FfiCssPixelPoint::default()
    } else {
        shift_of_contents(
            formatting_context::frame_established_by(pass, node),
            arrived.sides.content_size,
            content_size,
        )
    };
    let shift = formatting_context::point_add(shift_of_box_sides, contents_shift);
    if shift == FfiCssPixelPoint::default() {
        return children;
    }
    // NB: The rendered legend of a fieldset sits on the fieldset's border, which the contents shift leaves in place.
    let rendered_legend = NodeFacts::new(pass, node).rendered_legend();
    for link in &mut children {
        if link.fragment.node == rendered_legend {
            link.offset = formatting_context::point_add(link.offset, shift_of_box_sides);
        } else if link.placement.containing_block == node {
            link.offset = formatting_context::point_add(link.offset, shift);
        }
        if link.fragment.outer_links == OuterLinks::Placed && link.fragment.holds_links_contained_by(node) {
            link.fragment = fragment_with_contained_links_moved(pass, &link.fragment, node, shift, OuterLinks::Placed);
        }
    }
    children
}

/// Place the links that awaited the size of `node`, and note any links this fragment holds for other containing blocks.
fn place_outer_links(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
    content_size: FfiCssPixelSize,
    children: &mut [FragmentLink],
    awaits_containing_block_size: bool,
) -> OuterLinks {
    let mut outer_links = OuterLinks::None;
    for link in children {
        if link.placement.containing_block != node {
            if !link.placement.containing_block.is_invalid() {
                outer_links = if awaits_containing_block_size {
                    OuterLinks::AwaitingContainingBlockSize
                } else {
                    OuterLinks::Placed
                };
            }
            continue;
        }
        if link.fragment.outer_links != OuterLinks::AwaitingContainingBlockSize {
            continue;
        }
        let shift = shift_of_contents(
            formatting_context::frame_established_by(pass, node),
            FfiCssPixelSize::default(),
            content_size,
        );
        link.fragment = fragment_with_contained_links_moved(pass, &link.fragment, node, shift, OuterLinks::Placed);
    }
    outer_links
}

/// Builds the fragment of `node` around `children`, whose offsets are physical. Where `awaits_containing_block_size`,
/// the links it holds of boxes contained by its own containing block await that block's size.
fn snapshot_fragment(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
    mut children: Vec<FragmentLink>,
    geometry: PhysicalFragmentGeometry,
    breaks: BreakFacts,
    payload: PendingPayload,
    awaits_containing_block_size: bool,
) -> std::sync::Arc<Fragment> {
    let PhysicalFragmentGeometry { sides, line_data } = geometry;
    let PendingPayload { payload, line_clamp } = payload;
    let outer_links = place_outer_links(
        pass,
        node,
        sides.content_size,
        &mut children,
        awaits_containing_block_size,
    );
    if line_clamp.has_line_clamp_point() && !breaks.continues_in_next {
        line_clamp_edge::clip_floats_at_block_end_content_edge(
            pass,
            node,
            formatting_context::frame_established_by(pass, node),
            sides.content_size,
            &mut children,
        );
    }
    let mut fragment = Fragment {
        identity: 0,
        node,
        sides,
        line_data,
        payload: payload.filter(|payload| !payload.holds_nothing()),
        line_clamp,
        breaks,
        scrollable_overflow: Default::default(),
        outer_links,
        // OPTIMIZATION: Links pushed one at a time leave the vector room to spare that the committed fragment would
        //               hold for as long as it lives. Where they were collected at their exact count, this does nothing.
        children: children.into_boxed_slice(),
    };
    fragment.scrollable_overflow = fragment_overflow::initial_scrollable_overflow(pass.arena(), &fragment);
    if let Some(previous) = previously_committed_fragment_like(pass, &fragment) {
        if previous.scrollable_overflow == fragment.scrollable_overflow {
            return previous;
        }
        return std::sync::Arc::new(previous.with_scrollable_overflow(fragment.scrollable_overflow));
    }
    fragment.identity = next_unique_identity(pass.worker_scratch());
    std::sync::Arc::new(fragment)
}

/// A fragment like `fragment` that holds `children` in place of its own: the committed fragment of the box where that
/// holds them the same way, or else a new one. It never takes the identity of `fragment`, which caches may hold.
pub(crate) fn fragment_with_children(
    pass: &LayoutPass<'_>,
    fragment: &Fragment,
    children: Vec<FragmentLink>,
) -> std::sync::Arc<Fragment> {
    rebuilt_fragment(
        pass,
        fragment.with_scrollable_overflow_and_children(fragment.scrollable_overflow, children.into_boxed_slice()),
    )
}

/// The committed fragment of the box of `rebuilt` where that builds identically to it, or else `rebuilt` with an
/// identity of its own.
fn rebuilt_fragment(pass: &LayoutPass<'_>, mut rebuilt: Fragment) -> std::sync::Arc<Fragment> {
    if let Some(previous) = previously_committed_fragment_matching(pass, &rebuilt) {
        return previous;
    }
    rebuilt.identity = next_unique_identity(pass.worker_scratch());
    std::sync::Arc::new(rebuilt)
}

/// The lines `lines` of `node` moved by `offset`: those the committed fragment of the box holds where they are the
/// same, so that moving the lines as the last layout of the box did keeps the box's fragment.
pub(crate) fn lines_translated_by(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
    lines: std::sync::Arc<inline_content::InlineContent>,
    offset: FfiCssPixelPoint,
) -> std::sync::Arc<inline_content::InlineContent> {
    let translated = inline_content::InlineContent::concatenate_translated(&[(lines, offset)]);
    if !pass.has_committed_fragment_link(node) {
        return translated;
    }
    pass.arena()
        .with_committed_fragment_link(node, |link| {
            link.and_then(|link| link.fragment.line_data.clone())
                .filter(|committed| **committed == *translated)
        })
        .unwrap_or(translated)
}

/// The fragment of a placed box: `arrived`, the fragment its own run built or the committed one, where that shows the
/// box as placed and nothing else was placed in it, or else a fragment of the box's `geometry` around the arrived
/// fragment's children, moved by `contents_shift`, a physical offset by which the box's parent moves its contents, and
/// the `children` placed in it here.
#[allow(clippy::too_many_arguments)]
fn fragment_of_placed_box(
    pass: &LayoutPass<'_>,
    node: crate::layout::node_data::NodeSlotId,
    arrived: Option<std::sync::Arc<Fragment>>,
    children: Vec<PendingLink>,
    geometry: FragmentGeometry,
    breaks: BreakFacts,
    payload: PendingPayload,
    contents_shift: FfiCssPixelPoint,
) -> std::sync::Arc<Fragment> {
    let geometry = geometry.into_physical(pass.frame);
    let content_size = geometry.sides.content_size;
    let placed_children = |children: Vec<PendingLink>| {
        children.into_iter().map(move |child| {
            debug_assert!(
                child.placement.containing_block == node,
                "a box holds the pending links of the boxes it contains"
            );
            child.into_link(content_size)
        })
    };
    let Some(mut arrived) = arrived else {
        // OPTIMIZATION: Collected into an allocation of their exact count, as collecting in place would keep the room of
        //               the larger pending links, which the committed fragment would shrink away with a copy.
        let mut links = Vec::with_capacity(children.len());
        links.extend(placed_children(children));
        return snapshot_fragment(pass, node, links, geometry, breaks, payload, false);
    };
    let shows_box_as_placed = children.is_empty()
        && contents_shift == FfiCssPixelPoint::default()
        && geometry.sides == arrived.sides
        && same_allocation(geometry.line_data.as_ref(), arrived.line_data.as_ref())
        && arrived.breaks == breaks;
    if shows_box_as_placed {
        return arrived;
    }
    let mut all_children = links_moved_to_content_size(pass, node, &mut arrived, content_size, contents_shift);
    // Reserve exactly what we need so converting back to a boxed slice won't shrink the allocation.
    all_children.reserve_exact(children.len());
    all_children.extend(placed_children(children));
    snapshot_fragment(
        pass,
        node,
        all_children,
        geometry,
        breaks,
        PendingPayload::of_fragment(&arrived),
        arrived.outer_links == OuterLinks::AwaitingContainingBlockSize,
    )
}

/// The fragment a placement built, and whether anything from its subtree went on to its containing block.
pub(crate) struct PlacedFragment {
    pub(crate) fragment: std::sync::Arc<Fragment>,
    pub(crate) exports_payloads: bool,
    /// The furthest edge of a directly positioned child that counts towards column
    /// balancing when this box continues in another fragmentainer.
    pub(crate) abspos_block_end: Option<CssPixels>,
}

/// A child the run laid out but does not place: the root fragment its layout handed its placement, and what placing
/// it would have taken.
struct ChildLeftUnplaced {
    root: RunRootFragment,
    unplaced_child: crate::layout::formatting_context::PlacedChild,
}

/// What a run hands past its root toward the boxes outside it: the absolutely positioned boxes whose containing block
/// is outside the run, the anchor candidates and inline containing block rects they are positioned against, and the
/// containing block info of absolutely positioned boxes.
#[derive(Clone, Default)]
pub(crate) struct PayloadsPastRun {
    pub(crate) pending_abspos: Vec<abspos_inputs::PendingAbsposChild>,
    pub(crate) anchor_candidates: Vec<AnchorCandidate>,
    pub(crate) inline_containing_block_rects: Vec<InlineContainingBlockRect>,
    pub(crate) abspos_containing_block_info: Vec<AbsposContainingBlockInfoContribution>,
}

impl PayloadsPastRun {
    /// The bytes the payloads hold on the heap.
    pub(crate) fn heap_bytes(&self) -> usize {
        use crate::heap_size::vec_bytes;
        vec_bytes(&self.pending_abspos)
            + vec_bytes(&self.anchor_candidates)
            + vec_bytes(&self.inline_containing_block_rects)
            + vec_bytes(&self.abspos_containing_block_info)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending_abspos.is_empty()
            && self.anchor_candidates.is_empty()
            && self.inline_containing_block_rects.is_empty()
            && self.abspos_containing_block_info.is_empty()
    }
}

/// What a run laid out inside its root, before the root's fragment exists: the links at the top of the run's
/// fragments and what goes past the run. A normal run turns them into its root's fragment, a fragmentainer's run hands
/// them to the run of the box it belongs to, and a whole layout pass hands its links to commit.
pub(crate) struct RunContents {
    pub(crate) node: crate::layout::node_data::NodeSlotId,
    pub(crate) scoped_descendants: Vec<PendingLink>,
    pub(crate) holds_links_beside_their_sealed_containing_blocks: bool,
    pub(crate) payloads_past_run: PayloadsPastRun,
}

impl RunContents {
    /// The root's fragment around what the run laid out inside it, showing the root's own layout `geometry` and what
    /// the formatting context of the root handed it as `root_payload`.
    pub(crate) fn into_run_root_fragment(
        self,
        pass: &LayoutPass<'_>,
        geometry: FragmentGeometry,
        root_payload: PendingPayload,
    ) -> RunRootFragment {
        let Self {
            node,
            scoped_descendants,
            holds_links_beside_their_sealed_containing_blocks,
            payloads_past_run,
        } = self;
        let geometry = geometry.into_physical(pass.frame);
        let content_size = geometry.sides.content_size;
        let mut awaits_containing_block_size = false;
        // OPTIMIZATION: Collected into an allocation of their exact count rather than in place, as the fragment keeps
        //               them for as long as it lives, and the pending links are larger.
        let mut links: Vec<FragmentLink> = Vec::with_capacity(scoped_descendants.len());
        links.extend(scoped_descendants.into_iter().map(|link| {
            let containing_block_size = match link.containing_block_size {
                Some(size) => size,
                None if effective_containing_block(pass, &link) == node => content_size,
                None => {
                    // NB: A table box holds the rows and cells its wrapper contains, whose fragment is built after
                    //     the table box's.
                    awaits_containing_block_size |= !link.placement.containing_block.is_invalid()
                        && (link.frame.vertical_axis_is_reversed() || link.frame.horizontal_axis_is_reversed());
                    FfiCssPixelSize::default()
                }
            };
            link.into_link(containing_block_size)
        }));
        if holds_links_beside_their_sealed_containing_blocks {
            fragment_overflow::include_links_held_beside_their_containing_blocks(pass.arena(), node, &mut links);
        }
        RunRootFragment::new(
            snapshot_fragment(
                pass,
                node,
                links,
                geometry,
                BreakFacts::default(),
                root_payload,
                awaits_containing_block_size,
            ),
            payloads_past_run,
        )
    }
}

/// The containing block of the box `link` places, or for a link without one, the containing block found among the
/// box's ancestors, as painting finds it.
fn effective_containing_block(pass: &LayoutPass<'_>, link: &PendingLink) -> crate::layout::node_data::NodeSlotId {
    let containing_block = link.placement.containing_block;
    if containing_block.is_invalid() {
        return pass.arena().containing_block_by_walking_ancestors(link.fragment.node);
    }
    containing_block
}

/// What a run hands its parent of its root: the root's fragment, and what goes past the run toward boxes outside it.
/// A box its parent takes as it was committed hands its committed fragment the same way, with nothing past it.
#[derive(Clone)]
#[must_use = "a child's fragments are lost unless its placement takes them"]
pub(crate) struct RunRootFragment {
    pub(crate) fragment: std::sync::Arc<Fragment>,
    pub(crate) payloads_past_run: Option<Box<PayloadsPastRun>>,
}

static NO_PAYLOADS_PAST_RUN: PayloadsPastRun = PayloadsPastRun {
    pending_abspos: Vec::new(),
    anchor_candidates: Vec::new(),
    inline_containing_block_rects: Vec::new(),
    abspos_containing_block_info: Vec::new(),
};

impl RunRootFragment {
    pub(crate) fn new(fragment: std::sync::Arc<Fragment>, payloads_past_run: PayloadsPastRun) -> Self {
        Self {
            fragment,
            payloads_past_run: (!payloads_past_run.is_empty()).then(|| Box::new(payloads_past_run)),
        }
    }

    /// The root fragment of a run that hands nothing past `fragment`.
    pub(crate) fn propagating_nothing(fragment: std::sync::Arc<Fragment>) -> Self {
        Self {
            fragment,
            payloads_past_run: None,
        }
    }

    pub(crate) fn payloads_past_run(&self) -> &PayloadsPastRun {
        self.payloads_past_run.as_deref().unwrap_or(&NO_PAYLOADS_PAST_RUN)
    }

    /// The root fragment of a run whose root's contents its parent moves by `offset`, in the frame the root lays out
    /// its contents in, where what the run hands past the root moves with them. The links and lines of the root's
    /// fragment move as the root's placement builds its fragment (see fragment_of_placed_box()).
    pub(crate) fn translated_by(mut self, offset: FfiCssPixelPoint) -> Self {
        let root = self.fragment.node;
        if let Some(payloads) = self.payloads_past_run.as_deref_mut() {
            translate_payloads_in_space_of(&mut payloads.pending_abspos, root, offset);
            translate_payloads_in_space_of(&mut payloads.anchor_candidates, root, offset);
            translate_payloads_in_space_of(&mut payloads.inline_containing_block_rects, root, offset);
        }
        self
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SlotFragment<'tree> {
    pub(crate) link: &'tree FragmentLink,
    pub(crate) containing_block_fragment: Option<u32>,
    pub(crate) containing_block_line_index_offset: usize,
}

pub(crate) type SlotFragments<'tree> = SmallVec<[SlotFragment<'tree>; 1]>;

pub(crate) struct CompletedPassFragments {
    pub(crate) roots: Vec<FragmentLink>,
}

struct PendingFragment {
    node: crate::layout::node_data::NodeSlotId,
    /// The fragment the box's layout handed its placement: the root fragment of its own run, or its committed fragment.
    arrived: Option<std::sync::Arc<Fragment>>,
    children: Vec<PendingLink>,
    pending_abspos: Vec<abspos_inputs::PendingAbsposChild>,
    anchor_candidates: Vec<AnchorCandidate>,
    inline_containing_block_rects: Vec<InlineContainingBlockRect>,
    payload: PendingPayload,
}

impl PendingFragment {
    fn new(node: crate::layout::node_data::NodeSlotId) -> Self {
        Self {
            node,
            arrived: None,
            children: Vec::new(),
            pending_abspos: Vec::new(),
            anchor_candidates: Vec::new(),
            inline_containing_block_rects: Vec::new(),
            payload: PendingPayload::default(),
        }
    }
}

pub(crate) struct RunFragmentBuilder {
    root_node: crate::layout::node_data::NodeSlotId,
    root_containing_block_slot: Option<u32>,
    is_entry_accumulator: bool,
    builder: u64,
    inner: std::cell::RefCell<RunFragmentBuilderInner>,
}

/// Positioned boxes waiting at the root of a run. Those with no containing block yet
/// belong to an enclosing run. Keep them in order with the rest, but don't search them
/// at every placement when no box in this run can take them.
#[derive(Default)]
struct PendingAbsposAtRoot {
    entries: Vec<abspos_inputs::PendingAbsposChild>,
    contained_by_root: usize,
    contained_below_root: usize,
}

impl PendingAbsposAtRoot {
    fn push(&mut self, root: Node, entry: abspos_inputs::PendingAbsposChild) {
        let block = entry.containing_block();
        if block == root {
            self.contained_by_root += 1;
        } else if !block.is_invalid() {
            self.contained_below_root += 1;
        }
        self.entries.push(entry);
    }

    // The entry accumulator also places its root. Other runs lay out the root's
    // positioned children together once the root has its final size.
    fn can_drain(&self, is_entry_accumulator: bool) -> bool {
        self.contained_below_root != 0 || (is_entry_accumulator && self.contained_by_root != 0)
    }

    fn take_matching(
        &mut self,
        root: Node,
        matches: impl Fn(&abspos_inputs::PendingAbsposChild) -> bool,
    ) -> Vec<abspos_inputs::PendingAbsposChild> {
        self.entries
            .extract_if(.., |entry| {
                if !matches(entry) {
                    return false;
                }
                debug_assert!(!entry.containing_block().is_invalid());
                if entry.containing_block() == root {
                    self.contained_by_root -= 1;
                } else {
                    self.contained_below_root -= 1;
                }
                true
            })
            .collect()
    }

    fn has_box_contained_by(&self, root: Node, node: Node) -> bool {
        if node == root {
            return self.contained_by_root != 0;
        }
        self.contained_below_root != 0 && self.entries.iter().any(|entry| entry.containing_block() == node)
    }
}

#[derive(Default)]
struct RunFragmentBuilderInner {
    pending_fragments: HashMap<u32, PendingFragment>,
    pending_abspos_at_root: PendingAbsposAtRoot,
    anchor_candidates_at_root: Vec<AnchorCandidate>,
    inline_containing_block_rects_at_root: Vec<InlineContainingBlockRect>,
    abspos_containing_block_info_contributions: Vec<AbsposContainingBlockInfoContribution>,
    /// How many abspos containing block info contributions the run has received, whether or not they are still listed.
    abspos_containing_block_info_contributions_received: u64,
    top_scope_links: Vec<PendingLink>,
    /// What the layouts of children the run laid out but never placed handed their placements, which close() links at
    /// the top of the run's fragments.
    children_left_unplaced: Vec<ChildLeftUnplaced>,
    /// Where the run placed each box it placed so far, from the moment it places the box, before the placement drains
    /// the absolutely positioned boxes the box contains.
    placed_boxes: PlacedBoxes,
    holds_links_beside_their_sealed_containing_blocks: bool,
    holds_pending_abspos_below_root: bool,
}

/// Reuse the first contributor's allocation.
fn append_payloads<T>(destination: &mut Vec<T>, incoming: Vec<T>) {
    if destination.capacity() == 0 {
        *destination = incoming;
    } else {
        destination.extend(incoming);
    }
}

impl RunFragmentBuilderInner {
    fn receive_abspos_containing_block_info(&mut self, contributions: Vec<AbsposContainingBlockInfoContribution>) {
        self.abspos_containing_block_info_contributions_received += contributions.len() as u64;
        append_payloads(&mut self.abspos_containing_block_info_contributions, contributions);
    }
}

impl RunFragmentBuilderInner {
    fn iter_pending_abspos(&self) -> impl Iterator<Item = &abspos_inputs::PendingAbsposChild> {
        self.pending_fragments
            .values()
            .flat_map(|pending_fragment| pending_fragment.pending_abspos.iter())
            .chain(self.pending_abspos_at_root.entries.iter())
    }

    fn iter_anchor_candidates(&self) -> impl Iterator<Item = &AnchorCandidate> {
        self.pending_fragments
            .values()
            .flat_map(|pending_fragment| pending_fragment.anchor_candidates.iter())
            .chain(self.anchor_candidates_at_root.iter())
    }

    fn iter_inline_containing_block_rects(&self) -> impl Iterator<Item = &InlineContainingBlockRect> {
        self.pending_fragments
            .values()
            .flat_map(|pending_fragment| pending_fragment.inline_containing_block_rects.iter())
            .chain(self.inline_containing_block_rects_at_root.iter())
    }
}

impl RunFragmentBuilder {
    pub(crate) fn new(
        pass: &LayoutPass<'_>,
        root_node: crate::layout::node_data::NodeSlotId,
        root_containing_block: Option<crate::layout::node_data::NodeSlotId>,
    ) -> Self {
        Self::with_spare_buffers(
            pass.worker_scratch(),
            root_node,
            root_containing_block.map(|node| node.slot_index()),
            false,
        )
    }

    pub(crate) fn new_entry_accumulator(
        pass: &LayoutPass<'_>,
        root_node: crate::layout::node_data::NodeSlotId,
    ) -> Self {
        Self::with_spare_buffers(pass.worker_scratch(), root_node, None, true)
    }

    fn with_spare_buffers(
        worker: &super::layout_pass::WorkerScratch,
        root_node: crate::layout::node_data::NodeSlotId,
        root_containing_block_slot: Option<u32>,
        is_entry_accumulator: bool,
    ) -> Self {
        let builder = next_unique_identity(worker);
        let FragmentBuilderBuffers {
            pending_fragments,
            placed_boxes,
        } = take_spare_fragment_builder_buffers(worker);
        Self {
            root_node,
            root_containing_block_slot,
            is_entry_accumulator,
            builder,
            inner: std::cell::RefCell::new(RunFragmentBuilderInner {
                pending_fragments,
                placed_boxes,
                ..RunFragmentBuilderInner::default()
            }),
        }
    }

    fn with_placements<R>(&self, pass: &LayoutPass<'_>, read: impl FnOnce(&PlacementsOfBuilder<'_>) -> R) -> R {
        read(&PlacementsOfBuilder {
            scratch: pass.fragment_builder_scratch(),
            builder: self.builder,
        })
    }

    pub(crate) fn root_node(&self) -> crate::layout::node_data::NodeSlotId {
        self.root_node
    }

    /// Notes that the run placed `node` in `placement`, which is final, with the sizes and box sides
    /// `cells_for_contained_abspos` of a box that may be the containing block of absolutely positioned boxes.
    pub(crate) fn note_placed_box(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
        placement: run_state::BoxPlacement,
        cells_for_contained_abspos: Option<CellsInFrame>,
    ) {
        let was_placed = pass
            .fragment_builder_scratch()
            .place(self.builder, node, placement, None);
        debug_assert!(!was_placed, "a box is placed once");
        let placed_boxes = &mut self.inner.borrow_mut().placed_boxes;
        placed_boxes.placed_slots.push(node.slot_index());
        if let Some(cells) = cells_for_contained_abspos {
            placed_boxes
                .cells_of_abspos_containing_blocks
                .insert(node.slot_index(), cells);
        }
    }

    /// The sizes and box sides of `containing_block`, a box the run placed that may be the containing block of
    /// absolutely positioned boxes, read in frame `reader`.
    pub(crate) fn cells_of_placed_containing_block(
        &self,
        containing_block: crate::layout::node_data::NodeSlotId,
        reader: geometry::Frame,
    ) -> Option<used_values::RootInputCells> {
        let kept = *self
            .inner
            .borrow()
            .placed_boxes
            .cells_of_abspos_containing_blocks
            .get(&containing_block.slot_index())?;
        Some(kept.cells.in_frame(kept.frame, reader))
    }

    /// Where the run placed `node`, if it placed the box.
    pub(crate) fn placement_of(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
    ) -> Option<run_state::BoxPlacement> {
        self.with_placements(pass, |placements| placements.placement_of(node))
    }

    /// The containing block `node` is placed in, or for a box the run did not place yet, the containing block it is
    /// laid out in.
    pub(crate) fn placement_containing_block(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
    ) -> crate::layout::node_data::NodeSlotId {
        self.with_placements(pass, |placements| {
            placements.placement_containing_block(pass, node, self.root_node)
        })
    }

    pub(crate) fn register_pending_abspos(
        &self,
        coordinate_space_box: crate::layout::node_data::NodeSlotId,
        entry: abspos_inputs::PendingAbsposChild,
    ) {
        let mut inner = self.inner.borrow_mut();
        if coordinate_space_box == self.root_node {
            inner.pending_abspos_at_root.push(self.root_node, entry);
            return;
        }
        match inner.pending_fragments.get_mut(&coordinate_space_box.slot_index()) {
            Some(pending_fragment) => {
                pending_fragment.pending_abspos.push(entry);
                inner.holds_pending_abspos_below_root = true;
            }
            None => {
                if self.is_entry_accumulator {
                    inner.pending_abspos_at_root.push(self.root_node, entry);
                } else {
                    let mut pending_fragment = PendingFragment::new(coordinate_space_box);
                    pending_fragment.pending_abspos.push(entry);
                    inner
                        .pending_fragments
                        .insert(coordinate_space_box.slot_index(), pending_fragment);
                    inner.holds_pending_abspos_below_root = true;
                }
            }
        }
    }

    pub(crate) fn register_inline_anchor_candidate(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        border_box_rect: CssPixelRect,
        coordinate_space_box: crate::layout::node_data::NodeSlotId,
    ) {
        let mut inner = self.inner.borrow_mut();
        let candidate = AnchorCandidate {
            node,
            border_box_rect,
            coordinate_space_box,
        };
        if coordinate_space_box == self.root_node {
            inner.anchor_candidates_at_root.push(candidate);
            return;
        }
        match inner.pending_fragments.get_mut(&coordinate_space_box.slot_index()) {
            Some(pending_fragment) => pending_fragment.anchor_candidates.push(candidate),
            None => {
                if self.is_entry_accumulator {
                    inner.anchor_candidates_at_root.push(candidate);
                } else {
                    let mut pending_fragment = PendingFragment::new(coordinate_space_box);
                    pending_fragment.anchor_candidates.push(candidate);
                    inner
                        .pending_fragments
                        .insert(coordinate_space_box.slot_index(), pending_fragment);
                }
            }
        }
    }

    pub(crate) fn register_inline_containing_block_rect(
        &self,
        inline_box: crate::layout::node_data::NodeSlotId,
        rect: CssPixelRect,
        coordinate_space_box: crate::layout::node_data::NodeSlotId,
    ) {
        let mut inner = self.inner.borrow_mut();
        debug_assert!(
            !inner
                .iter_inline_containing_block_rects()
                .any(|payload| payload.inline_box == inline_box),
            "an inline box's containing block rect was registered twice"
        );
        let payload = InlineContainingBlockRect {
            inline_box,
            rect,
            coordinate_space_box,
        };
        if coordinate_space_box == self.root_node {
            inner.inline_containing_block_rects_at_root.push(payload);
            return;
        }
        match inner.pending_fragments.get_mut(&coordinate_space_box.slot_index()) {
            Some(pending_fragment) => pending_fragment.inline_containing_block_rects.push(payload),
            None => {
                if self.is_entry_accumulator {
                    inner.inline_containing_block_rects_at_root.push(payload);
                } else {
                    let mut pending_fragment = PendingFragment::new(coordinate_space_box);
                    pending_fragment.inline_containing_block_rects.push(payload);
                    inner
                        .pending_fragments
                        .insert(coordinate_space_box.slot_index(), pending_fragment);
                }
            }
        }
    }

    pub(crate) fn find_inline_containing_block_rect(
        &self,
        inline_box: crate::layout::node_data::NodeSlotId,
    ) -> Option<(CssPixelRect, crate::layout::node_data::NodeSlotId)> {
        self.inner
            .borrow()
            .iter_inline_containing_block_rects()
            .find(|payload| payload.inline_box == inline_box)
            .map(|payload| (payload.rect, payload.coordinate_space_box))
    }

    /// Lists pending abspos children whose containing block is the given box
    /// and whose registration did not already resolve containing block info.
    /// Only root-resting entries are considered: by the time a containing
    /// block asks (its run's tail), every interior box is placed, so entries
    /// it contains have propagated to the root list.
    pub(crate) fn pending_abspos_children_awaiting_containing_block_info(
        &self,
        containing_block: crate::layout::node_data::NodeSlotId,
    ) -> Vec<crate::layout::node_data::NodeSlotId> {
        let inner = self.inner.borrow();
        let awaits_info = |entry: &abspos_inputs::PendingAbsposChild| {
            entry.containing_block_info_override.is_none() && entry.containing_block() == containing_block
        };
        debug_assert!(
            !inner
                .pending_fragments
                .values()
                .flat_map(|pending_fragment| pending_fragment.pending_abspos.iter())
                .any(awaits_info),
            "a pending abspos child awaiting containing block info rests below the root list"
        );
        inner
            .pending_abspos_at_root
            .entries
            .iter()
            .filter(|entry| awaits_info(entry))
            .map(|entry| entry.child_box)
            .collect()
    }

    pub(crate) fn register_abspos_containing_block_info(
        &self,
        child_box: crate::layout::node_data::NodeSlotId,
        info: abspos_inputs::AbsposContainingBlockInfo,
    ) {
        let mut inner = self.inner.borrow_mut();
        debug_assert!(
            !inner
                .abspos_containing_block_info_contributions
                .iter()
                .any(|contribution| contribution.child_box == child_box),
            "an abspos child's containing block info was contributed twice"
        );
        inner
            .abspos_containing_block_info_contributions
            .push(AbsposContainingBlockInfoContribution { child_box, info });
        inner.abspos_containing_block_info_contributions_received += 1;
    }

    pub(crate) fn find_abspos_containing_block_info(
        &self,
        child_box: crate::layout::node_data::NodeSlotId,
    ) -> Option<abspos_inputs::AbsposContainingBlockInfo> {
        self.inner
            .borrow()
            .abspos_containing_block_info_contributions
            .iter()
            .find(|contribution| contribution.child_box == child_box)
            .map(|contribution| contribution.info)
    }

    pub(crate) fn any_pending_abspos_has_inline_containing_block(&self) -> bool {
        self.inner
            .borrow()
            .iter_pending_abspos()
            .any(|entry| !entry.inline_containing_block().is_invalid())
    }

    pub(crate) fn any_pending_abspos_contained_by(&self, node: crate::layout::node_data::NodeSlotId) -> bool {
        let inner = self.inner.borrow();
        inner.pending_abspos_at_root.has_box_contained_by(self.root_node, node)
            || inner.holds_pending_abspos_below_root
                && inner.pending_fragments.get(&node.slot_index()).is_some_and(|fragment| {
                    fragment
                        .pending_abspos
                        .iter()
                        .any(|entry| entry.containing_block() == node)
                })
    }

    pub(crate) fn any_pending_abspos_names_inline_containing_block(
        &self,
        inline_box: crate::layout::node_data::NodeSlotId,
    ) -> bool {
        self.inner
            .borrow()
            .iter_pending_abspos()
            .any(|entry| entry.inline_containing_block() == inline_box)
    }

    pub(crate) fn find_anchor_candidate(
        &self,
        node: crate::layout::node_data::NodeSlotId,
    ) -> Option<(CssPixelRect, crate::layout::node_data::NodeSlotId)> {
        self.inner
            .borrow()
            .iter_anchor_candidates()
            .find(|candidate| candidate.node == node)
            .map(|candidate| (candidate.border_box_rect, candidate.coordinate_space_box))
    }

    pub(crate) fn take_drainable_abspos(
        &self,
        placed: crate::layout::node_data::NodeSlotId,
        pass: &LayoutPass<'_>,
    ) -> Vec<abspos_inputs::PendingAbsposChild> {
        let mut inner = self.inner.borrow_mut();
        let RunFragmentBuilderInner {
            pending_fragments,
            pending_abspos_at_root,
            holds_pending_abspos_below_root,
            ..
        } = &mut *inner;
        let can_drain_at_root = pending_abspos_at_root.can_drain(self.is_entry_accumulator);
        if !can_drain_at_root && !*holds_pending_abspos_below_root {
            return Vec::new();
        }
        let mut taken = self.with_placements(pass, |placements| {
            let containing_block_is_owned_and_placed = |entry: &abspos_inputs::PendingAbsposChild| {
                let containing_block = entry.containing_block();
                !containing_block.is_invalid()
                    && (self.is_entry_accumulator || containing_block != self.root_node)
                    && placements.is_placed(containing_block)
            };
            let mut taken = if can_drain_at_root {
                pending_abspos_at_root.take_matching(self.root_node, containing_block_is_owned_and_placed)
            } else {
                Vec::new()
            };
            if let Some(fragment) = pending_fragments.get_mut(&placed.slot_index()) {
                let pending = &mut fragment.pending_abspos;
                if taken.is_empty() && pending.iter().all(containing_block_is_owned_and_placed) {
                    return std::mem::take(pending);
                }
                taken.extend(pending.extract_if(.., |entry| containing_block_is_owned_and_placed(entry)));
            }
            taken
        });
        sort_nested_containing_blocks_first(&mut taken, pass);
        taken
    }

    /// Keeps the sizes and box sides of the run's root, in the frame its contents are laid out in, for the absolutely
    /// positioned boxes the run lays out against the root at its end.
    pub(crate) fn keep_root_cells_for_contained_abspos(&self, cells: CellsInFrame) {
        debug_assert!(
            !self.is_entry_accumulator,
            "an entry accumulator has no root of its own"
        );
        self.inner
            .borrow_mut()
            .placed_boxes
            .cells_of_abspos_containing_blocks
            .insert(self.root_node.slot_index(), cells);
    }

    /// Works out the scrollable containing block of the run's root, a scroll container with the layout `geometry` in
    /// `frame` and `payload` from its formatting context, for the boxes the run lays out against it from here on.
    pub(crate) fn determine_scrollable_containing_block_of_root(
        &self,
        pass: &LayoutPass<'_>,
        geometry: FragmentGeometry,
        frame: geometry::Frame,
        payload: PendingPayload,
    ) {
        let root = self.root_node;
        let PhysicalFragmentGeometry { sides, line_data } = geometry.into_physical(frame);
        let content_size = sides.content_size;
        let padding = sides.padding;
        let children = self
            .inner
            .borrow()
            .top_scope_links
            .iter()
            .filter(|link| effective_containing_block(pass, link) == root)
            .map(|link| link.clone().into_link(content_size))
            .collect();
        let fragment = Fragment {
            identity: 0,
            node: root,
            sides,
            line_data,
            payload: payload.payload,
            line_clamp: payload.line_clamp,
            breaks: BreakFacts::default(),
            scrollable_overflow: Default::default(),
            outer_links: OuterLinks::None,
            children,
        };
        let rect = fragment_overflow::scrollable_containing_block_of(pass.arena(), &fragment);
        let padding_box_size = (
            content_size.width + padding.left + padding.right,
            content_size.height + padding.top + padding.bottom,
        );
        if rect.x == CssPixels::default()
            && rect.y == CssPixels::default()
            && (rect.width, rect.height) == padding_box_size
        {
            return;
        }
        let rect = formatting_context::frame_established_by(pass, root).rect_from_physical(
            CssPixelRect::new(rect.x - padding.left, rect.y - padding.top, rect.width, rect.height),
            content_size,
        );
        self.inner.borrow_mut().placed_boxes.scrollable_containing_block_of_root = Some(geometry::LogicalRect {
            offset: geometry::LogicalOffset {
                inline_offset: rect.x,
                block_offset: rect.y,
            },
            size: geometry::LogicalSize {
                inline_size: rect.width,
                block_size: rect.height,
            },
        });
    }

    /// The scrollable containing block of `containing_block`, where the run found it to reach beyond the padding box.
    pub(crate) fn scrollable_containing_block_beyond_padding_box(
        &self,
        containing_block: crate::layout::node_data::NodeSlotId,
    ) -> Option<geometry::LogicalRect> {
        (containing_block == self.root_node)
            .then(|| self.inner.borrow().placed_boxes.scrollable_containing_block_of_root)
            .flatten()
    }

    /// Takes the absolutely positioned boxes whose containing block is the run's root and whose positions the run
    /// knows, in tree order. Those inside a child the run left unplaced stay for the run's parent, as do those whose
    /// positions stand in a space beyond the root, which only the placement of the root relates to the root: a table
    /// places its cells in the space of its wrapper.
    pub(crate) fn take_abspos_contained_by_root(
        &self,
        pass: &LayoutPass<'_>,
    ) -> Vec<abspos_inputs::PendingAbsposChild> {
        let root = self.root_node;
        let mut inner = self.inner.borrow_mut();
        if inner.pending_abspos_at_root.contained_by_root == 0 {
            return Vec::new();
        }
        let mut taken = self.with_placements(pass, |placements| {
            inner.pending_abspos_at_root.take_matching(root, |entry| {
                entry.containing_block() == root
                    && placements.chain_of_space_reaches(entry.coordinate_space_box, root, pass)
            })
        });
        sort_in_tree_order(&mut taken, pass);
        taken
    }

    /// Keeps what the layout of a child the run laid out but does not place handed its placement, with what placing the
    /// child would have taken.
    pub(crate) fn leave_child_unplaced(
        &self,
        root: RunRootFragment,
        unplaced_child: crate::layout::formatting_context::PlacedChild,
    ) {
        debug_assert!(
            !self.left_child_unplaced(root.fragment.node),
            "a child was left unplaced twice"
        );
        self.inner
            .borrow_mut()
            .children_left_unplaced
            .push(ChildLeftUnplaced { root, unplaced_child });
    }

    /// Whether what the run laid out rests where the placement of its root finds it, for a run whose parent places its
    /// root. A child it left unplaced or a box beside its sealed containing block belongs at the top of the fragments of
    /// the run its root is in, and only placing a box in this builder lays out an absolutely positioned box whose
    /// containing block this builder placed.
    pub(crate) fn hands_everything_to_the_placement_of_its_root(&self, pass: &LayoutPass<'_>) -> bool {
        let inner = self.inner.borrow();
        inner.children_left_unplaced.is_empty()
            && !inner.holds_links_beside_their_sealed_containing_blocks
            && self.with_placements(pass, |placements| {
                !inner.iter_pending_abspos().any(|entry| {
                    let containing_block = entry.containing_block();
                    !containing_block.is_invalid() && placements.is_placed(containing_block)
                })
            })
    }

    pub(crate) fn left_child_unplaced(&self, node: crate::layout::node_data::NodeSlotId) -> bool {
        self.inner
            .borrow()
            .children_left_unplaced
            .iter()
            .any(|child| child.root.fragment.node == node)
    }

    /// Takes in what the run of a fragmentainer of this run's root laid out, `offset` to where the fragmentainer
    /// sits, with its lines after the `root_line_index_offset` lines of the root's earlier fragmentainers.
    pub(crate) fn adopt_fragmentainer_contents(
        &self,
        contents: RunContents,
        offset: FfiCssPixelPoint,
        root_line_index_offset: usize,
    ) {
        debug_assert!(
            contents.node == self.root_node,
            "a fragmentainer run's root is the box of the run that adopts it"
        );
        let mut inner = self.inner.borrow_mut();
        inner.holds_links_beside_their_sealed_containing_blocks |=
            contents.holds_links_beside_their_sealed_containing_blocks;
        for mut link in contents.scoped_descendants {
            link.offset_in_frame = formatting_context::point_add(link.offset_in_frame, offset);
            if link.placement.containing_block == self.root_node
                && let Some(line_index) = link.placement.containing_line_box_index_mut()
            {
                *line_index += u32::try_from(root_line_index_offset).expect("a line box index fits in 32 bits");
            }
            inner.top_scope_links.push(link);
        }
        for mut entry in contents.payloads_past_run.pending_abspos {
            entry.translate_by(offset);
            inner.pending_abspos_at_root.push(self.root_node, entry);
        }
        // Lookups outside the fragmentation context use the bounding rectangle of all fragments.
        // Combine candidates only after translating them into the multicol container's coordinate space.
        let mut anchor_indices: HashMap<_, _> = inner
            .anchor_candidates_at_root
            .iter()
            .enumerate()
            .map(|(index, candidate)| ((candidate.node, candidate.coordinate_space_box), index))
            .collect();
        for mut candidate in contents.payloads_past_run.anchor_candidates {
            candidate.translate_by(offset);
            let key = (candidate.node, candidate.coordinate_space_box);
            if let Some(&index) = anchor_indices.get(&key) {
                inner.anchor_candidates_at_root[index]
                    .border_box_rect
                    .unite(candidate.border_box_rect);
            } else {
                anchor_indices.insert(key, inner.anchor_candidates_at_root.len());
                inner.anchor_candidates_at_root.push(candidate);
            }
        }
        for mut payload in contents.payloads_past_run.inline_containing_block_rects {
            payload.translate_by(offset);
            inner.inline_containing_block_rects_at_root.push(payload);
        }
        inner.receive_abspos_containing_block_info(contents.payloads_past_run.abspos_containing_block_info);
    }

    pub(crate) fn translate_root_contents(&self, pass: &LayoutPass<'_>, offset: FfiCssPixelPoint) {
        let root = self.root_node;
        let mut inner = self.inner.borrow_mut();
        for link in inner
            .top_scope_links
            .iter_mut()
            .filter(|link| link.placement.containing_block == root)
        {
            link.offset_in_frame = formatting_context::point_add(link.offset_in_frame, offset);
        }
        {
            let scratch = pass.fragment_builder_scratch();
            for &slot in &inner.placed_boxes.placed_slots {
                scratch.placed_box_slots.with_row_mut(slot as usize, |placed| {
                    debug_assert!(
                        placed.builder == self.builder,
                        "a run's placements stay with its builder"
                    );
                    if placed.placement.containing_block == root {
                        placed.placement.content_offset_in_containing_block =
                            formatting_context::point_add(placed.placement.content_offset_in_containing_block, offset);
                    }
                });
            }
        }
        translate_payloads_in_space_of(&mut inner.pending_abspos_at_root.entries, root, offset);
        translate_payloads_in_space_of(&mut inner.anchor_candidates_at_root, root, offset);
        translate_payloads_in_space_of(&mut inner.inline_containing_block_rects_at_root, root, offset);
    }

    /// Takes in the root fragment of the run that laid out `node`, which is being placed, and what goes past that run.
    pub(crate) fn take_in_child_root_at_placement(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        root: RunRootFragment,
        pass: &LayoutPass<'_>,
    ) {
        self.merge_child_root_into_pending_fragment(node, root, pass);
    }

    /// Opens the fragment of `node`, which is being placed without fragments handed to it, so that the fragments of
    /// its absolutely positioned descendants laid out at its placement go inside it.
    pub(crate) fn open_fragment_of_placed_box(&self, node: crate::layout::node_data::NodeSlotId) {
        self.inner
            .borrow_mut()
            .pending_fragments
            .entry(node.slot_index())
            .or_insert_with(|| PendingFragment::new(node));
    }

    /// Drops the fragments laid out inside `node`. What the box's own layout handed its fragment stays for the box,
    /// which may still be placed.
    pub(crate) fn discard_unplaced_subtree(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        fragment_arrival: Option<RunRootFragment>,
    ) {
        debug_assert!(!self.left_child_unplaced(node), "a child left unplaced is discarded");
        let arrived_payload = fragment_arrival.map(|root| PendingPayload::of_fragment(&root.fragment));
        let mut inner = self.inner.borrow_mut();
        let slot = node.slot_index();
        let pending_payload = inner
            .pending_fragments
            .remove(&slot)
            .map(|pending_fragment| pending_fragment.payload)
            .filter(|payload| !payload.is_empty());
        if let Some(payload_of_box) = arrived_payload.or(pending_payload) {
            inner.pending_fragments.insert(
                slot,
                PendingFragment {
                    payload: payload_of_box,
                    ..PendingFragment::new(node)
                },
            );
        }
    }

    /// Hands what the layout of `node` produced besides its geometry to the box's fragment.
    pub(crate) fn update_fragment_payload_of(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        update: impl FnOnce(&mut PendingPayload),
    ) {
        debug_assert!(
            node != self.root_node || self.is_entry_accumulator,
            "a run's root takes its payload from its formatting context"
        );
        let mut inner = self.inner.borrow_mut();
        update(
            &mut inner
                .pending_fragments
                .entry(node.slot_index())
                .or_insert_with(|| PendingFragment::new(node))
                .payload,
        );
    }

    fn merge_child_root_into_pending_fragment(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        root: RunRootFragment,
        pass: &LayoutPass<'_>,
    ) {
        let mut inner = self.inner.borrow_mut();
        let slot = node.slot_index();
        let pending_fragment = inner
            .pending_fragments
            .entry(slot)
            .or_insert_with(|| PendingFragment::new(node));
        debug_assert!(
            root.fragment.node == node,
            "a box took in the root of another box's run"
        );
        debug_assert!(
            pending_fragment.children.is_empty() || root.fragment.children.is_empty(),
            "a child run's root and an open pending fragment both carry children for slot {slot}"
        );
        pending_fragment.arrived = Some(root.fragment);
        let Some(payloads_past_run) = root.payloads_past_run else {
            return;
        };
        let PayloadsPastRun {
            mut pending_abspos,
            anchor_candidates,
            inline_containing_block_rects,
            abspos_containing_block_info,
        } = *payloads_past_run;
        let receives_pending_abspos = !pending_abspos.is_empty();
        for entry in &mut pending_abspos {
            formatting_context::resolve_pending_abspos_containing_block(pass, entry, self.root_node);
        }
        append_payloads(&mut pending_fragment.pending_abspos, pending_abspos);
        append_payloads(&mut pending_fragment.anchor_candidates, anchor_candidates);
        append_payloads(
            &mut pending_fragment.inline_containing_block_rects,
            inline_containing_block_rects,
        );
        inner.receive_abspos_containing_block_info(abspos_containing_block_info);
        inner.holds_pending_abspos_below_root |= receives_pending_abspos;
    }

    /// A placement only drains the pending positioned children of this box and those waiting at
    /// the root. When neither can contribute a child, we can place the box without first opening it.
    pub(crate) fn can_place_directly(&self, node: Node, root: Option<&RunRootFragment>) -> bool {
        if root.is_some_and(|root| root.payloads_past_run.is_some()) {
            return false;
        }
        let inner = self.inner.borrow();
        !inner.pending_abspos_at_root.can_drain(self.is_entry_accumulator)
            && !inner.pending_fragments.contains_key(&node.slot_index())
    }

    fn record_direct_placement(
        &self,
        pass: &LayoutPass<'_>,
        inner: &mut RunFragmentBuilderInner,
        node: Node,
        placement: run_state::BoxPlacement,
        physical_content_size: FfiCssPixelSize,
        cells_for_abspos: Option<CellsInFrame>,
    ) {
        let was_placed =
            pass.fragment_builder_scratch()
                .place(self.builder, node, placement, Some(physical_content_size));
        debug_assert!(!was_placed, "a box is placed once");
        inner.placed_boxes.placed_slots.push(node.slot_index());
        if let Some(cells) = cells_for_abspos {
            inner
                .placed_boxes
                .cells_of_abspos_containing_blocks
                .insert(node.slot_index(), cells);
        }
    }

    fn attach_direct_link(&self, pass: &LayoutPass<'_>, inner: &mut RunFragmentBuilderInner, link: PendingLink) {
        let block = link.placement.containing_block;
        if block == self.root_node && !self.is_entry_accumulator {
            inner.top_scope_links.push(link);
        } else {
            self.attach(pass, inner, link, (!block.is_invalid()).then_some(block));
        }
    }

    /// The line root holds the pieces of an ordinary inline. When the box itself
    /// has no sides or insets, its own fragment is empty even if all its lines
    /// have changed. Reuse that fragment without building a new one to compare.
    pub(super) fn try_place_plain_inline(
        &self,
        run: &formatting_context::FormattingContextRun<'_>,
        node: Node,
    ) -> bool {
        let pass = &run.pass;
        let data = pass.node_data(node);
        // Only boxes can be anchor candidates or have SVG resources to lay out.
        if data.kind.get() != NodeKind::InlineNode
            || !pass.has_committed_fragment_link(node)
            || !self.can_place_directly(node, None)
        {
            return false;
        }
        let Some(fragment) = pass.arena().with_committed_fragment_link(node, |previous| {
            let fragment = &previous?.fragment;
            (fragment.node == node
                && fragment.children.is_empty()
                && fragment.line_data.is_none()
                && fragment.payload.is_none()
                && fragment.line_clamp == LineClampFacts::default()
                && !fragment.breaks.box_is_broken()
                && fragment.outer_links == OuterLinks::None
                && fragment.sides == BoxSides::default()
                && fragment.scrollable_overflow == Default::default())
            .then(|| fragment.clone())
        }) else {
            return false;
        };

        // The containing block and its frame can have changed. Place and attach
        // a fresh link in this run, just as for every other direct placement.
        let containing_block = run.in_flow_containing_block(node);
        let placement = run_state::BoxPlacement {
            content_offset_in_containing_block: Default::default(),
            containing_block,
        };
        let cells = formatting_context::cells_kept_for_contained_abspos(run, node, data, &Default::default());
        let mut inner = self.inner.borrow_mut();
        self.record_direct_placement(pass, &mut inner, node, placement, Default::default(), cells);
        let link = PendingLink::new(
            fragment,
            Default::default(),
            pass.frame,
            LinkPlacement::new(
                Default::default(),
                Default::default(),
                None,
                None,
                None,
                containing_block,
            ),
        );
        self.attach_direct_link(pass, &mut inner, link);
        true
    }

    /// Places a box with no pending children, propagated payloads, anchor or contents shift.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_directly(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
        root: Option<RunRootFragment>,
        abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
        placement: run_state::BoxPlacement,
        geometry: FragmentGeometry,
        facts: run_state::FactsDecidedByParent,
        containing_line_box_index: Option<u32>,
        offset_in_frame: FfiCssPixelPoint,
        cells_for_abspos: Option<CellsInFrame>,
    ) -> PlacedFragment {
        let mut inner = self.inner.borrow_mut();
        let content_size = (geometry.cells.content_inline_size, geometry.cells.content_block_size);
        let physical_content_size = pass.frame.size_to_physical(content_size.0, content_size.1);
        self.record_direct_placement(
            pass,
            &mut inner,
            node,
            placement,
            physical_content_size,
            cells_for_abspos,
        );
        let link_placement = LinkPlacement::of_box(
            &facts,
            &geometry.cells,
            abspos_layout_inputs,
            containing_line_box_index,
            pass.frame,
        );
        let fragment = fragment_of_placed_box(
            pass,
            node,
            root.map(|root| root.fragment),
            Vec::new(),
            geometry,
            facts.fragment_facts.breaks,
            PendingPayload::default(),
            FfiCssPixelPoint::default(),
        );
        let link = PendingLink {
            fragment: fragment.clone(),
            offset_in_frame,
            frame: pass.frame,
            placement: link_placement,
            containing_block_size: None,
        };
        self.attach_direct_link(pass, &mut inner, link);
        PlacedFragment {
            fragment,
            exports_payloads: false,
            abspos_block_end: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_fragment_for_placed_box(
        &self,
        pass: &LayoutPass<'_>,
        node: crate::layout::node_data::NodeSlotId,
        containing_block: Option<crate::layout::node_data::NodeSlotId>,
        geometry: FragmentGeometry,
        facts: run_state::FactsDecidedByParent,
        abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
        containing_line_box_index: Option<u32>,
        offset_in_frame: FfiCssPixelPoint,
        own_anchor_candidate_border_box_rect: Option<CssPixelRect>,
        physical_contents_shift: FfiCssPixelPoint,
    ) -> PlacedFragment {
        let placement = facts.placement.expect("a box is placed before its fragment is built");
        let mut inner = self.inner.borrow_mut();
        let slot = node.slot_index();
        let PendingFragment {
            node: _,
            arrived,
            children,
            pending_abspos: pending_abspos_from_placed_box,
            anchor_candidates: anchor_candidates_from_placed_box,
            inline_containing_block_rects: inline_containing_block_rects_from_placed_box,
            payload,
        } = inner
            .pending_fragments
            .remove(&slot)
            .unwrap_or_else(|| PendingFragment::new(node));
        let content_size = (geometry.cells.content_inline_size, geometry.cells.content_block_size);
        let physical_content_size = pass.frame.size_to_physical(content_size.0, content_size.1);
        pass.fragment_builder_scratch()
            .note_physical_content_size(self.builder, node, physical_content_size);
        let link_placement = LinkPlacement::of_box(
            &facts,
            &geometry.cells,
            abspos_layout_inputs,
            containing_line_box_index,
            pass.frame,
        );
        let fragment = fragment_of_placed_box(
            pass,
            node,
            arrived,
            children,
            geometry,
            facts.fragment_facts.breaks,
            payload,
            physical_contents_shift,
        );
        let link = PendingLink {
            fragment: fragment.clone(),
            offset_in_frame,
            frame: pass.frame,
            placement: link_placement,
            containing_block_size: None,
        };
        self.attach(pass, &mut inner, link, containing_block);
        let exports_payloads = !pending_abspos_from_placed_box.is_empty()
            || !anchor_candidates_from_placed_box.is_empty()
            || !inline_containing_block_rects_from_placed_box.is_empty()
            || own_anchor_candidate_border_box_rect.is_some();
        let content_offset = placement.content_offset_in_containing_block;
        let frames = exports_payloads
            .then(|| {
                let own = formatting_context::frame_established_by(pass, node);
                (own != pass.frame).then_some(PlacedBoxFrames {
                    own,
                    containing_block: pass.frame,
                    physical_content_size,
                })
            })
            .flatten();
        for mut entry in pending_abspos_from_placed_box {
            debug_assert!(
                entry.containing_block() != node,
                "an abspos registration outlived its containing block's placement drain (slot {})",
                entry.child_box.slot_index()
            );
            propagate_payload_into_containing_block_space(&mut entry, node, containing_block, content_offset, frames);
            match inner
                .pending_fragments
                .get_mut(&entry.coordinate_space_box.slot_index())
            {
                Some(pending_fragment) => {
                    pending_fragment.pending_abspos.push(entry);
                    inner.holds_pending_abspos_below_root = true;
                }
                None => inner.pending_abspos_at_root.push(self.root_node, entry),
            }
        }
        let own_candidate = own_anchor_candidate_border_box_rect.map(|border_box_rect| AnchorCandidate {
            node,
            border_box_rect,
            coordinate_space_box: containing_block.unwrap_or(node),
        });
        for mut candidate in anchor_candidates_from_placed_box.into_iter().chain(own_candidate) {
            propagate_payload_into_containing_block_space(
                &mut candidate,
                node,
                containing_block,
                offset_in_frame,
                frames,
            );
            match inner
                .pending_fragments
                .get_mut(&candidate.coordinate_space_box.slot_index())
            {
                Some(pending_fragment) => pending_fragment.anchor_candidates.push(candidate),
                None => inner.anchor_candidates_at_root.push(candidate),
            }
        }
        for mut payload in inline_containing_block_rects_from_placed_box {
            propagate_payload_into_containing_block_space(&mut payload, node, containing_block, content_offset, frames);
            match inner
                .pending_fragments
                .get_mut(&payload.coordinate_space_box.slot_index())
            {
                Some(pending_fragment) => pending_fragment.inline_containing_block_rects.push(payload),
                None => inner.inline_containing_block_rects_at_root.push(payload),
            }
        }
        PlacedFragment {
            fragment,
            exports_payloads,
            abspos_block_end: None,
        }
    }

    /// Attaches `link`, the link a box committed, placed again without laying the box out. The run notes no placement
    /// of the box and keeps no cells of it for absolutely positioned boxes, as only its own subtree reads those.
    pub(crate) fn attach_link_of_reused_box(&self, pass: &LayoutPass<'_>, link: PendingLink) {
        let containing_block = link.placement.containing_block;
        let mut inner = self.inner.borrow_mut();
        self.attach(
            pass,
            &mut inner,
            link,
            (!containing_block.is_invalid()).then_some(containing_block),
        );
    }

    /// The links the run attached last in `containing_block` and at its top, the one `node` would be among.
    fn last_links_attached_for(
        inner: &mut RunFragmentBuilderInner,
        containing_block: crate::layout::node_data::NodeSlotId,
    ) -> [Option<&mut Vec<PendingLink>>; 2] {
        [
            inner
                .pending_fragments
                .get_mut(&containing_block.slot_index())
                .map(|pending_fragment| &mut pending_fragment.children),
            Some(&mut inner.top_scope_links),
        ]
    }

    /// Calls `inspect` with the link the run attached last in `containing_block`, where it is one for `node`, and
    /// answers what it answers, or none where it is not.
    pub(crate) fn with_last_link_attached_for<R>(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        containing_block: crate::layout::node_data::NodeSlotId,
        inspect: impl FnOnce(&PendingLink) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.borrow_mut();
        Self::last_links_attached_for(&mut inner, containing_block)
            .into_iter()
            .flatten()
            .find_map(|links| links.last().filter(|attached| attached.fragment.node == node))
            .map(inspect)
    }

    /// Takes back the link the run attached last in `containing_block`, where it is one for `node`.
    pub(crate) fn detach_last_link_attached_for(
        &self,
        node: crate::layout::node_data::NodeSlotId,
        containing_block: crate::layout::node_data::NodeSlotId,
    ) -> Option<PendingLink> {
        let mut inner = self.inner.borrow_mut();
        Self::last_links_attached_for(&mut inner, containing_block)
            .into_iter()
            .flatten()
            .find(|links| links.last().is_some_and(|attached| attached.fragment.node == node))?
            .pop()
    }

    /// How many abspos containing block contributions the run has collected so far.
    /// How many abspos containing block info contributions the run has received so far, which only grows.
    pub(crate) fn abspos_containing_block_info_contributions_received(&self) -> u64 {
        self.inner.borrow().abspos_containing_block_info_contributions_received
    }

    fn attach(
        &self,
        pass: &LayoutPass<'_>,
        inner: &mut RunFragmentBuilderInner,
        link: PendingLink,
        containing_block: Option<crate::layout::node_data::NodeSlotId>,
    ) {
        let Some(containing_block) = containing_block else {
            self.push_to_top_scope(pass, inner, link);
            return;
        };
        if containing_block == self.root_node || Some(containing_block.slot_index()) == self.root_containing_block_slot
        {
            self.push_to_top_scope(pass, inner, link);
            return;
        }
        if let Some(pending_fragment) = inner.pending_fragments.get_mut(&containing_block.slot_index()) {
            pending_fragment.children.push(link);
            return;
        }
        // NB: A containing block the run placed already is sealed, so the box goes to the top of the run's fragments.
        if self.is_entry_accumulator || self.with_placements(pass, |placements| placements.is_placed(containing_block))
        {
            inner.holds_links_beside_their_sealed_containing_blocks |= !self.is_entry_accumulator;
            self.push_to_top_scope(pass, inner, link);
            return;
        }
        let mut pending_fragment = PendingFragment::new(containing_block);
        pending_fragment.children.push(link);
        inner
            .pending_fragments
            .insert(containing_block.slot_index(), pending_fragment);
    }

    /// Puts `link` at the top of the run's fragments, with the physical content size of its containing block where the
    /// run placed that block already.
    fn push_to_top_scope(&self, pass: &LayoutPass<'_>, inner: &mut RunFragmentBuilderInner, mut link: PendingLink) {
        if link.containing_block_size.is_none() {
            let containing_block = effective_containing_block(pass, &link);
            link.containing_block_size =
                self.with_placements(pass, |placements| placements.physical_content_size_of(containing_block));
        }
        inner.top_scope_links.push(link);
    }

    pub(crate) fn take_run_contents(&self, pass: &LayoutPass<'_>) -> RunContents {
        debug_assert!(
            !self.is_entry_accumulator,
            "an entry accumulator closes as a pass, not a run"
        );
        self.close(pass)
    }

    pub(crate) fn take_completed_pass(&self, pass: &LayoutPass<'_>) -> CompletedPassFragments {
        debug_assert!(
            self.is_entry_accumulator,
            "an ordinary run closes into the contents of its root"
        );
        let root = self.close(pass);
        // NB: A link at the top of a pass whose containing block the pass did not place, such as the containing block of
        //     a partial relayout's root, keeps the containing block it committed.
        CompletedPassFragments {
            roots: root
                .scoped_descendants
                .into_iter()
                .map(|link| {
                    let containing_block_size = link
                        .containing_block_size
                        .unwrap_or_else(|| committed_content_size_of(pass, effective_containing_block(pass, &link)));
                    link.into_link(containing_block_size)
                })
                .collect(),
        }
    }

    fn close(&self, pass: &LayoutPass<'_>) -> RunContents {
        let mut inner = self.inner.take();
        let mut payloads_past_run = PayloadsPastRun {
            pending_abspos: std::mem::take(&mut inner.pending_abspos_at_root).entries,
            anchor_candidates: std::mem::take(&mut inner.anchor_candidates_at_root),
            inline_containing_block_rects: std::mem::take(&mut inner.inline_containing_block_rects_at_root),
            abspos_containing_block_info: std::mem::take(&mut inner.abspos_containing_block_info_contributions),
        };
        let mut pending_fragments = std::mem::take(&mut inner.pending_fragments);
        for (_, pending_fragment) in pending_fragments.drain() {
            append_payloads(&mut payloads_past_run.pending_abspos, pending_fragment.pending_abspos);
            append_payloads(
                &mut payloads_past_run.anchor_candidates,
                pending_fragment.anchor_candidates,
            );
            append_payloads(
                &mut payloads_past_run.inline_containing_block_rects,
                pending_fragment.inline_containing_block_rects,
            );
            // NB: Every formatting context places the containing blocks of the children it places, or leaves them
            //     unplaced with the children they contain.
            assert!(
                pending_fragment.children.is_empty(),
                "{:?} contains placed children but was never placed",
                pending_fragment.node
            );
        }
        // NB: A child run's root that the run never placed keeps its fragment at the top of the run's fragments, as its
        //     subtree goes with it.
        for ChildLeftUnplaced { root, unplaced_child } in std::mem::take(&mut inner.children_left_unplaced) {
            let node = root.fragment.node;
            let facts = unplaced_child.facts_decided_by_parent;
            let placement = LinkPlacement::of_box(&facts, &unplaced_child.geometry.cells, None, None, pass.frame);
            let link = PendingLink {
                fragment: fragment_of_placed_box(
                    pass,
                    node,
                    Some(root.fragment),
                    Vec::new(),
                    unplaced_child.geometry,
                    facts.fragment_facts.breaks,
                    PendingPayload::default(),
                    FfiCssPixelPoint::default(),
                ),
                offset_in_frame: FfiCssPixelPoint::default(),
                frame: pass.frame,
                placement,
                containing_block_size: None,
            };
            self.push_to_top_scope(pass, &mut inner, link);
        }
        self.with_placements(pass, |placements| {
            for entry in &mut payloads_past_run.pending_abspos {
                debug_assert!(
                    {
                        let containing_block = entry.containing_block();
                        containing_block.is_invalid()
                            || containing_block == self.root_node
                            || !placements.is_placed(containing_block)
                    },
                    "a drainable abspos registration survived its containing block's run (slot {})",
                    entry.child_box.slot_index()
                );
                propagate_payload_toward_run_root_space(entry, self.root_node, placements, pass);
            }
            for candidate in &mut payloads_past_run.anchor_candidates {
                propagate_payload_toward_run_root_space(candidate, self.root_node, placements, pass);
            }
            for payload in &mut payloads_past_run.inline_containing_block_rects {
                propagate_payload_toward_run_root_space(payload, self.root_node, placements, pass);
            }
        });
        let mut placed_boxes = std::mem::take(&mut inner.placed_boxes);
        placed_boxes.placed_slots.clear();
        placed_boxes.cells_of_abspos_containing_blocks.clear();
        placed_boxes.scrollable_containing_block_of_root = None;
        return_spare_fragment_builder_buffers(
            pass.worker_scratch(),
            FragmentBuilderBuffers {
                pending_fragments,
                placed_boxes,
            },
        );
        RunContents {
            node: self.root_node,
            scoped_descendants: inner.top_scope_links,
            holds_links_beside_their_sealed_containing_blocks: inner.holds_links_beside_their_sealed_containing_blocks,
            payloads_past_run,
        }
    }
}

// A pass's fragments are an immutable publication that later passes and paintable rows share.
const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<CompletedPassFragments>();
};
