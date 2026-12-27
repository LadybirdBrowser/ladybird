/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the main thread keeps alongside a visual context tree while it builds and updates it: the
//! document's state, and the records the builder keeps per box.

use super::{ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex, VisualContextTree, dirty, scroll_state};
use crate::css::css_pixels::CssPixelPoint;
use crate::layout::node_data::NodeSlotId;
use crate::painting::host::FfiCompositorAnimationPublishOutcome;
use crate::painting::space::SpacesOfBox;
use crate::painting::visual_animation::VisualAnimation;

#[derive(Clone, Default)]
pub struct VisualContextState {
    pub tree: Option<std::sync::Arc<VisualContextTree>>,
    pub scroll_state: scroll_state::ScrollState,
    pub needs_to_refresh_scroll_state: bool,
    pub dirty_boxes: dirty::VisualContextDirtySet,
    pub(crate) last_compositor_scroll_inputs: Option<super::compositor_scroll_table::CompositorScrollInputs>,
    // The owners of the tree's compositor scroll rows, in row order, so refresh can find boxes that left the table.
    pub(crate) compositor_scroll_owners: Vec<NodeSlotId>,
    // The paint generation the table's snap geometry was last brought up to.
    pub(crate) compositor_snap_records_as_of: Option<crate::painting::record::change_ticks::PaintGeneration>,
    pub last_tree_inputs: Option<crate::painting::host::FfiVisualContextTreeInputs>,
    // The viewport's overflow when the tree was last updated. A sticky box finds its scrolling box by it.
    pub last_viewport_overflow: (u8, u8),
    pub quarantined_slots_are_releasable: bool,
    // The list the tree was last given, which the next pass compares its own against.
    pub published_compositor_animations: Vec<VisualAnimation>,
    // The boxes whose transform node has an offset path, which depends on the geometry of their containing block.
    pub offset_path_boxes: crate::cow_map::CowSet<NodeSlotId>,
    pub(crate) backgrounds_clipped_by_other_boxes: crate::cow_map::CowSet<NodeSlotId>,
    // Subtrees queried by effects whose positioned descendants can escape their clip.
    pub(crate) positioned_descendants: crate::cow_map::CowMap<NodeSlotId, super::box_build::PositionedDescendants>,
    // The updates that ran in flight, which the host's next update takes over.
    pub(crate) update_in_flight: Option<crate::painting::paint_passes::UpdateInFlight>,
    // What the updates did since a test began tracing them.
    pub(crate) trace: Option<super::trace::VisualContextTrace>,
}

impl VisualContextState {
    pub fn structural_epoch(&self) -> u64 {
        self.tree.as_ref().map_or(0, |tree| tree.structural_epoch)
    }

    /// Whether the last update was made with `inputs`, and no box is marked to be updated since.
    pub(crate) fn is_up_to_date_with(&self, inputs: crate::painting::host::FfiVisualContextTreeInputs) -> bool {
        self.last_tree_inputs == Some(inputs) && self.dirty_boxes.is_empty()
    }

    pub fn clear_scroll_state(&mut self) {
        self.scroll_state.clear();
        self.needs_to_refresh_scroll_state = true;
    }

    pub fn release_quarantined_slots_while_no_handle_is_retained(&mut self) {
        if !self.quarantined_slots_are_releasable {
            return;
        }
        self.quarantined_slots_are_releasable = false;
        if let Some(tree) = self.tree.as_mut() {
            std::sync::Arc::make_mut(tree).release_quarantined_slots_after_recording();
        }
    }
}

/// Gives the tree the animations the update pass published, or none, the way the main thread
/// publishes them: a list the tree already carries changes nothing, and the outcome tells what
/// changed for the counters the document keeps.
pub fn publish_compositor_animations(
    visual_context: &mut VisualContextState,
    animations: Vec<VisualAnimation>,
) -> FfiCompositorAnimationPublishOutcome {
    let Some(tree) = visual_context.tree.as_mut() else {
        return FfiCompositorAnimationPublishOutcome::default();
    };
    // A tree rebuilt under a new structural epoch dropped the animations it carried, so the ones this
    // pass produced are new to it even when the last pass produced the same.
    let published = &mut visual_context.published_compositor_animations;
    if tree.visual_animations() == animations.as_slice() {
        return FfiCompositorAnimationPublishOutcome::default();
    }
    let mut parameters_changed = published.len() != animations.len();
    let mut timing_anchors_changed = false;
    if !parameters_changed {
        for (before, after) in published.iter().zip(&animations) {
            if before.monotonic_time_at_anchor_ns != after.monotonic_time_at_anchor_ns
                || before.local_time_at_anchor_ms != after.local_time_at_anchor_ms
            {
                timing_anchors_changed = true;
            }
            if !before.has_same_animation_parameters(after) {
                parameters_changed = true;
                break;
            }
        }
    }
    *published = animations.clone();
    std::sync::Arc::make_mut(tree).set_visual_animations(animations);
    FfiCompositorAnimationPublishOutcome {
        published: true,
        parameters_changed,
        timing_anchors_changed,
    }
}

/// The box, fragment, or originating cell that limits a background image layer.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub(crate) enum BackgroundPart {
    Box,
    Fragment(usize),
    InlinePiece(u32),
    FirstLine,
    Cell(u32),
}

/// What an image layer of a box is painted in, where that is not what the box itself is painted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AttachedBackgroundContext {
    pub(crate) context: ContextRef,
    /// Where the origin of the space that the box paints in lies in the space of `context`.
    pub(crate) origin_of_box_space: CssPixelPoint,
}

pub(crate) type BackgroundContexts = Vec<((BackgroundPart, u8, u8), AttachedBackgroundContext)>;

// The nodes a box appended, by kind. Chain clips end at its own context. Descendant clips hold
// the overflow clip and the separate branches used to paint attached backgrounds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoxVisualContextNodeHandles {
    pub spatial: Vec<SpatialNodeIndex>,
    pub chain_clips: Vec<ClipNodeIndex>,
    pub descendant_clips: Vec<ClipNodeIndex>,
    pub effects: Vec<EffectNodeIndex>,
    // Sorted by part, attachment and background-clip. The nodes themselves are owned by descendant_clips.
    pub(crate) backgrounds: BackgroundContexts,
    /// The spaces around and inside the box, where its transform node has the origin of a space of its own.
    pub(crate) spaces: Option<SpacesOfBox>,
}

pub static EMPTY_BOX_VISUAL_CONTEXT_NODE_HANDLES: BoxVisualContextNodeHandles = BoxVisualContextNodeHandles {
    spatial: Vec::new(),
    chain_clips: Vec::new(),
    descendant_clips: Vec::new(),
    effects: Vec::new(),
    backgrounds: Vec::new(),
    spaces: None,
};

impl BoxVisualContextNodeHandles {
    pub(crate) fn background_context(
        &self,
        part: BackgroundPart,
        attachment: u8,
        clip_box: u8,
    ) -> Option<AttachedBackgroundContext> {
        self.backgrounds
            .binary_search_by_key(&(part, attachment, clip_box), |(key, _)| *key)
            .ok()
            .map(|index| self.backgrounds[index].1)
    }

    /// Whether the box owns no node.
    pub fn is_empty(&self) -> bool {
        self.spatial.is_empty()
            && self.chain_clips.is_empty()
            && self.descendant_clips.is_empty()
            && self.effects.is_empty()
    }

    pub fn clip_handles(&self) -> impl Iterator<Item = ClipNodeIndex> + '_ {
        self.chain_clips.iter().chain(&self.descendant_clips).copied()
    }
}

// One positioning chain; effects are shared by all three chains. The nearest scroll-like node is
// what a sticky box sticks to, resolved along the containing block chain: a fixed-position ancestor
// takes its subtree off the spatial chain of outer scrollers, but sticky boxes must still reference
// a scrollport through it for their sticky offset computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PositioningContext {
    pub spatial: SpatialNodeIndex,
    pub clip: ClipNodeIndex,
    pub nearest_scroll_like_node: SpatialNodeIndex,
    pub plane_root: SpatialNodeIndex,
    /// The box that has the origin of the space of `spatial`, or none where that is the page's or an SVG viewport's.
    pub space_owner: NodeSlotId,
}

impl PositioningContext {
    pub fn with_effect(self, effect: EffectNodeIndex) -> ContextRef {
        ContextRef {
            spatial: self.spatial,
            clip: self.clip,
            effect,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DescendantVisualContexts {
    pub effect: EffectNodeIndex,
    pub normal: PositioningContext,
    pub absolute_position: PositioningContext,
    pub fixed_position: PositioningContext,
    pub flattens_inherited_transform: bool,
    pub sorting_context_root: Option<SpatialNodeIndex>,
    pub enclosing_stacking_context: NodeSlotId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PaintableVisualContextRecord {
    pub inherited_input: DescendantVisualContexts,
    pub output_for_descendants: DescendantVisualContexts,
    pub owns_geometry_dependent_nodes: bool,
    pub subtree_may_own_geometry_dependent_nodes: bool,
    pub stacking_context: crate::painting::stacking_context::StackingContextFacts,
}

/// A box's [`PaintableVisualContextRecord`] as its row holds it.
///
/// OPTIMIZATION: Almost every box hands its descendants the contexts it inherited, which are the contexts its parent
///               hands every child. So a row shares the contexts it holds with the rows around it, rather than
///               holding two copies of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeldVisualContextRecord {
    pub inherited_input: std::sync::Arc<DescendantVisualContexts>,
    pub output_for_descendants: std::sync::Arc<DescendantVisualContexts>,
    pub owns_geometry_dependent_nodes: bool,
    pub subtree_may_own_geometry_dependent_nodes: bool,
    pub stacking_context: crate::painting::stacking_context::StackingContextFacts,
}

/// The descendant contexts the rows written last hold, the latest first, which the next rows written share where
/// theirs are the same: a walk writes a box's children right after the box.
#[derive(Clone, Default)]
pub(crate) struct SharedDescendantVisualContexts {
    recent: Vec<std::sync::Arc<DescendantVisualContexts>>,
}

impl SharedDescendantVisualContexts {
    const HELD: usize = 8;

    /// `contexts`, shared with the rows written lately that hold the same.
    pub(crate) fn share(&mut self, contexts: DescendantVisualContexts) -> std::sync::Arc<DescendantVisualContexts> {
        if let Some(position) = self.recent.iter().position(|held| **held == contexts) {
            self.recent[..=position].rotate_right(1);
            return self.recent[0].clone();
        }
        let shared = std::sync::Arc::new(contexts);
        self.recent.truncate(Self::HELD - 1);
        self.recent.insert(0, shared.clone());
        shared
    }
}
