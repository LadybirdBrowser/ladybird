/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A display list packed into painted and foreign layers, nested inside composited effect groups.

use crate::display_list::commands::{EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::effect_geometry::{
    LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS, filter_may_spread_at_some_sample,
};
pub use crate::display_list::placement::{
    CompositeClip, CompositeClipPath, RasterSpace, RasterSpaceAnchorKind, RasterSpaceIndex,
};
use crate::display_list::placement::{
    EXTENT_LIMIT_IN_DEVICE_PIXELS, enclosing_int_rect_within_extent_limit, space_and_ancestors_below_viewport,
};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{DisplayListStorage, ListSpan};
use crate::display_list::summary::LiveContent;

use crate::display_list::window_server_placement::{
    WhyWindowServerCannotCompositeEffect, WhyWindowServerCannotShowMedia, WindowServerPlacement,
    WindowServerPlacementOfEffect, window_server_placement_of_effect,
};
use crate::visual_context::queries::backdrop_reader_by_reading_effect_index;
use crate::visual_context::{
    EntriesWorkedOutAsRead, VisualContextTree, WorldTransformsWorkedOutAsRead, device_offset_for_index,
};
use libgfx_rust::{AffineTransform, CornerRadii, FloatMatrix4x4, FloatPoint, IntPoint, IntRect};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

pub mod planning;

// Twice the extent limit of a plan, which leaves room for the margins that planning adds past the extent of a space.
// The rects of a stack are within it, and so are the offsets a frame composites spaces at, so that
// a rect offset by such an offset still fits in an `IntRect`.
const COORDINATE_LIMIT_IN_DEVICE_PIXELS: i32 = 2 * EXTENT_LIMIT_IN_DEVICE_PIXELS as i32;

/// Whether `rect` lies within the coordinate limit that the rects of a stack keep to. A list in a viewport that does not
/// is one layer.
fn rect_is_within_coordinate_limit(rect: IntRect) -> bool {
    let limit = i64::from(COORDINATE_LIMIT_IN_DEVICE_PIXELS);
    let (x, y, width, height) = (
        i64::from(rect.x),
        i64::from(rect.y),
        i64::from(rect.width),
        i64::from(rect.height),
    );
    width >= 0 && height >= 0 && x >= -limit && y >= -limit && x + width <= limit && y + height <= limit
}

/// The most carets and scroll bars that get layers, each of which the compositor paints into a small surface of its
/// own.
pub const MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD: usize = 64;

pub const MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS: i32 = 2;

/// The most composited effects that nest around a layer of a plan: the effects a frame composites the layer inside,
/// each inside the next. Pages nest far fewer, as the compositor composites only an effect that it animates, or one
/// around a layer of its own, such as of a scroller, a sticky box or a canvas.
pub const MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS: usize = 32;

/// The farthest that the filters of the effects a frame composites around a layer read past each pixel of it, summed, in
/// device pixels. A frame keys the tiles of a layer that far past what it shows, and a larger sum is cut to this.
pub const LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS: i32 =
    4 * LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS as i32;

pub(crate) fn media_name(content: LiveContent) -> &'static str {
    match content {
        LiveContent::Canvas(_) => "canvas",
        LiveContent::VideoFrame(_) => "video",
        LiveContent::ImageFrame(_) => "image",
        LiveContent::CompositedContext(_) => "composited context",
        LiveContent::Caret => "caret",
        LiveContent::ScrollBar { vertical: true, .. } => "vertical scroll bar",
        LiveContent::ScrollBar { vertical: false, .. } => "horizontal scroll bar",
    }
}

/// Why the compositor cannot composite an effect, which keeps what it holds from having layers of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyCompositorCannotCompositeEffect {
    FilterMovesWhatItFilters,
    FilterReadsFartherThanTilesAreFollowed,
}

impl std::fmt::Display for WhyCompositorCannotCompositeEffect {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyCompositorCannotCompositeEffect::FilterMovesWhatItFilters => "filter that moves what it filters",
            WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed => {
                "filter that reads farther than tiles are followed"
            }
        })
    }
}

/// Why a list is painted in a single layer that replays all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyListIsOneLayer {
    EmptyViewport,
    ViewportIsPastCoordinateLimit,
    EmptyDisplayList,
    RootIsolationEffectIsNotPlainGroup,
    CompositedEffectsNestTooDeep,
    PlanHoldsTooManyNodesOrSpans,
    /// What an effect that replays into a layer of its own applies to is not one stretch of the list: other content is
    /// painted in between, or a depth sort replays some of it.
    EffectIsEnteredTwice,
    /// A frame drawn as the plan was made for shows more tiles than the compositor holds for a frame.
    PlanShowsTooManyTiles,
}

impl std::fmt::Display for WhyListIsOneLayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyListIsOneLayer::EmptyViewport => "empty viewport",
            WhyListIsOneLayer::ViewportIsPastCoordinateLimit => "viewport is past the coordinate limit",
            WhyListIsOneLayer::EmptyDisplayList => "empty display list",
            WhyListIsOneLayer::RootIsolationEffectIsNotPlainGroup => "root isolation effect is not a plain group",
            WhyListIsOneLayer::CompositedEffectsNestTooDeep => {
                return write!(
                    formatter,
                    "composited effects nest deeper than {MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS}"
                );
            }
            WhyListIsOneLayer::PlanHoldsTooManyNodesOrSpans => {
                "plan exceeds the limit on compositing nodes or run spans"
            }
            WhyListIsOneLayer::EffectIsEnteredTwice => "an effect is entered twice",
            WhyListIsOneLayer::PlanShowsTooManyTiles => "plan shows more tiles than a frame holds",
        })
    }
}

/// How the lines that describe a stack name the visual context nodes they mention.
pub trait VisualContextNodeNamer {
    fn name_of_spatial_node(&self, index: SpatialNodeIndex) -> String;
    fn name_of_effect_node(&self, index: EffectNodeIndex) -> String;
}

/// Names visual context nodes by their indices in the tree.
pub struct NodeNamesFromIndices;

impl VisualContextNodeNamer for NodeNamesFromIndices {
    fn name_of_spatial_node(&self, index: SpatialNodeIndex) -> String {
        format!("s{}", index.0)
    }

    fn name_of_effect_node(&self, index: EffectNodeIndex) -> String {
        format!("e{}", index.0)
    }
}

/// Stable across lists with the same raster space, composite clips and enclosing effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompositingIdentity(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerIdentity {
    Painted {
        placement: CompositingIdentity,
        ordinal: u32,
    },
    Media {
        content: LiveContent,
        ordinal: u32,
    },
}

/// How the frame composites the rasters of a space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpaceToFrame {
    /// Translated by whole device pixels.
    Offset(IntPoint),
    /// Through a transform from the space's raster pixels to the frame's, for a space whose anchor the compositor
    /// animates.
    Transform(AffineTransform),
}

impl Eq for SpaceToFrame {}

// A rect that a transform maps past the extent limit shows nothing there, and is kept within the limit so that the
// arithmetic of the rect does not overflow.
impl SpaceToFrame {
    /// The frame's pixels that `rect_in_space` covers, or the bounds of them.
    pub fn rect_in_frame(self, rect_in_space: IntRect) -> IntRect {
        match self {
            SpaceToFrame::Offset(offset) => rect_in_space.translated(offset.x, offset.y),
            SpaceToFrame::Transform(_) if rect_in_space.is_empty() => IntRect::default(),
            SpaceToFrame::Transform(transform) => transform_and_inverse_that_show_space(transform)
                .map_or(IntRect::default(), |(transform, _)| {
                    enclosing_int_rect_within_extent_limit(transform.map_rect(rect_in_space.to_float()))
                }),
        }
    }

    /// The space's pixels that `rect_in_frame` covers, or the bounds of them.
    pub fn rect_in_space(self, rect_in_frame: IntRect) -> IntRect {
        match self {
            SpaceToFrame::Offset(offset) => rect_in_frame.translated(-offset.x, -offset.y),
            SpaceToFrame::Transform(_) if rect_in_frame.is_empty() => IntRect::default(),
            SpaceToFrame::Transform(transform) => transform_and_inverse_that_show_space(transform)
                .map_or(IntRect::default(), |(_, inverse)| {
                    enclosing_int_rect_within_extent_limit(inverse.map_rect(rect_in_frame.to_float()))
                }),
        }
    }
}

fn within_coordinate_limit(value: i64) -> i64 {
    let limit = i64::from(COORDINATE_LIMIT_IN_DEVICE_PIXELS);
    value.clamp(-limit, limit)
}

// The edges are kept within the coordinate limit, so that the size between them still fits in an `IntRect`.
fn rect_at_raster_scale(rect: IntRect, factor: i32) -> IntRect {
    let at_raster_scale = |coordinate: i64| within_coordinate_limit(coordinate * i64::from(factor));
    let (left, top) = (at_raster_scale(i64::from(rect.x)), at_raster_scale(i64::from(rect.y)));
    let right = at_raster_scale(i64::from(rect.x) + i64::from(rect.width));
    let bottom = at_raster_scale(i64::from(rect.y) + i64::from(rect.height));
    IntRect::new(left as i32, top as i32, (right - left) as i32, (bottom - top) as i32)
}

fn corner_radii_at_raster_scale(radii: CornerRadii, factor: i32) -> CornerRadii {
    let scaled = |radius: libgfx_rust::CornerRadius| libgfx_rust::CornerRadius {
        horizontal_radius: radius.horizontal_radius.saturating_mul(factor),
        vertical_radius: radius.vertical_radius.saturating_mul(factor),
    };
    CornerRadii {
        top_left: scaled(radii.top_left),
        top_right: scaled(radii.top_right),
        bottom_right: scaled(radii.bottom_right),
        bottom_left: scaled(radii.bottom_left),
    }
}

/// A transform of a space and its inverse, or none for a transform that shows nothing of the space: one with a value
/// that is not finite, or one without an inverse of finite values.
fn transform_and_inverse_that_show_space(transform: AffineTransform) -> Option<(AffineTransform, AffineTransform)> {
    let is_finite = |transform: AffineTransform| transform.values.iter().all(|value| value.is_finite());
    let inverse = transform.inverse()?;
    (is_finite(transform) && is_finite(inverse)).then_some((transform, inverse))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct GroupIndex(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerIndex(pub usize);

#[derive(Clone, Debug, PartialEq)]
pub struct LayerPlacement {
    pub raster_space_index: RasterSpaceIndex,
    pub composite_clips: Arc<[CompositeClip]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaintedLayer {
    pub placement: LayerPlacement,
    pub reach: IntRect,
    pub runs: Vec<ListSpan>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForeignLayer {
    pub placement: LayerPlacement,
    pub reach: IntRect,
    pub content: LiveContent,
    pub ordinal: u32,
    pub record_span: ListSpan,
}

/// Child lists are indexed in the compositing tree arena.
#[derive(Clone, Debug, PartialEq)]
pub enum CompositingNode {
    Painted(PaintedLayer),
    Foreign(ForeignLayer),
    EffectGroup {
        effect: EffectNodeIndex,
        placement: LayerPlacement,
        reach: Reach<IntRect>,
        children: GroupIndex,
    },
}

impl CompositingNode {
    fn placement(&self) -> &LayerPlacement {
        match self {
            Self::Painted(layer) => &layer.placement,
            Self::Foreign(layer) => &layer.placement,
            Self::EffectGroup { placement, .. } => placement,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GroupChildren(pub(super) Vec<CompositingNode>);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompositeChild {
    Layer(LayerIndex),
    Group(GroupIndex),
}

// A leaf or effect group's position in the compositing tree. Group zero holds the roots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct NodeAddress {
    group: GroupIndex,
    position: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LeafLookup {
    address: NodeAddress,
    identity: LayerIdentity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GroupLookup {
    address: NodeAddress,
    identity: CompositingIdentity,
    first_layer: usize,
    end_layer: usize,
    reads_below: bool,
    spreads: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectGroup<'a> {
    pub effect: EffectNodeIndex,
    pub placement: &'a LayerPlacement,
    pub reach: Reach<IntRect>,
    pub parent: Option<GroupIndex>,
    pub group_index: GroupIndex,
    pub identity: CompositingIdentity,
    pub first_layer: LayerIndex,
    pub reads_what_is_composited_below_it: bool,
    pub filter_spreads_what_it_composites: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayerContent {
    Painted,
    Media { record_span: ListSpan },
    OwnSurface { record_span: ListSpan },
}

/// A leaf in paint order, borrowing its clips and runs from the compositing tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer<'a> {
    pub placement: &'a LayerPlacement,
    pub identity: LayerIdentity,
    pub group: Option<GroupIndex>,
    pub reach: IntRect,
    pub content: LayerContent,
    pub record_spans: &'a [ListSpan],
}

/// Where content whose pixels an animation of the tree changes can show, in the raster coordinates of a space. Content
/// of a space whose anchor the compositor animates is told in the space that space is in, wherever the animation takes
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimatedContentReach {
    /// The index of the animation among the visual animations of the tree.
    pub animation_index: u32,
    pub raster_space_index: RasterSpaceIndex,
    pub reach: IntRect,
}

/// The packed compositing tree with paint-order leaf indices for raster, damage and presentation. The first
/// leaf holds the surface clear color. Every other leaf is composited over what has already been drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerStack {
    /// The viewport's space, and for a stack of more than one layer, the spaces `RasterSpaces::spaces_at_anchors` makes
    /// at the anchors `raster_space_anchors` gives for the tree, without the extent of each space but the viewport's.
    pub spaces: Vec<RasterSpace>,
    pub(super) tree: Vec<GroupChildren>,
    leaves: Vec<LeafLookup>,
    group_lookup: Vec<GroupLookup>,
    pub base_layer: LayerIndex,
    /// Why the stack is one layer that replays the whole list, if it is.
    pub why_list_is_one_layer: Option<WhyListIsOneLayer>,
    pub layering_obstacles: LayeringObstacles,
    /// Per raster space, whether records its tiles hold move within it as nodes that move on their own, or that the
    /// compositor scrolls without the space following them, do. Canvases, videos and nested contexts with layers of
    /// their own hold none of those records.
    pub tiles_hold_content_moving_within_space_by_space_index: Vec<bool>,
    /// Per raster space whose anchor the compositor animates and that holds content, where that content can show in
    /// the raster coordinates of the space it is in wherever the animation takes it.
    pub swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>>,
    /// Per animation of the tree and raster space, where content whose pixels the animation changes can show, sorted by
    /// animation and space, or none where the plan cannot tell.
    pub reach_of_animated_content: Option<Vec<AnimatedContentReach>>,
    /// How many raster pixels each device pixel of the plan is: 1 for a stack as planned, and the power of two a stack
    /// from `at_raster_scale` is at.
    pub raster_scale: i32,
}

/// What a window server composites by itself of the layers of a frame, besides the canvases and videos it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowServerCompositing {
    /// Whether it shows each tile of a painted layer as a layer of its own, which it moves with the layer's space,
    /// through the transform of a space the compositor animates too, clips to the layer's composite clips, and
    /// composites inside the effects it can composite, so that a frame all of whose layers it shows needs no surface
    /// of its own. One that does not shows no layer of the frame, not even its canvases and videos.
    pub shows_tiles_of_painted_layers: bool,
    pub shows_extended_range_tiles: bool,
    /// Whether it runs what it shows below a layer through a blur and color matrices, as a backdrop filter does.
    pub filters_what_is_below_layers: bool,
}

/// What the window server can show by itself of a stack under the values of one frame, and what the compositor can
/// precomposite for it.
pub struct WhatWindowServerShowsOfFrame<'a> {
    pub compositing: WindowServerCompositing,
    /// Whether it can show the canvas or video of a media layer by itself.
    pub can_show_media_of_layer: &'a dyn Fn(LayerIndex) -> bool,
    /// Whether it can composite the effect of a composited node by itself, around the layers the node holds.
    pub can_composite_effect_of_node: &'a dyn Fn(GroupIndex) -> bool,
    /// Whether the compositor can precomposite the effect of a composited node that the window server cannot composite.
    pub can_precomposite_effect_of_node: &'a dyn Fn(GroupIndex) -> bool,
}

/// How a layer of a frame reaches the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerPresentation {
    /// The compositor composites the layer into the store of the frame.
    HeldByFrame,
    /// The window server shows the layer by itself: tile by tile, or as a canvas or video.
    ShownByWindowServer,
    /// The compositor precomposites this enclosing effect group: it composites all that is
    /// inside the effect into a surface of the effect, and the window server shows that surface as one layer.
    InPrecompositedEffect(GroupIndex),
}

impl LayerPresentation {
    pub fn is_held_by_frame(self) -> bool {
        self == LayerPresentation::HeldByFrame
    }
}

/// How the window server can composite each composited effect of a stack under the values of one frame, or why it
/// cannot, and whether the compositor can precomposite the effect, by the index of the effect's node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowServerPlacementsOfEffects {
    placement_by_node_index: Vec<Option<Result<WindowServerPlacementOfEffect, WhyWindowServerCannotCompositeEffect>>>,
    can_precomposite_effect_by_node_index: Vec<bool>,
}

impl WindowServerPlacementsOfEffects {
    /// How the window server can composite the effect of the node, or why it cannot. None for a node that is
    /// composited inside no effect of its own.
    pub fn of_node(
        &self,
        node_index: GroupIndex,
    ) -> Option<&Result<WindowServerPlacementOfEffect, WhyWindowServerCannotCompositeEffect>> {
        self.placement_by_node_index.get(node_index.0)?.as_ref()
    }

    /// Whether the compositor can precomposite the effect of the node: the effect isolates what is inside it from what
    /// is below it, and reads nothing below it, so that a surface of the effect holds all the effect draws.
    pub fn can_precomposite_effect_of_node(&self, node_index: GroupIndex) -> bool {
        self.can_precomposite_effect_by_node_index
            .get(node_index.0)
            .copied()
            .unwrap_or(false)
    }
}

/// Why a frame holds a layer, compositing it itself, rather than the window server showing the layer by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyFrameHoldsLayer {
    ListIsOneLayer,
    InsideAnEffectTheCompositorComposites,
    WindowServerCannotShowItsContent,
    CompositedWithinAPath,
    ReachesFartherThanASurfaceOfItsOwnHolds,
    UnderALayerTheFrameHolds,
}

impl std::fmt::Display for WhyFrameHoldsLayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyFrameHoldsLayer::ListIsOneLayer => "the list is one layer",
            WhyFrameHoldsLayer::InsideAnEffectTheCompositorComposites => {
                "it is inside an effect the compositor composites"
            }
            WhyFrameHoldsLayer::WindowServerCannotShowItsContent => "the window server cannot show its content",
            WhyFrameHoldsLayer::CompositedWithinAPath => "it is composited within a path",
            WhyFrameHoldsLayer::ReachesFartherThanASurfaceOfItsOwnHolds => {
                "it reaches farther than a surface of its own holds"
            }
            WhyFrameHoldsLayer::UnderALayerTheFrameHolds => "it is under a layer the frame holds",
        })
    }
}

/// Where the window server can show each canvas and video layer of a stack under the values of one frame, or why it
/// cannot, by layer index. A stack is kept while its spaces scroll and its media move with them, so each frame works
/// this out anew.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowServerPlacementsOfMedia {
    placement_by_layer_index: Vec<Option<Result<WindowServerPlacement, WhyWindowServerCannotShowMedia>>>,
}

impl WindowServerPlacementsOfMedia {
    /// Where the window server can show the canvas or video of the layer, or why it cannot. None for a layer that holds
    /// no canvas or video.
    pub fn of_layer(
        &self,
        layer_index: LayerIndex,
    ) -> Option<&Result<WindowServerPlacement, WhyWindowServerCannotShowMedia>> {
        self.placement_by_layer_index.get(layer_index.0)?.as_ref()
    }
}

/// Where the window server can show the canvases and videos of a stack under the values of one frame, and how each
/// layer reaches the screen where it can show every canvas and video it has a placement for, as the dump tells them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowServerPresentationOfMedia {
    pub placements: WindowServerPlacementsOfMedia,
    pub placements_of_effects: WindowServerPlacementsOfEffects,
    /// By layer index.
    pub presentation_by_layer_index: Vec<LayerPresentation>,
    pub window_server_compositing: WindowServerCompositing,
}

impl WindowServerPresentationOfMedia {
    fn presentation_of_layer(&self, layer_index: LayerIndex) -> LayerPresentation {
        self.presentation_by_layer_index
            .get(layer_index.0)
            .copied()
            .unwrap_or(LayerPresentation::HeldByFrame)
    }

    fn layer_is_shown_by_window_server(&self, layer_index: LayerIndex) -> bool {
        self.presentation_of_layer(layer_index) == LayerPresentation::ShownByWindowServer
    }

    pub fn gain_map_description_of_painted_layer(&self, stack: &LayerStack, layer_index: LayerIndex) -> String {
        match self.presentation_of_layer(layer_index) {
            LayerPresentation::ShownByWindowServer if self.window_server_compositing.shows_extended_range_tiles => {
                "images with gain maps: can be rastered in extended range".into()
            }
            presentation => {
                let reason = match presentation {
                    LayerPresentation::ShownByWindowServer => {
                        "the window server shows only standard-range tiles".into()
                    }
                    LayerPresentation::InPrecompositedEffect(_) => "inside a precomposited effect".into(),
                    LayerPresentation::HeldByFrame => self
                        .why_frame_holds_painted_layer(stack, layer_index)
                        .map_or_else(|| "held by the frame".into(), |reason| reason.to_string()),
                };
                format!("images with gain maps: drawn as base images: {reason}")
            }
        }
    }

    /// Whether the compositor precomposites the effect of the composited node of `stack`, which the presentation is of.
    fn effect_of_node_is_precomposited(&self, node_index: GroupIndex) -> bool {
        self.presentation_by_layer_index.iter().any(|presentation| {
            matches!(presentation, LayerPresentation::InPrecompositedEffect(group_index)
                if *group_index == node_index)
        })
    }

    /// Why the frame holds a painted layer of `stack`, which the presentation is of, where the window server shows
    /// tiles and still does not show the layer by itself.
    fn why_frame_holds_painted_layer(&self, stack: &LayerStack, layer_index: LayerIndex) -> Option<WhyFrameHoldsLayer> {
        if !self.window_server_compositing.shows_tiles_of_painted_layers
            || !self.presentation_of_layer(layer_index).is_held_by_frame()
        {
            return None;
        }
        Some(self.with_what_window_server_shows_of_frame(|window_server| {
            stack.why_frame_holds_layer(layer_index, window_server)
        }))
    }

    /// Hands `read` what the window server shows by itself where it can show every canvas and video it has a
    /// placement for, and composite every effect it has a placement for.
    fn with_what_window_server_shows_of_frame<Answer>(
        &self,
        read: impl FnOnce(&WhatWindowServerShowsOfFrame<'_>) -> Answer,
    ) -> Answer {
        read(&WhatWindowServerShowsOfFrame {
            compositing: self.window_server_compositing,
            can_show_media_of_layer: &|layer_index| matches!(self.placements.of_layer(layer_index), Some(Ok(_))),
            can_composite_effect_of_node: &|node_index| {
                matches!(self.placements_of_effects.of_node(node_index), Some(Ok(_)))
            },
            can_precomposite_effect_of_node: &|node_index| {
                self.placements_of_effects.can_precomposite_effect_of_node(node_index)
            },
        })
    }
}

fn identity_of_node(
    spaces: &[RasterSpace],
    raster_space_index: RasterSpaceIndex,
    composite_clips: &[CompositeClip],
) -> CompositingIdentity {
    let mut hasher = foldhash::fast::FixedState::with_seed(0x706c_6163_656d_656e).build_hasher();
    hasher.write_u64(spaces[raster_space_index.0].identity);
    for clip in composite_clips {
        hasher.write_u64(spaces[clip.raster_space_index.0].identity);
        for value in [clip.rect.x, clip.rect.y, clip.rect.width, clip.rect.height] {
            hasher.write_i32(value);
        }
        clip.corner_radii.hash(&mut hasher);
        if let Some(path) = &clip.path {
            path.hash_into(&mut hasher);
        }
    }
    CompositingIdentity(hasher.finish())
}

// An effect index names the effect for as long as the tree keeps the node, which outlives lists and scrolls.
fn identity_of_composited_node(parent_identity: CompositingIdentity, effect: EffectNodeIndex) -> CompositingIdentity {
    let mut hasher = foldhash::fast::FixedState::with_seed(0x636f_6d70_6f73_6974).build_hasher();
    hasher.write_u64(parent_identity.0);
    hasher.write_u32(effect.0);
    CompositingIdentity(hasher.finish())
}

// A node of a space inside a composited node is named apart from the node of the same space and clips outside it.
fn identity_of_node_inside_composited_node(
    composited_node_identity: CompositingIdentity,
    identity_outside_composited_nodes: CompositingIdentity,
) -> CompositingIdentity {
    let mut hasher = foldhash::fast::FixedState::with_seed(0x696e_7369_6465_636e).build_hasher();
    hasher.write_u64(composited_node_identity.0);
    hasher.write_u64(identity_outside_composited_nodes.0);
    CompositingIdentity(hasher.finish())
}

/// Child list zero is the root group. Every other child list belongs to one effect group.
#[derive(Clone, Debug, PartialEq)]
pub struct LayeredPlan {
    groups: Vec<GroupChildren>,
    tiles_hold_content_moving_within_space_by_space_index: Vec<bool>,
    swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>>,
    reach_of_animated_content: Option<Vec<AnimatedContentReach>>,
}

impl LayerStack {
    pub fn one_layer_replaying_whole_list(
        viewport_rect: IntRect,
        whole_list_span: ListSpan,
        why_list_is_one_layer: Option<WhyListIsOneLayer>,
        layering_obstacles: LayeringObstacles,
    ) -> Self {
        let spaces = vec![RasterSpace::of_viewport(viewport_rect)];
        let placement = LayerPlacement {
            raster_space_index: RasterSpaceIndex::VIEWPORT,
            composite_clips: Default::default(),
        };
        let identity = identity_of_node(&spaces, placement.raster_space_index, &[]);
        Self {
            tree: vec![GroupChildren(vec![CompositingNode::Painted(PaintedLayer {
                placement,
                reach: viewport_rect,
                runs: vec![whole_list_span],
            })])],
            leaves: vec![LeafLookup {
                address: NodeAddress::default(),
                identity: LayerIdentity::Painted {
                    placement: identity,
                    ordinal: 0,
                },
            }],
            group_lookup: vec![GroupLookup {
                end_layer: 1,
                ..Default::default()
            }],
            spaces,
            base_layer: LayerIndex(0),
            why_list_is_one_layer,
            layering_obstacles,
            tiles_hold_content_moving_within_space_by_space_index: vec![true],
            swept_reach_in_parent_space_by_space_index: vec![None],
            reach_of_animated_content: matches!(
                why_list_is_one_layer,
                Some(WhyListIsOneLayer::EmptyViewport | WhyListIsOneLayer::EmptyDisplayList)
            )
            .then(Vec::new),
            raster_scale: 1,
        }
    }

    fn of_layered_plan(
        plan: LayeredPlan,
        spaces: Vec<RasterSpace>,
        tree: &VisualContextTree,
        layering_obstacles: LayeringObstacles,
    ) -> Self {
        let mut stack = Self {
            spaces,
            group_lookup: vec![GroupLookup::default(); plan.groups.len()],
            tree: plan.groups,
            leaves: Vec::new(),
            base_layer: LayerIndex(0),
            why_list_is_one_layer: None,
            layering_obstacles,
            tiles_hold_content_moving_within_space_by_space_index: plan
                .tiles_hold_content_moving_within_space_by_space_index,
            swept_reach_in_parent_space_by_space_index: plan.swept_reach_in_parent_space_by_space_index,
            reach_of_animated_content: plan.reach_of_animated_content,
            raster_scale: 1,
        };
        let readers = (stack.tree.len() > 1).then(|| backdrop_reader_by_reading_effect_index(tree));
        stack.index_children(GroupIndex(0), &mut HashMap::new(), &|effect: EffectNodeIndex| {
            (
                readers
                    .as_ref()
                    .is_some_and(|readers| readers[effect.0 as usize].is_some()),
                filter_may_spread_at_some_sample(tree, effect),
            )
        });
        stack
    }

    fn index_children(
        &mut self,
        group: GroupIndex,
        ordinals: &mut HashMap<CompositingIdentity, u32>,
        effect_reads: &impl Fn(EffectNodeIndex) -> (bool, bool),
    ) {
        self.group_lookup[group.0].first_layer = self.leaves.len();
        for position in 0..self.tree[group.0].0.len() {
            let address = NodeAddress { group, position };
            let node = &self.tree[group.0].0[position];
            let placement = node.placement();
            let mut identity = identity_of_node(&self.spaces, placement.raster_space_index, &placement.composite_clips);
            if group.0 != 0 {
                identity = identity_of_node_inside_composited_node(self.group_lookup[group.0].identity, identity);
            }
            let identity = match node {
                CompositingNode::EffectGroup { effect, children, .. } => {
                    let child = *children;
                    let identity = identity_of_composited_node(identity, *effect);
                    let (reads_below, spreads) = effect_reads(*effect);
                    self.group_lookup[child.0] = GroupLookup {
                        address,
                        identity,
                        reads_below,
                        spreads,
                        ..Default::default()
                    };
                    self.index_children(child, ordinals, effect_reads);
                    continue;
                }
                CompositingNode::Painted(_) => {
                    let ordinal = ordinals.entry(identity).or_default();
                    let identity = LayerIdentity::Painted {
                        placement: identity,
                        ordinal: *ordinal,
                    };
                    *ordinal += 1;
                    identity
                }
                CompositingNode::Foreign(layer) => LayerIdentity::Media {
                    content: layer.content,
                    ordinal: layer.ordinal,
                },
            };
            self.leaves.push(LeafLookup { address, identity });
        }
        self.group_lookup[group.0].end_layer = self.leaves.len();
    }

    pub fn children(&self, parent: Option<GroupIndex>) -> impl Iterator<Item = CompositeChild> + '_ {
        let parent = parent.unwrap_or_default();
        let mut next_leaf = self.group_lookup[parent.0].first_layer;
        self.tree[parent.0].0.iter().map(move |node| match node {
            CompositingNode::EffectGroup { children, .. } => {
                next_leaf = self.group_lookup[children.0].end_layer;
                CompositeChild::Group(*children)
            }
            CompositingNode::Painted(_) | CompositingNode::Foreign(_) => {
                let index = LayerIndex(next_leaf);
                next_leaf += 1;
                CompositeChild::Layer(index)
            }
        })
    }

    pub fn group(&self, index: GroupIndex) -> EffectGroup<'_> {
        let info = &self.group_lookup[index.0];
        let address = info.address;
        let CompositingNode::EffectGroup {
            effect,
            placement,
            reach,
            ..
        } = &self.tree[address.group.0].0[address.position]
        else {
            unreachable!("the group index refers to an effect group")
        };
        EffectGroup {
            effect: *effect,
            placement,
            reach: *reach,
            parent: (address.group.0 != 0).then_some(address.group),
            group_index: index,
            identity: info.identity,
            first_layer: LayerIndex(info.first_layer),
            reads_what_is_composited_below_it: info.reads_below,
            filter_spreads_what_it_composites: info.spreads,
        }
    }

    pub fn groups(&self) -> impl ExactSizeIterator<Item = EffectGroup<'_>> + DoubleEndedIterator + '_ {
        (1..self.tree.len()).map(|index| self.group(GroupIndex(index)))
    }

    pub fn layer(&self, index: LayerIndex) -> Layer<'_> {
        let LeafLookup { address, identity } = self.leaves[index.0];
        let node = &self.tree[address.group.0].0[address.position];
        let (reach, content, record_spans) = match node {
            CompositingNode::Painted(layer) => (layer.reach, LayerContent::Painted, layer.runs.as_slice()),
            CompositingNode::Foreign(layer) => {
                let record_span = layer.record_span;
                let content = if layer.content.is_shown_from_surface_of_its_layer() {
                    LayerContent::OwnSurface { record_span }
                } else {
                    LayerContent::Media { record_span }
                };
                (layer.reach, content, std::slice::from_ref(&layer.record_span))
            }
            CompositingNode::EffectGroup { .. } => unreachable!("a leaf index refers to a layer"),
        };
        Layer {
            placement: node.placement(),
            identity,
            group: (address.group.0 != 0).then_some(address.group),
            reach,
            content,
            record_spans,
        }
    }

    pub fn layers(&self) -> impl ExactSizeIterator<Item = Layer<'_>> + DoubleEndedIterator + '_ {
        (0..self.leaves.len()).map(|index| self.layer(LayerIndex(index)))
    }

    /// The stack as frames that raster its spaces at `factor` raster pixels per device pixel of the plan draw it, where
    /// `factor` is a power of two, which keeps whole pixels whole. Its rects in raster coordinates are `factor` times
    /// larger. Run ownership and layer identities are independent of raster scale.
    pub fn at_raster_scale(&self, factor: i32) -> LayerStack {
        debug_assert!(factor >= 1 && (factor as u32).is_power_of_two());
        if factor == 1 {
            return self.clone();
        }
        let scaled = |rect: IntRect| rect_at_raster_scale(rect, factor);
        let scaled_reach = |reach: Reach<IntRect>| match reach {
            Reach::Within(rect) => Reach::Within(scaled(rect)),
            reach => reach,
        };
        let mut stack = self.clone();
        stack.raster_scale = self.raster_scale.saturating_mul(factor);
        for space in &mut stack.spaces {
            space.extent = scaled(space.extent);
            if let RasterSpaceAnchorKind::AnimatedTransform { raster_scale } = &mut space.anchor_kind {
                *raster_scale *= factor as f32;
            }
        }
        let scale_clips = |placement: &mut LayerPlacement| {
            if placement.composite_clips.is_empty() {
                return;
            }
            for clip in Arc::make_mut(&mut placement.composite_clips) {
                clip.rect = scaled(clip.rect);
                clip.corner_radii = corner_radii_at_raster_scale(clip.corner_radii, factor);
                clip.path = clip.path.as_ref().map(|path| path.scaled(factor as f32));
            }
        };
        for node in stack.tree.iter_mut().flat_map(|group| &mut group.0) {
            let placement = match node {
                CompositingNode::Painted(layer) => {
                    layer.reach = scaled(layer.reach);
                    &mut layer.placement
                }
                CompositingNode::Foreign(layer) => {
                    layer.reach = scaled(layer.reach);
                    &mut layer.placement
                }
                CompositingNode::EffectGroup { reach, placement, .. } => {
                    *reach = scaled_reach(*reach);
                    placement
                }
            };
            scale_clips(placement);
        }
        for swept_reach in stack.swept_reach_in_parent_space_by_space_index.iter_mut().flatten() {
            *swept_reach = scaled(*swept_reach);
        }
        for animated_content in stack.reach_of_animated_content.iter_mut().flatten() {
            animated_content.reach = scaled(animated_content.reach);
        }
        stack
    }

    pub fn replays_whole_list(&self) -> bool {
        self.why_list_is_one_layer.is_some()
    }

    /// Whether every tile replays the whole list: a stack of one layer whose tree sorts planes by depth cannot tell
    /// which records show in a tile.
    pub fn one_layer_list_cannot_tell_which_records_show_in_tile(&self) -> bool {
        self.replays_whole_list() && self.layering_obstacles.sorts_planes_by_depth
    }

    /// Whether tiles of the space hold content that moves within it as nodes that move on their own, or that the
    /// compositor scrolls without the space following them, do, so that the tiles read where those nodes are. Those of
    /// a space that holds none read no value the compositor animates either.
    pub fn space_holds_content_that_moves_within_it(&self, raster_space_index: RasterSpaceIndex) -> bool {
        self.replays_whole_list()
            || self
                .tiles_hold_content_moving_within_space_by_space_index
                .get(raster_space_index.0)
                .copied()
                .unwrap_or(true)
    }

    pub fn space_of_layer(&self, layer_index: LayerIndex) -> RasterSpaceIndex {
        self.layer(layer_index).placement.raster_space_index
    }

    /// What a raster of several tiles of the space at once stays within: the extent of the viewport's space, which no
    /// frame drawn with the stack shows past, and nothing for the other spaces.
    pub fn rect_rasters_of_space_stay_within(&self, raster_space_index: RasterSpaceIndex) -> Option<IntRect> {
        (raster_space_index == RasterSpaceIndex::VIEWPORT).then(|| self.spaces[RasterSpaceIndex::VIEWPORT.0].extent)
    }

    // An offset past the coordinate limit shows nothing of the space, and is kept within the limit so that a rect of the
    // stack offset by it still fits in an `IntRect`.
    fn composite_offset_of_space(
        &self,
        raster_space_index: RasterSpaceIndex,
        scroll_offsets: &[FloatPoint],
    ) -> IntPoint {
        let (x, y) = space_and_ancestors_below_viewport(&self.spaces, raster_space_index).fold(
            (0i64, 0i64),
            |(x_so_far, y_so_far), space_or_ancestor_index| {
                let space_or_ancestor = &self.spaces[space_or_ancestor_index.0];
                let anchor_translation = space_or_ancestor.anchor_translation_on_whole_device_pixels(
                    device_offset_for_index(scroll_offsets, space_or_ancestor.anchor),
                );
                let raster_scale = i64::from(self.raster_scale);
                (
                    x_so_far + i64::from(anchor_translation.x) * raster_scale,
                    y_so_far + i64::from(anchor_translation.y) * raster_scale,
                )
            },
        );
        IntPoint {
            x: within_coordinate_limit(x) as i32,
            y: within_coordinate_limit(y) as i32,
        }
    }

    /// Per raster space, by its index, where the frame composites its rasters, or for a space whose anchor the
    /// compositor animates, those of the space it is in.
    pub fn composite_offsets(&self, scroll_offsets: &[FloatPoint]) -> Vec<IntPoint> {
        (0..self.spaces.len())
            .map(|space_index| self.composite_offset_of_space(RasterSpaceIndex(space_index), scroll_offsets))
            .collect()
    }

    /// Whether content whose pixels an animation that `animation_is_running` takes changes can show within `rect` of
    /// the viewport, where the frame composites each space at its offset of `composite_offsets`. A stack that cannot
    /// tell where animated content shows answers yes.
    pub fn running_animations_can_show_within(
        &self,
        animation_is_running: impl Fn(u32) -> bool,
        composite_offsets: &[IntPoint],
        rect: IntRect,
    ) -> bool {
        let Some(reach_of_animated_content) = &self.reach_of_animated_content else {
            return true;
        };
        reach_of_animated_content
            .iter()
            .filter(|animated_content| animation_is_running(animated_content.animation_index))
            .any(|animated_content| {
                let offset = composite_offsets[animated_content.raster_space_index.0];
                !animated_content
                    .reach
                    .translated(offset.x, offset.y)
                    .intersected(rect)
                    .is_empty()
            })
    }

    /// Per raster space, by its index, how the frame composites its rasters: at `composite_offsets`, or for a space
    /// whose anchor the compositor animates, through the matrix `draw_matrix_in_frame` gives its anchor in the frame.
    pub fn spaces_to_frame(
        &self,
        composite_offsets: &[IntPoint],
        draw_matrix_in_frame: impl Fn(SpatialNodeIndex) -> FloatMatrix4x4,
    ) -> Vec<SpaceToFrame> {
        self.spaces
            .iter()
            .zip(composite_offsets)
            .map(|(space, &composite_offset)| match space.anchor_kind {
                RasterSpaceAnchorKind::AnimatedTransform { raster_scale } => {
                    let anchor_to_frame = draw_matrix_in_frame(space.anchor);
                    if !anchor_to_frame.is_2d_affine() {
                        return SpaceToFrame::Offset(composite_offset);
                    }
                    let raster_to_anchor = 1.0 / raster_scale;
                    SpaceToFrame::Transform(
                        anchor_to_frame
                            .extract_2d_affine()
                            .scaled(raster_to_anchor, raster_to_anchor),
                    )
                }
                _ => SpaceToFrame::Offset(composite_offset),
            })
            .collect()
    }

    /// The clip a layer's raster is composited within, in the viewport, or none for no clip.
    pub fn composite_clip_of_layer_in_viewport(
        &self,
        layer_index: LayerIndex,
        composite_offsets: &[IntPoint],
    ) -> Option<IntRect> {
        self.composite_clip_of_node_in_viewport(self.layer(layer_index).placement, composite_offsets)
    }

    /// The clip the rasters of a node are composited within, in the viewport, or none for no clip.
    pub fn composite_clip_of_node_in_viewport(
        &self,
        placement: &LayerPlacement,
        composite_offsets: &[IntPoint],
    ) -> Option<IntRect> {
        placement
            .composite_clips
            .iter()
            .fold(None, |intersection_so_far, clip| {
                let clip_rect_in_viewport = clip.rect.translated(
                    composite_offsets[clip.raster_space_index.0].x,
                    composite_offsets[clip.raster_space_index.0].y,
                );
                Some(
                    intersection_so_far.map_or(clip_rect_in_viewport, |intersection_so_far: IntRect| {
                        intersection_so_far.intersected(clip_rect_in_viewport)
                    }),
                )
            })
    }

    /// The paths of the composite clips of a node, in the viewport, which the clip of
    /// `composite_clip_of_node_in_viewport` bounds.
    pub fn paths_of_composite_clips_of_node_in_viewport(
        &self,
        placement: &LayerPlacement,
        composite_offsets: &[IntPoint],
    ) -> Vec<CompositeClipPath> {
        placement
            .composite_clips
            .iter()
            .filter_map(|clip| {
                let offset = composite_offsets[clip.raster_space_index.0];
                Some(clip.path.as_ref()?.translated(offset.x as f32, offset.y as f32))
            })
            .collect()
    }

    /// The rounded composite clips of a node, in the viewport, which the clip of `composite_clip_of_node_in_viewport`
    /// bounds.
    pub fn rounded_composite_clips_of_node_in_viewport(
        &self,
        placement: &LayerPlacement,
        composite_offsets: &[IntPoint],
    ) -> Vec<(IntRect, CornerRadii)> {
        placement
            .composite_clips
            .iter()
            .filter(|clip| clip.is_rounded())
            .map(|clip| {
                let offset = composite_offsets[clip.raster_space_index.0];
                (clip.rect.translated(offset.x, offset.y), clip.corner_radii)
            })
            .collect()
    }

    pub fn groups_around_layer(&self, layer: LayerIndex) -> impl Iterator<Item = GroupIndex> + '_ {
        std::iter::successors(self.layer(layer).group, |&index| self.group(index).parent)
    }

    pub fn layer_is_inside_composited_effects(&self, layer: LayerIndex) -> bool {
        self.layer(layer).group.is_some()
    }

    pub fn effect_of_layer(&self, layer: LayerIndex) -> Option<EffectNodeIndex> {
        self.layer(layer).group.map(|index| self.group(index).effect)
    }

    pub fn summed_read_reach_of_composited_filters_by_layer(
        &self,
        mut read: impl FnMut(GroupIndex, EffectNodeIndex) -> i32,
    ) -> Vec<i32> {
        let mut sums = vec![0i32; self.tree.len()];
        let limit = LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS.saturating_mul(self.raster_scale);
        for group in self.groups() {
            sums[group.group_index.0] = sums[group.parent.unwrap_or_default().0]
                .saturating_add(read(group.group_index, group.effect))
                .min(limit);
        }
        self.leaves.iter().map(|leaf| sums[leaf.address.group.0]).collect()
    }

    // A layer of a space whose anchor the compositor animates is taken to be anywhere the animation can take it, so
    // that which media the window server shows stays put from one sample to the next.
    fn reach_of_layer_in_viewport(&self, layer_index: LayerIndex, composite_offsets: &[IntPoint]) -> IntRect {
        let node = &self.layer(layer_index).placement;
        let swept_reach_of_animated_space = self
            .swept_reach_in_parent_space_by_space_index
            .get(node.raster_space_index.0)
            .copied()
            .flatten();
        let mut raster_space_index_of_reach = node.raster_space_index;
        let reach_in_raster_space = match self.groups_around_layer(layer_index).last() {
            _ if let Some(swept_reach) = swept_reach_of_animated_space => {
                raster_space_index_of_reach = self.spaces[node.raster_space_index.0].parent_index;
                swept_reach
            }
            Some(outermost_group) => {
                let group = &self.group(outermost_group);
                raster_space_index_of_reach = group.placement.raster_space_index;
                match group.reach {
                    Reach::Nothing => return IntRect::default(),
                    Reach::Within(draw_and_read_reach_of_outermost_composited_effect) => {
                        draw_and_read_reach_of_outermost_composited_effect
                    }
                    Reach::Anywhere => return self.spaces[RasterSpaceIndex::VIEWPORT.0].extent,
                }
            }
            None => self.layer(layer_index).reach,
        };
        let composite_offset = composite_offsets[raster_space_index_of_reach.0];
        let reach_in_viewport = reach_in_raster_space.translated(composite_offset.x, composite_offset.y);
        match self.composite_clip_of_layer_in_viewport(layer_index, composite_offsets) {
            Some(clip) => reach_in_viewport.intersected(clip),
            None => reach_in_viewport,
        }
    }

    /// The outermost enclosing group whose
    /// effect the window server cannot composite by itself, where the compositor can precomposite that effect.
    fn precomposited_group_around_layer(
        &self,
        layer_index: LayerIndex,
        window_server: &WhatWindowServerShowsOfFrame<'_>,
    ) -> Option<GroupIndex> {
        let outermost_group = self
            .groups_around_layer(layer_index)
            .filter(|&group_index| !(window_server.can_composite_effect_of_node)(group_index))
            .last()?;
        (window_server.can_precomposite_effect_of_node)(outermost_group).then_some(outermost_group)
    }

    fn nested_context_reaches_farther_than_own_surface_holds(&self, layer_index: LayerIndex) -> bool {
        let layer = self.layer(layer_index);
        if !matches!(
            layer.identity,
            LayerIdentity::Media {
                content: LiveContent::CompositedContext(_),
                ..
            }
        ) {
            return false;
        }
        let viewport_rect = self.spaces[RasterSpaceIndex::VIEWPORT.0].extent;
        let reaches_farther_than_surface_holds = |reach: i32, viewport: i32| {
            i64::from(reach)
                > i64::from(MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS) * i64::from(viewport)
        };
        reaches_farther_than_surface_holds(layer.reach.width, viewport_rect.width)
            || reaches_farther_than_surface_holds(layer.reach.height, viewport_rect.height)
    }

    /// Why the frame holds the layer whatever it does with the layers around it, as the window server cannot show the
    /// layer by itself, and the compositor precomposites no effect around it. None for a layer the window server can
    /// show, by itself or inside a precomposited effect.
    fn why_frame_must_hold_layer(
        &self,
        layer_index: LayerIndex,
        window_server: &WhatWindowServerShowsOfFrame<'_>,
    ) -> Option<WhyFrameHoldsLayer> {
        if self
            .precomposited_group_around_layer(layer_index, window_server)
            .is_some()
        {
            return None;
        }
        let window_server_composites_effects_around_layer = self
            .groups_around_layer(layer_index)
            .all(|group_index| (window_server.can_composite_effect_of_node)(group_index));
        let is_composited_within_a_path = self
            .layer(layer_index)
            .placement
            .composite_clips
            .iter()
            .any(|clip| clip.path.is_some());
        let why_window_server_cannot_show_content = match self.layer(layer_index).content {
            // The window server shows a caret, a scroll bar or a nested context from a surface of its own as it shows
            // a tile, and it clips tiles to rects only.
            LayerContent::Painted | LayerContent::OwnSurface { .. } if is_composited_within_a_path => {
                Some(WhyFrameHoldsLayer::CompositedWithinAPath)
            }
            LayerContent::OwnSurface { .. }
                if self.nested_context_reaches_farther_than_own_surface_holds(layer_index) =>
            {
                Some(WhyFrameHoldsLayer::ReachesFartherThanASurfaceOfItsOwnHolds)
            }
            LayerContent::Painted | LayerContent::OwnSurface { .. } => None,
            // The window server places a canvas or a video within the clips of the tree by itself.
            LayerContent::Media { .. } => (!(window_server.can_show_media_of_layer)(layer_index))
                .then_some(WhyFrameHoldsLayer::WindowServerCannotShowItsContent),
        };
        if window_server_composites_effects_around_layer {
            why_window_server_cannot_show_content
        } else {
            Some(WhyFrameHoldsLayer::InsideAnEffectTheCompositorComposites)
        }
    }

    /// Why the frame holds a layer that `layers_the_window_server_shows` does not have the window server show.
    pub fn why_frame_holds_layer(
        &self,
        layer_index: LayerIndex,
        window_server: &WhatWindowServerShowsOfFrame<'_>,
    ) -> WhyFrameHoldsLayer {
        if self.replays_whole_list() {
            return WhyFrameHoldsLayer::ListIsOneLayer;
        }
        self.why_frame_must_hold_layer(layer_index, window_server)
            .unwrap_or(WhyFrameHoldsLayer::UnderALayerTheFrameHolds)
    }

    /// How each layer reaches the screen: held by the frame, shown by the window server by itself, or inside an effect
    /// the compositor precomposites for the window server.
    pub fn presentation_of_layers(
        &self,
        composite_offsets: &[IntPoint],
        window_server: &WhatWindowServerShowsOfFrame<'_>,
    ) -> Vec<LayerPresentation> {
        let shown_by_window_server = self.layers_the_window_server_shows(composite_offsets, window_server);
        (0..self.leaves.len())
            .map(LayerIndex)
            .map(|layer_index| {
                if !shown_by_window_server[layer_index.0] {
                    return LayerPresentation::HeldByFrame;
                }
                match self.precomposited_group_around_layer(layer_index, window_server) {
                    Some(group_index) => LayerPresentation::InPrecompositedEffect(group_index),
                    None => LayerPresentation::ShownByWindowServer,
                }
            })
            .collect()
    }

    /// Which layers the window server shows, by themselves or inside a precomposited effect, rather than the frame
    /// holding them, of the base layer and those above it that can hold content. A window server that shows no tiles
    /// shows none. The frame holds every layer up to the topmost one it must hold of those that can show in the
    /// viewport: one inside an effect the compositor composites and cannot precomposite, a canvas or video the window
    /// server cannot show by itself, as `window_server` says, or a nested context that reaches farther than a surface
    /// of its layer's own holds. An effect is composited around all it holds by the frame or by the window server, so
    /// the frame holds every layer inside an effect it holds a layer inside. Below the topmost layer the frame holds,
    /// the window server still shows a canvas or video it can show, that is inside no composited effect, where no
    /// layer above it that the frame holds can show over it.
    ///
    /// Above the topmost layer the frame must hold, the window server shows every layer but those the frame must hold,
    /// which show nowhere in the viewport: the frame holds them and draws nothing of them, so that the window server is
    /// given no layer it cannot show. It shows the base layer too where the frame must hold no layer that can show in
    /// the viewport, so that the frame draws nothing.
    fn layers_the_window_server_shows(
        &self,
        composite_offsets: &[IntPoint],
        window_server: &WhatWindowServerShowsOfFrame<'_>,
    ) -> Vec<bool> {
        let mut shown_by_window_server = vec![false; self.leaves.len()];
        if self.replays_whole_list() || !window_server.compositing.shows_tiles_of_painted_layers {
            return shown_by_window_server;
        }
        let is_media = |layer: LayerIndex| matches!(self.layer(layer).content, LayerContent::Media { .. });
        let layers_above_base: Vec<LayerIndex> = (self.base_layer.0 + 1..self.leaves.len()).map(LayerIndex).collect();
        let frame_must_hold = |layer: LayerIndex| self.why_frame_must_hold_layer(layer, window_server).is_some();
        // A layer that shows nowhere in the viewport keeps no other layer in the frame, whoever is to show it.
        let viewport_rect = self.spaces[RasterSpaceIndex::VIEWPORT.0].extent;
        let can_show_in_viewport = |layer: LayerIndex| {
            !self
                .reach_of_layer_in_viewport(layer, composite_offsets)
                .intersected(viewport_rect)
                .is_empty()
        };
        let mut position_of_topmost_layer_frame_must_hold = layers_above_base
            .iter()
            .rposition(|&layer| frame_must_hold(layer) && can_show_in_viewport(layer));
        // All leaves of an effect group are contiguous in paint order.
        if let Some(position_of_topmost_layer) = &mut position_of_topmost_layer_frame_must_hold {
            for position in *position_of_topmost_layer + 1..layers_above_base.len() {
                let topmost_layer_frame_holds = layers_above_base[*position_of_topmost_layer];
                let is_inside_effect_frame_holds_layer_inside = self
                    .groups_around_layer(layers_above_base[position])
                    .any(|group_index| self.group(group_index).first_layer <= topmost_layer_frame_holds);
                if is_inside_effect_frame_holds_layer_inside {
                    *position_of_topmost_layer = position;
                }
            }
        }
        let count_up_to_topmost_layer_frame_must_hold =
            position_of_topmost_layer_frame_must_hold.map_or(0, |position| position + 1);
        for &layer in &layers_above_base[count_up_to_topmost_layer_frame_must_hold..] {
            shown_by_window_server[layer.0] = !frame_must_hold(layer);
        }
        let mut reach_in_viewport_of_held_layers_above = IntRect::default();
        for &layer in layers_above_base[..count_up_to_topmost_layer_frame_must_hold]
            .iter()
            .rev()
        {
            let reach_in_viewport = self.reach_of_layer_in_viewport(layer, composite_offsets);
            if is_media(layer)
                && !frame_must_hold(layer)
                && !self.layer_is_inside_composited_effects(layer)
                && reach_in_viewport_of_held_layers_above
                    .intersected(reach_in_viewport)
                    .is_empty()
            {
                shown_by_window_server[layer.0] = true;
                continue;
            }
            reach_in_viewport_of_held_layers_above = reach_in_viewport_of_held_layers_above.united(reach_in_viewport);
        }
        shown_by_window_server[self.base_layer.0] = position_of_topmost_layer_frame_must_hold.is_none();
        shown_by_window_server
    }

    /// Works out where the most capable window server, one that shows tiles and filters what is below layers, can
    /// show the content of each canvas and video layer under `scroll_offsets`, and how each layer reaches the screen
    /// where it can show every canvas and video it has a placement for. A dump tells this whichever window server
    /// shows the page, if any does, so that it reads the same on every platform.
    pub fn window_server_presentation_of_media(
        &self,
        list: &DisplayListStorage,
        tree: &VisualContextTree,
        scroll_offsets: &[FloatPoint],
        viewport_rect: IntRect,
    ) -> WindowServerPresentationOfMedia {
        let window_server_compositing = WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: true,
            filters_what_is_below_layers: true,
        };
        let world_of_frame = WorldTransformsWorkedOutAsRead::new(
            tree,
            scroll_offsets,
            Some(FloatMatrix4x4::identity()),
            None,
            EntriesWorkedOutAsRead::default(),
        );
        let placements = self.window_server_placements_of_media(list, tree, &world_of_frame, viewport_rect);
        let placements_of_effects =
            self.window_server_placements_of_composited_effects(tree, &world_of_frame, window_server_compositing);
        let composite_offsets = self.composite_offsets(scroll_offsets);
        let mut presentation = WindowServerPresentationOfMedia {
            placements,
            placements_of_effects,
            presentation_by_layer_index: Vec::new(),
            window_server_compositing,
        };
        presentation.presentation_by_layer_index =
            presentation.with_what_window_server_shows_of_frame(|window_server| {
                self.presentation_of_layers(&composite_offsets, window_server)
            });
        presentation
    }

    /// Works out how the window server could composite each composited effect of the stack under the frame's values,
    /// with the world transforms of the tree in the frame.
    pub fn window_server_placements_of_composited_effects(
        &self,
        tree: &VisualContextTree,
        world_of_frame: &WorldTransformsWorkedOutAsRead<'_>,
        window_server_compositing: WindowServerCompositing,
    ) -> WindowServerPlacementsOfEffects {
        if self.tree.len() == 1 {
            return WindowServerPlacementsOfEffects::default();
        }
        let mut placement_by_node_index = vec![None; self.tree.len()];
        let mut can_precomposite_effect_by_node_index = vec![false; self.tree.len()];
        for composited in self.groups() {
            let effect = composited.effect;
            let effect_isolates_what_is_inside_it = tree.effect_pushes_layer_at_replay(effect);
            can_precomposite_effect_by_node_index[composited.group_index.0] =
                effect_isolates_what_is_inside_it && !composited.reads_what_is_composited_below_it;
            // Each composited effect is entered within the clips between its output clip and that of the nearest
            // composited effect around it.
            let effect_around = composited
                .parent
                .map_or(EffectNodeIndex::NONE, |parent| self.group(parent).effect);
            let clip_entered_outside_effect = tree.effect_output_clip(effect_around);
            let placement = window_server_placement_of_effect(
                tree,
                world_of_frame,
                effect,
                clip_entered_outside_effect,
                window_server_compositing.filters_what_is_below_layers,
            );
            placement_by_node_index[composited.group_index.0] = Some(placement);
        }
        WindowServerPlacementsOfEffects {
            placement_by_node_index,
            can_precomposite_effect_by_node_index,
        }
    }

    /// Works out where the window server could show each canvas and video of the stack under the frame's values, with
    /// the world transforms of the tree in the frame.
    pub fn window_server_placements_of_media(
        &self,
        list: &DisplayListStorage,
        tree: &VisualContextTree,
        world_of_frame: &WorldTransformsWorkedOutAsRead<'_>,
        viewport_rect: IntRect,
    ) -> WindowServerPlacementsOfMedia {
        let window_server_may_show_content = |content: &LiveContent| !content.is_shown_from_surface_of_its_layer();
        let has_media_the_window_server_may_show = self.layers().any(|layer| {
            matches!(&layer.identity, LayerIdentity::Media { content, .. } if window_server_may_show_content(content))
        });
        if !has_media_the_window_server_may_show {
            return WindowServerPlacementsOfMedia::default();
        }
        let placement_by_layer_index = self
            .layers()
            .map(|layer| {
                let (LayerContent::Media { record_span }, LayerIdentity::Media { content, .. }) =
                    (&layer.content, &layer.identity)
                else {
                    return None;
                };
                if !window_server_may_show_content(content) {
                    return None;
                }
                let media_record_position = record_span.begin;
                let chunk = list.chunk(media_record_position.chunk_index);
                let run_holding_media =
                    &chunk.runs()[chunk.index_of_first_run_ending_after(media_record_position.offset)];
                let (header, payload) = list.record_at(media_record_position);
                Some(crate::display_list::window_server_placement::window_server_placement(
                    tree,
                    world_of_frame,
                    viewport_rect,
                    run_holding_media,
                    &header,
                    payload,
                ))
            })
            .collect();
        WindowServerPlacementsOfMedia {
            placement_by_layer_index,
        }
    }

    fn name_of_space(&self, raster_space_index: RasterSpaceIndex, node_namer: &dyn VisualContextNodeNamer) -> String {
        let raster_space = &self.spaces[raster_space_index.0];
        let anchor_kind_name = match raster_space.anchor_kind {
            RasterSpaceAnchorKind::Viewport => return "viewport".into(),
            RasterSpaceAnchorKind::ViewportScroller => return "document".into(),
            RasterSpaceAnchorKind::Scroller => "scroller",
            RasterSpaceAnchorKind::StickyBox { .. } => "sticky",
            RasterSpaceAnchorKind::AnimatedTransform { .. } => "animated",
        };
        format!(
            "{anchor_kind_name}@{} in {}",
            node_namer.name_of_spatial_node(raster_space.anchor),
            self.name_of_space(raster_space.parent_index, node_namer)
        )
    }

    fn names_of_effects(&self, group: Option<GroupIndex>, namer: &dyn VisualContextNodeNamer) -> String {
        std::iter::successors(group, |&index| self.group(index).parent)
            .map(|index| format!(" inside {}", namer.name_of_effect_node(self.group(index).effect)))
            .collect()
    }

    /// What the dump calls a layer: its index, what it holds, the space it is rastered in and the effects the
    /// compositor composites it inside, and what it sits above.
    pub fn name_of_layer(&self, layer_index: LayerIndex, node_namer: &dyn VisualContextNodeNamer) -> String {
        if self.why_list_is_one_layer.is_some() {
            return "[L0] single layer replaying the whole list".into();
        }
        let raster_space = self.name_of_raster_space_of_layer(layer_index, node_namer);
        let (content, placement_in_space) = self.content_and_placement_in_space_of_layer(layer_index, node_namer);
        format!(
            "[L{}] {content} space={raster_space}{placement_in_space}",
            layer_index.0
        )
    }

    /// The name of the layer without its index and the space it is rastered in.
    pub fn name_of_layer_without_index_and_raster_space(
        &self,
        layer_index: LayerIndex,
        node_namer: &dyn VisualContextNodeNamer,
    ) -> String {
        if self.why_list_is_one_layer.is_some() {
            return "single layer replaying the whole list".into();
        }
        let (content, placement_in_space) = self.content_and_placement_in_space_of_layer(layer_index, node_namer);
        content + &placement_in_space
    }

    pub fn name_of_raster_space_of_layer(
        &self,
        layer_index: LayerIndex,
        node_namer: &dyn VisualContextNodeNamer,
    ) -> String {
        self.name_of_space(self.space_of_layer(layer_index), node_namer)
    }

    fn content_and_placement_in_space_of_layer(
        &self,
        layer_index: LayerIndex,
        node_namer: &dyn VisualContextNodeNamer,
    ) -> (String, String) {
        let layer = &self.layer(layer_index);
        let mut placement_in_space = self.names_of_effects(layer.group, node_namer);
        match &layer.identity {
            LayerIdentity::Painted { .. } => {
                let content = if layer_index == self.base_layer {
                    "base"
                } else {
                    "painted"
                };
                (content.into(), placement_in_space)
            }
            LayerIdentity::Media { content, ordinal } => {
                let reach = layer.reach;
                placement_in_space.push_str(&format!(
                    " region=[{},{} {}x{}]",
                    reach.x, reach.y, reach.width, reach.height
                ));
                (format!("{} #{ordinal}", media_name(*content)), placement_in_space)
            }
        }
    }
}

/// What of a tree and its list keeps the tiles of its layers from replaying only the records that reach them, or keeps
/// the list from being layered, at some sample of the animations of the tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayeringObstacles {
    pub sorts_planes_by_depth: bool,
}

impl LayeringObstacles {
    pub fn of(tree: &VisualContextTree) -> Self {
        Self {
            sorts_planes_by_depth: tree.may_sort_planes_by_depth(),
        }
    }
}
