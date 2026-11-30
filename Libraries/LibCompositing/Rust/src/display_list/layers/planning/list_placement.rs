/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where placing a list puts each of its parts, and why it gives a part no layer of its own.

use crate::display_list::commands::{EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::layers::{WhyCompositorCannotCompositeEffect, media_name};
use crate::display_list::placement::{CompositeClip, RasterSpaceIndex, RunGroupIndex};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{ListSpan, RunIndexInList};
use crate::display_list::summary::LiveContent;
use libgfx_rust::IntRect;

/// A node whose values the compositor animates: a spatial node it transforms, or an effect node whose opacity or
/// filter it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimatedNode {
    Transform(SpatialNodeIndex),
    Effect(EffectNodeIndex),
}

/// Why what the compositor animates stays in the tiles of the layers around it, which it keys anew as it changes,
/// rather than getting layers of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyAnimationHasNoLayer {
    InsideAnEffectTheCompositorCannotComposite(WhyCompositorCannotCompositeEffect),
    ItsFilterSpreadsWhatItFilters,
    ItHoldsAnEffectThatReadsWhatIsBelowIt,
    ItHoldsRecordsThatBlendWithWhatIsBelowThem,
    ALaterEffectReadsItAsBackdrop,
    SortedByDepthInA3DSortingContext,
    NothingBoundsWhereItMoves,
    ItCanShowOverAnEarlierCanvasOrVideo,
    MoreAnimationsThanLayersFor,
}

impl std::fmt::Display for WhyAnimationHasNoLayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why) => {
                return write!(formatter, "inside a {why}");
            }
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters => "its filter spreads what it filters",
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt => {
                "it holds an effect that reads what is below it"
            }
            WhyAnimationHasNoLayer::ItHoldsRecordsThatBlendWithWhatIsBelowThem => {
                "it holds records that blend with what is below them"
            }
            WhyAnimationHasNoLayer::ALaterEffectReadsItAsBackdrop => "a later effect reads it as backdrop",
            WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext => "sorted by depth in a 3D sorting context",
            WhyAnimationHasNoLayer::NothingBoundsWhereItMoves => "nothing bounds where it moves",
            WhyAnimationHasNoLayer::ItCanShowOverAnEarlierCanvasOrVideo => {
                "it can show over an earlier canvas or video"
            }
            WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor => "past the most animations that get layers",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyMediaHasNoLayer {
    DrawnInsideAnotherCommand,
    UnderTransformThatIsNot2DAffine,
    DrawsNothingVisible,
    MoreMediaThanLayersFor,
    SortedByDepthInA3DSortingContext,
    InsideAnEffectTheCompositorCannotComposite(WhyCompositorCannotCompositeEffect),
    InsideAnEffectThatPushesALayerAtReplay,
    MovesWithinItsSpace,
}

impl std::fmt::Display for WhyMediaHasNoLayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyMediaHasNoLayer::DrawnInsideAnotherCommand => "drawn inside another command",
            WhyMediaHasNoLayer::UnderTransformThatIsNot2DAffine => "under a transform that is not 2D affine",
            WhyMediaHasNoLayer::DrawsNothingVisible => "draws nothing visible",
            WhyMediaHasNoLayer::MoreMediaThanLayersFor => "past the most media that get layers",
            WhyMediaHasNoLayer::SortedByDepthInA3DSortingContext => "sorted by depth in a 3D sorting context",
            WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why) => {
                return write!(formatter, "inside a {why}");
            }
            WhyMediaHasNoLayer::InsideAnEffectThatPushesALayerAtReplay => {
                "inside an effect that pushes a layer at replay"
            }
            WhyMediaHasNoLayer::MovesWithinItsSpace => "moves within its space",
        })
    }
}

/// Why the compositor composites the layers of an effect's content inside the effect, as a replay of the list
/// composites the effect, rather than tiles holding the effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyEffectIsComposited {
    ItReadsWhatItsOwnLayerDoesNotHold,
    ItsBackdropFilterReadsPastTheEdgeOfTheFrame,
    ItHoldsAnEffectTheCompositorComposites,
    ItHoldsMedia(LiveContent),
    TheCompositorAnimatesIt,
    ItAppliesOverATransformTheCompositorAnimates,
    ItHoldsContentOfSeveralSpaces,
}

impl std::fmt::Display for WhyEffectIsComposited {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold => "it reads what its own layer does not hold",
            WhyEffectIsComposited::ItsBackdropFilterReadsPastTheEdgeOfTheFrame => {
                "its backdrop filter reads past the edge of the frame"
            }
            WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites => {
                "it holds an effect the compositor composites"
            }
            WhyEffectIsComposited::ItHoldsMedia(content) => {
                return write!(formatter, "it holds a {} with a layer of its own", media_name(*content));
            }
            WhyEffectIsComposited::TheCompositorAnimatesIt => "the compositor animates it",
            WhyEffectIsComposited::ItAppliesOverATransformTheCompositorAnimates => {
                "it applies over a transform the compositor animates"
            }
            WhyEffectIsComposited::ItHoldsContentOfSeveralSpaces => "it holds content of several spaces",
        })
    }
}

/// A group of runs, which is placed whole, with where it is placed.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedRunGroup {
    pub raster_space_index: RasterSpaceIndex,
    /// At most one per space, ordered by space.
    pub composite_clips: Vec<CompositeClip>,
    /// Where it can show in the space's raster coordinates, under the values the frame shows, except that content
    /// that moves on its own is taken to be anywhere its fixed clips let it show.
    pub reach: IntRect,
    pub moves_within_space: bool,
    /// Whether the group paints within the root group, rather than below it as the canvas background is.
    pub paints_within_root_group: bool,
    /// In the space's raster coordinates.
    pub reach_read_by_records_blending_with_root_group: Reach<IntRect>,
    /// The innermost effect around the group that holds content of several spaces, inside whose node the node of the
    /// group goes.
    pub inside_effect_holding_content_of_several_spaces: Option<EffectNodeIndex>,
}

/// The index of a placed effect in `ListPlacement::placed_effects`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlacedEffectIndex(pub usize);

/// The index of a content in `ListPlacement::placed_media`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlacedMediaIndex(pub usize);

/// A stretch of records of one run group that is placed as one: the records of the run group's runs that are inside
/// the same effects the compositor can composite, or the runs of a content that is a layer of its own, which hold it
/// alone and may span run groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedRecordStretch {
    pub record_span: ListSpan,
    /// The run group of its first run.
    pub run_group_index: RunGroupIndex,
    /// Where the records can show, in the raster coordinates of the run group's space: where the innermost placed
    /// effect around them can draw, if there is one.
    pub reach: IntRect,
    pub placed_media_index: Option<PlacedMediaIndex>,
    /// The innermost effect the compositor can composite the stretch's records inside.
    pub placed_effect_index: Option<PlacedEffectIndex>,
}

/// An effect whose content the compositor composites inside it, or may where the content does not find all it reads
/// in the layer it goes into, with where it is placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedEffect {
    pub effect: EffectNodeIndex,
    /// The placed effect around it, inside which the compositor composites it.
    pub placed_effect_around_index: Option<PlacedEffectIndex>,
    /// Where compositing the effect can draw, in the raster coordinates of the run group's space: wherever the runs
    /// under it in the run group of its first run can show, and if it moves within its space, wherever it can show.
    pub reach: IntRect,
    /// What it reads of what is composited below it there.
    pub backdrop_read_reach: Reach<IntRect>,
    /// None for an effect placed only as it reads the content of the root group, which the bands it can read are only
    /// known of as the stack is cut into them.
    pub why_composited_regardless_of_layer_content: Option<WhyEffectIsComposited>,
    /// For an effect that holds content of several spaces, the space of its node: the lowest space holding all of that
    /// content, whose raster coordinates `reach` is in. Each run group of its content goes into a node of its own
    /// space inside that node, rather than all of them into one space where most of them would move.
    pub space_of_node_holding_content_of_several_spaces: Option<RasterSpaceIndex>,
}

/// Live content that is a layer of its own, alone in its run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedMedia {
    pub content: LiveContent,
    /// How many drawings of the same content are painted before it.
    pub ordinal: u32,
    pub record_span: ListSpan,
    pub run_index: RunIndexInList,
    /// Where it can show, in the raster coordinates of the space of its run's group.
    pub reach: IntRect,
    /// Whether a record painted after it can show where it can, so that it cuts the tiles it touches. Where none can, it
    /// cuts none, and the records of its band painted after it stay in the layers below it, such as the base layer,
    /// where text takes LCD antialiasing.
    pub cuts_band: bool,
}

/// Where each part of a list is placed at the spaces a tree offers, under the values a frame shows. What it decides
/// holds for every sample of the animations of the tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListPlacement {
    pub run_groups: Vec<PlacedRunGroup>,
    pub record_stretches: Vec<PlacedRecordStretch>,
    /// In paint order.
    pub placed_media: Vec<PlacedMedia>,
    pub media_without_layers: Vec<(LiveContent, WhyMediaHasNoLayer)>,
    pub animations_without_layers: Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    /// In paint order, each after the one around it.
    pub placed_effects: Vec<PlacedEffect>,
    /// The nodes that read the backdrop of a backdrop filter or a blend mode, in paint order.
    pub backdrop_readers_in_paint_order: Vec<EffectNodeIndex>,
    pub why_compositor_cannot_composite_by_effect_index: Vec<Option<WhyCompositorCannotCompositeEffect>>,
}
