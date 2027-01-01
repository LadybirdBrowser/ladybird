/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::box_build::{BoxBuildEnvironment, build_box_visual_context_nodes};
use super::delta::VisualContextTreeDelta;
use super::dirty::{BoxDirtyBits, VisualContextBoxDirtyKind, VisualContextUpdateScope};
use super::reconcile::BoxNodeWriter;
use super::refresh::compute_sticky_data;
use super::scroll_state::ScrollState;
use super::*;
use crate::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_order;
use crate::painting::paintable_rows::{PaintableRowsRead, PaintableRowsWrite};
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::record::paint::background_resolution::has_attached_background;
#[cfg(debug_assertions)]
use crate::painting::space::PlacedContext;
use crate::painting::space::SpaceOrigins;
#[cfg(debug_assertions)]
use libgfx_rust::IntPoint;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ChildCascade {
    input_changed: bool,
    clip_reparented: bool,
    geometry_walk: bool,
}

impl ChildCascade {
    fn visits_every_child(self) -> bool {
        self.input_changed || self.clip_reparented || self.geometry_walk
    }
}

pub(crate) enum IncrementalUpdateResult {
    Applied(VisualContextTreeDelta),
    NeedsFullBuild(VisualContextUpdateScope),
}

fn incremental_tree_requires_fresh_build(tree: &VisualContextTree, delta: &VisualContextTreeDelta) -> bool {
    delta.tombstoned_any_node && !tree.node_references_are_consistent()
}

/// What the visual contexts take from the SVG resource a box is inside of.
///
/// A resource box hangs under the box that references it, and the update does not reach the content of a resource:
/// the nodes of the referencing box are all that depend on that content.
#[derive(Clone, Copy)]
enum SvgResourceUser {
    /// The box that references the resource, whose nodes are made from the content of a mask or a clip path.
    Box(NodeSlotId),
    /// No node is made from the content of a pattern.
    NoNode,
    Unknown,
}

/// Answers the user of the SVG resource a box is inside of, and remembers what the walks up from earlier boxes found.
#[derive(Default)]
struct SvgResourceUsers {
    outside_every_resource: HashSet<NodeSlotId>,
    inside_resource_of: HashMap<NodeSlotId, SvgResourceUser>,
}

impl SvgResourceUsers {
    /// The user of the resource `slot` is inside of, or none when `slot` is inside of no resource.
    fn of(&mut self, layout_arena: &impl PaintableRowsRead, slot: NodeSlotId) -> Option<SvgResourceUser> {
        if !cfg!(debug_assertions) && !layout_arena.may_have_svg_resource_boxes() {
            return None;
        }
        let mut outermost_resource = None;
        let mut known_user = None;
        let mut node = Some(slot);
        while let Some(current) = node {
            if self.outside_every_resource.contains(&current) {
                break;
            }
            if let Some(&user) = self.inside_resource_of.get(&current) {
                known_user = Some(user);
                break;
            }
            if layout_arena
                .node_kind_if_live(current)
                .is_some_and(crate::layout::node_facts::kind_is_svg_resource_box)
            {
                outermost_resource = Some(current);
            }
            node = layout_arena.node_parent_if_live(current);
        }
        let end = node;
        let user = known_user.or_else(|| outermost_resource.map(|resource| Self::user_of(layout_arena, resource)));
        debug_assert!(user.is_none() || layout_arena.may_have_svg_resource_boxes());
        // NB: Every box from `slot` up to where the walk ended, or up to the outermost resource, has the same answer,
        //     so a walk from a box below any of them ends there.
        let mut node = Some(slot);
        while node != end
            && let Some(current) = node
        {
            match user {
                Some(user) => {
                    self.inside_resource_of.insert(current, user);
                    if Some(current) == outermost_resource {
                        break;
                    }
                }
                None => {
                    self.outside_every_resource.insert(current);
                }
            }
            node = layout_arena.node_parent_if_live(current);
        }
        user
    }

    fn user_of(layout_arena: &impl PaintableRowsRead, resource: NodeSlotId) -> SvgResourceUser {
        if matches!(
            layout_arena.node_kind_if_live(resource),
            Some(NodeKind::SVGPatternBox | NodeKind::SVGMarkerBox)
        ) {
            return SvgResourceUser::NoNode;
        }
        let mut ancestor = layout_arena.node_parent_if_live(resource);
        while let Some(current) = ancestor {
            if layout_arena.paintable_row_is_populated(current) {
                return SvgResourceUser::Box(current);
            }
            ancestor = layout_arena.node_parent_if_live(current);
        }
        SvgResourceUser::Unknown
    }
}

#[derive(Default)]
struct WorkPlan {
    work: HashMap<NodeSlotId, BoxDirtyBits>,
    revalidate_children_of: HashSet<NodeSlotId>,
    ancestors_of_work: HashSet<NodeSlotId>,
}

fn expand_dirty_entries(
    layout_arena: &impl PaintableRowsRead,
    state: &VisualContextState,
    root_background_source: crate::painting::host::RootBackgroundSource,
    force_dark: bool,
) -> Result<WorkPlan, VisualContextUpdateScope> {
    let dirty = &state.dirty_boxes;
    let mut work: HashMap<NodeSlotId, BoxDirtyBits> = HashMap::default();
    let mut svg_resource_users = SvgResourceUsers::default();
    // Whether `slot` is inside of an SVG resource, whose user is then dirty in its place.
    let mut is_inside_svg_resource =
        |work: &mut HashMap<NodeSlotId, BoxDirtyBits>, slot: NodeSlotId| -> Result<bool, VisualContextUpdateScope> {
            match svg_resource_users.of(layout_arena, slot) {
                None => Ok(false),
                Some(SvgResourceUser::NoNode) => Ok(true),
                Some(SvgResourceUser::Box(user)) => {
                    work.entry(user)
                        .or_default()
                        .insert(VisualContextBoxDirtyKind::StyleStructuralChange);
                    Ok(true)
                }
                Some(SvgResourceUser::Unknown) => Err(VisualContextUpdateScope::EveryBox),
            }
        };
    for (slot, bits) in dirty.boxes.iter() {
        // NB: A box that left the content of a resource changes it as much as one that stays.
        if is_inside_svg_resource(&mut work, *slot)? {
            continue;
        }
        if !layout_arena.paintable_row_is_populated(*slot) {
            continue;
        }
        let mut bits = *bits;
        if layout_arena.node_kind_if_live(*slot) == Some(NodeKind::SVGSVGBox) && !bits.is_value_only() {
            bits.insert(VisualContextBoxDirtyKind::MovedWithDescendants);
        }
        work.entry(*slot).or_default().merge(bits);
    }
    let mut revalidate_children_of = HashSet::default();
    for removed in &dirty.removed {
        if is_inside_svg_resource(&mut work, removed.former_paint_parent)? {
            continue;
        }
        if layout_arena.paintable_row_is_populated(removed.former_paint_parent) {
            revalidate_children_of.insert(removed.former_paint_parent);
        }
    }
    mark_ancestors_for_isolation(layout_arena, &mut work, &revalidate_children_of, force_dark);
    // The offset transform of a box with an offset path depends on the geometry and style of its containing block,
    // so the box is rebuilt whenever its containing block is.
    let offset_path_boxes_to_rebuild: Vec<_> = state
        .offset_path_boxes
        .iter()
        .copied()
        .filter(|slot| {
            !work.contains_key(slot)
                && layout_arena.paintable_row_is_populated(*slot)
                && layout_arena
                    .node_containing_block_if_live(*slot)
                    .is_some_and(|containing_block| work.contains_key(&containing_block))
        })
        .collect();
    for slot in offset_path_boxes_to_rebuild {
        work.entry(slot)
            .or_default()
            .insert(VisualContextBoxDirtyKind::OffsetPathContainingBlockChanged);
    }
    // A propagated body background takes its attachment and clipping boxes from the body's style.
    if root_background_source.use_body_background_properties
        && work.contains_key(&root_background_source.body_layout_node)
        && (layout_arena
            .paintable_visual_context_node_handles(root_background_source.root_layout_node)
            .is_some_and(|handles| !handles.backgrounds.is_empty())
            || layout_arena
                .node_style_if_live(root_background_source.body_layout_node)
                .is_some_and(has_attached_background))
    {
        work.entry(root_background_source.root_layout_node)
            .or_default()
            .insert(VisualContextBoxDirtyKind::StyleValueChange);
    }
    // Table parts clip to originating cells (including cells spanning into other rows), and fieldsets to their legend.
    if !state.backgrounds_clipped_by_other_boxes.is_empty()
        && (!dirty.removed.is_empty() || dirty.boxes.values().any(|bits| !bits.is_value_only()))
    {
        for &owner in state.backgrounds_clipped_by_other_boxes.iter() {
            if layout_arena.paintable_row_is_populated(owner) {
                work.entry(owner)
                    .or_default()
                    .insert(VisualContextBoxDirtyKind::RecommittedInPlace);
            }
        }
    }
    // OPTIMIZATION: Now that other users of the geometry are marked, skip paths to boxes whose
    //               visual contexts cannot change, unless a later pass needs the dirty paths.
    if !CHECKS_BOXES_THAT_KEEP_NO_NODE
        && revalidate_children_of.is_empty()
        && state.positioned_descendants.is_empty()
        && !layout_arena.may_have_default_scroll_shift_anchor()
    {
        let arena: &crate::layout::LayoutNodeArena = layout_arena;
        if work.len() >= 1024
            && arena.has_style_engine()
            && let Some(pool) = arena.with_style_store(crate::css::style::RetainedState::started_style_layout_pool)
            && pool.current_num_threads() > 1
        {
            use rayon::prelude::*;

            // Each box checks the contexts from the previous update. A large relayout
            // typically leaves just a handful of boxes for the walk to visit.
            let entries: Vec<_> = work.into_iter().collect();
            work = pool.install(|| {
                entries
                    .into_par_iter()
                    .with_min_len(128)
                    .map_init(
                        || arena.paintable_rows(),
                        |rows, (slot, bits)| (!can_skip_geometry_change(rows, slot, bits)).then_some((slot, bits)),
                    )
                    .flatten()
                    .collect()
            });
        } else {
            work.retain(|&slot, bits| !can_skip_geometry_change(layout_arena, slot, *bits));
        }
    }
    let mut plan = WorkPlan {
        work,
        revalidate_children_of,
        ancestors_of_work: HashSet::default(),
    };
    let dirty_slots: Vec<NodeSlotId> = plan
        .work
        .keys()
        .copied()
        .chain(plan.revalidate_children_of.iter().copied())
        .collect();
    for slot in dirty_slots {
        plan.insert_ancestors_of_work(layout_arena, slot);
    }
    plan.add_anchored_boxes_below_dirty_scroll_chains(layout_arena);
    Ok(plan)
}

impl WorkPlan {
    fn insert_ancestors_of_work(&mut self, layout_arena: &impl PaintableRowsRead, slot: NodeSlotId) {
        let mut ancestor = paint_order::paint_parent(layout_arena, slot);
        while let Some(current) = ancestor {
            if !self.ancestors_of_work.insert(current) {
                break;
            }
            ancestor = paint_order::paint_parent(layout_arena, current);
        }
    }

    fn box_or_paint_ancestor_is_dirty(&self, layout_arena: &impl PaintableRowsRead, slot: NodeSlotId) -> bool {
        let mut node = layout_arena.paintable_row_is_populated(slot).then_some(slot);
        while let Some(current) = node {
            if self.work.contains_key(&current) || self.revalidate_children_of.contains(&current) {
                return true;
            }
            node = paint_order::paint_parent(layout_arena, current);
        }
        false
    }

    // An anchor-positioned box's scroll shift nodes name the scroll-like nodes between its own
    // scroll chain and its anchor's. A box above the anchor or above the positioned box changes
    // those chains without its rebuild reaching the positioned box, so the box is rebuilt
    // whenever either chain holds a dirty box.
    fn add_anchored_boxes_below_dirty_scroll_chains(&mut self, layout_arena: &impl PaintableRowsRead) {
        if !layout_arena.may_have_default_scroll_shift_anchor() {
            return;
        }
        let mut anchored_boxes: Vec<(NodeSlotId, NodeSlotId)> = Vec::new();
        layout_arena
            .for_each_default_scroll_shift_anchor(|positioned, anchor| anchored_boxes.push((positioned, anchor)));
        loop {
            let mut added_any = false;
            for &(positioned, anchor) in &anchored_boxes {
                let inputs_changed = VisualContextBoxDirtyKind::DefaultScrollShiftInputsChanged;
                if self
                    .work
                    .get(&positioned)
                    .is_some_and(|bits| bits.contains(inputs_changed))
                    || !layout_arena.paintable_row_is_populated(positioned)
                {
                    continue;
                }
                if !self.box_or_paint_ancestor_is_dirty(layout_arena, anchor)
                    && !self.box_or_paint_ancestor_is_dirty(layout_arena, positioned)
                {
                    continue;
                }
                self.work.entry(positioned).or_default().insert(inputs_changed);
                self.insert_ancestors_of_work(layout_arena, positioned);
                added_any = true;
            }
            if !added_any {
                break;
            }
        }
    }
}

fn mark_ancestors_for_isolation(
    layout_arena: &impl PaintableRowsRead,
    work: &mut HashMap<NodeSlotId, BoxDirtyBits>,
    revalidate_children_of: &HashSet<NodeSlotId>,
    force_dark: bool,
) {
    if !layout_arena.may_have_blending_or_backdrop_filters() {
        return;
    }
    // Only style and tree changes can change a stacking context's blending descendants.
    // A dirty box is already rebuilt. Start at its parent since the box's own blend, or a change in whether it
    // establishes a stacking context, can change its enclosing group's isolation too.
    let changed: Vec<_> = work
        .iter()
        .filter_map(|(slot, bits)| {
            (bits.contains(VisualContextBoxDirtyKind::NewRow)
                || bits.contains(VisualContextBoxDirtyKind::RecommittedInPlace)
                || bits.contains(VisualContextBoxDirtyKind::ReattachedInLayoutTree)
                || bits.contains(VisualContextBoxDirtyKind::StyleValueChange)
                || bits.contains(VisualContextBoxDirtyKind::StyleStructuralChange))
            .then(|| layout_arena.node_parent_if_live(*slot))
            .flatten()
        })
        .chain(revalidate_children_of.iter().copied())
        .collect();
    let mut visited = HashSet::default();
    let mut visited_for_backdrop_root = HashSet::default();
    for slot in changed {
        let mut ancestor = Some(slot);
        while let Some(parent) = ancestor {
            if !visited.insert(parent) {
                break;
            }
            if crate::painting::style_queries::establishes_stacking_context(layout_arena, parent) {
                work.entry(parent)
                    .or_default()
                    .insert(VisualContextBoxDirtyKind::StyleValueChange);
                // A backdrop-filter reads the backdrop up to the nearest Backdrop Root, which isolates itself while it
                // has one below. That root can lie past this stacking context.
                mark_enclosing_backdrop_root(layout_arena, work, &mut visited_for_backdrop_root, parent);
                break;
            }
            // A box that isn't a stacking context (an SVG group, e.g.) can be isolated for the blending inside it by
            // `isolation`, or when it is blended itself under force-dark.
            if layout_arena.node_style_if_live(parent).is_some_and(|style| {
                let effects = style.effects();
                effects.isolation == crate::css::css_enums::isolation::ISOLATE
                    || (force_dark && effects.mix_blend_mode != crate::css::css_enums::mix_blend_mode::NORMAL)
            }) {
                work.entry(parent)
                    .or_default()
                    .insert(VisualContextBoxDirtyKind::StyleValueChange);
            }
            ancestor = layout_arena.node_parent_if_live(parent);
        }
    }
}

/// Marks the nearest Backdrop Root at or above `stacking_context`, as a change below it can change its isolation.
fn mark_enclosing_backdrop_root(
    layout_arena: &impl PaintableRowsRead,
    work: &mut HashMap<NodeSlotId, BoxDirtyBits>,
    visited: &mut HashSet<NodeSlotId>,
    stacking_context: NodeSlotId,
) {
    let mut ancestor = Some(stacking_context);
    while let Some(slot) = ancestor {
        if !visited.insert(slot) {
            return;
        }
        if layout_arena
            .node_style_if_live(slot)
            .is_some_and(|style| crate::painting::style_queries::is_backdrop_root(layout_arena, slot, style))
        {
            if slot != stacking_context {
                work.entry(slot)
                    .or_default()
                    .insert(VisualContextBoxDirtyKind::StyleValueChange);
            }
            return;
        }
        ancestor = layout_arena.node_parent_if_live(slot);
    }
}

fn tombstone_removed_blocks(
    tree: &mut VisualContextTree,
    removed_blocks: &[super::dirty::RemovedBoxBlocks],
    delta: &mut VisualContextTreeDelta,
    mut trace: Option<&mut super::trace::VisualContextTrace>,
) {
    use super::reconcile::{NodeAction, NodeEvent, clip_role, effect_role, spatial_role};
    for removed in removed_blocks {
        let mut events = Vec::new();
        let mut released = |role: &'static str| {
            events.push(NodeEvent {
                role,
                action: NodeAction::Released,
            });
        };
        let node_handles = removed
            .node_handles
            .as_deref()
            .unwrap_or(&EMPTY_BOX_VISUAL_CONTEXT_NODE_HANDLES);
        for index in &node_handles.spatial {
            let role = spatial_role(&tree.spatial_nodes[index.0 as usize].data);
            if tree.tombstone_spatial_slot(*index) {
                delta.note_tombstoned();
                released(role);
            }
        }
        for index in node_handles.clip_handles() {
            let role = clip_role(&tree.clip_nodes[index.0 as usize].data);
            if tree.tombstone_clip_slot(index) {
                delta.note_tombstoned();
                released(role);
            }
        }
        for index in &node_handles.effects {
            let role = effect_role(&tree.effect_nodes[index.0 as usize].data);
            if tree.tombstone_effect_slot(*index) {
                delta.note_tombstoned();
                released(role);
            }
        }
        if let Some(trace) = trace.as_deref_mut() {
            trace.note_removed_box_events(removed.slot, &events);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegisteredScrollLikeNode {
    Scroll,
    Sticky,
}

pub(crate) fn register_scroll_like_node(
    layout_arena: &impl PaintableRowsRead,
    tree: &mut VisualContextTree,
    scroll_state: &mut ScrollState,
    node_index: SpatialNodeIndex,
) -> Option<RegisteredScrollLikeNode> {
    let index = node_index.0 as usize;
    let (owner_paintable, parent_of_sticky_node) = match &tree.spatial_nodes[index].data {
        SpatialData::Scroll(scroll) => (scroll.owner_paintable, None),
        SpatialData::Sticky(sticky) => (sticky.owner_paintable, Some(sticky.parent_sticky_or_scroller())),
        _ => return None,
    };
    if let Some(parent_of_sticky_node) = parent_of_sticky_node {
        let parent_slot = tree.scroll_state_slot_for_node(parent_of_sticky_node);
        let slot = scroll_state.register_sticky_node(node_index, owner_paintable, parent_slot);
        if let SpatialData::Sticky(sticky) = &mut tree.spatial_nodes[index].data {
            sticky.state_slot = slot;
        }
        Some(RegisteredScrollLikeNode::Sticky)
    } else {
        let slot = scroll_state.register_scroll_node(node_index, owner_paintable);
        if let SpatialData::Scroll(scroll) = &mut tree.spatial_nodes[index].data {
            scroll.state_slot = slot;
        }
        if layout_arena.node_kind_if_live(owner_paintable) != Some(NodeKind::Viewport)
            && let Some(style) = layout_arena.node_style_if_live(owner_paintable)
        {
            use crate::css::css_enums::overflow;
            if matches!(style.overflow_x(), overflow::AUTO | overflow::SCROLL)
                || matches!(style.overflow_y(), overflow::AUTO | overflow::SCROLL)
                || crate::painting::chrome_geometry::keeps_scrolls_along_some_axis(layout_arena, owner_paintable)
            {
                scroll_state.has_non_viewport_wheel_scroll_target_candidate = true;
            }
        }
        Some(RegisteredScrollLikeNode::Scroll)
    }
}

pub(crate) fn rebuild_scroll_state_from_tree(
    layout_arena: &impl PaintableRowsRead,
    tree: &mut VisualContextTree,
    tree_inputs: &FfiVisualContextTreeInputs,
) -> ScrollState {
    let mut scroll_state = ScrollState::default();
    for node_index in tree.spatial_dependency_order() {
        let node_index = SpatialNodeIndex(node_index);
        if register_scroll_like_node(layout_arena, tree, &mut scroll_state, node_index)
            != Some(RegisteredScrollLikeNode::Sticky)
        {
            continue;
        }
        let index = node_index.0 as usize;
        let SpatialData::Sticky(sticky) = &tree.spatial_nodes[index].data else {
            unreachable!("a registered sticky node keeps its payload kind");
        };
        tree.spatial_nodes[index].data = SpatialData::Sticky(compute_sticky_data(
            layout_arena,
            &scroll_state,
            sticky.state_slot,
            tree_inputs,
        ));
    }
    scroll_state
}

pub(crate) fn box_owns_geometry_dependent_nodes(
    layout_arena: &impl PaintableRowsRead,
    tree: &VisualContextTree,
    slot: NodeSlotId,
    has_svg_filter_bounds: bool,
    handles: &BoxVisualContextNodeHandles,
) -> bool {
    if has_svg_filter_bounds {
        return true;
    }
    let spatial_is_geometry_dependent = handles.spatial.iter().any(|index| {
        matches!(
            tree.spatial_nodes[index.0 as usize].data,
            SpatialData::Transform(_) | SpatialData::Perspective(_) | SpatialData::Sticky(_)
        )
    });
    let effects_filter_is_resolved_by_the_host_against_geometry = layout_arena
        .node_style_if_live(slot)
        .is_some_and(|style| crate::painting::css_filter::contains_url(&style.effects().filter));
    let clips_are_geometry_dependent = handles
        .clip_handles()
        .any(|index| tree.clip_nodes[index.0 as usize].data.is_live());
    let effects_are_geometry_dependent = handles.effects.iter().any(|index| {
        let node = &tree.effect_nodes[index.0 as usize];
        match &node.data {
            EffectNodeData::BackgroundColorAnimation => false,
            EffectNodeData::Mask(_) => true,
            EffectNodeData::Effects(effects) => {
                effects.backdrop_filter.is_some()
                    || (effects.filter.is_some() && effects_filter_is_resolved_by_the_host_against_geometry)
            }
            EffectNodeData::Dead => false,
        }
    });
    spatial_is_geometry_dependent || clips_are_geometry_dependent || effects_are_geometry_dependent
}

/// Whether the box owns no node, and its style and kind have its geometry give it none: a box like that keeps its
/// record and its contexts however its geometry changes.
fn box_keeps_no_node_whatever_its_geometry(layout_arena: &impl PaintableRowsRead, slot: NodeSlotId) -> bool {
    use crate::painting::style_queries;
    let owns_a_node = layout_arena
        .paintable_visual_context_node_handles(slot)
        .is_some_and(|handles| {
            !handles.spatial.is_empty()
                || !handles.chain_clips.is_empty()
                || !handles.descendant_clips.is_empty()
                || !handles.effects.is_empty()
        });
    if owns_a_node {
        return false;
    }
    // NB: The scroll shift nodes of an anchor-positioned box follow the scroll chain of its anchor, which a change
    //     above the anchor gives new nodes while the box itself only has new geometry.
    if !layout_arena.default_scroll_shift_anchor(slot).is_invalid() {
        return false;
    }
    let Some(kind) = layout_arena.node_kind_if_live(slot) else {
        return false;
    };
    // NB: An SVG box takes transforms, masks and a viewport from its layout.
    if style_queries::kind_is_svg_element_box(kind) || crate::painting::node_painting::supports_svg_masking(kind) {
        return false;
    }
    let Some(style) = layout_arena.node_style_if_live(slot) else {
        return false;
    };
    let transform = style.transform();
    let effects = style.effects();
    // NB: Each of these has a node whose existence the geometry of the box decides, like the backdrop filter of a box
    //     with an empty border box, or a clip only a box with scrollable overflow has.
    if has_attached_background(style)
        || style_queries::node_is_root_element(layout_arena, slot)
        || transform.resolved_transforms.length != 0
        || transform.has_offset_path
        || transform.has_perspective
        || effects.filter.operations.length != 0
        || effects.backdrop_filter.operations.length != 0
        || effects.clip_is_rect
        || style_queries::clip_path_has_value(style.mask())
        || style_queries::mask_source_is_url(style.mask())
        || style_queries::has_css_mask_image(style.mask())
        || super::node_values::may_have_clip(layout_arena, slot)
        || crate::painting::paintable_geometry::has_scrollable_overflow(layout_arena, slot)
    {
        return false;
    }
    layout_arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| link.placement.clip_decided_by_parent().is_none() && link.fragment.svg().is_none())
    })
}

fn can_skip_geometry_change(layout_arena: &impl PaintableRowsRead, slot: NodeSlotId, bits: BoxDirtyBits) -> bool {
    if !bits.changes_geometry_only() {
        return false;
    }
    let Some(record) = layout_arena.paintable_visual_context_record(slot) else {
        return false;
    };
    // Moving a box also moves descendants whose nodes depend on their absolute geometry.
    if bits.moves_descendants() && record.subtree_may_own_geometry_dependent_nodes {
        return false;
    }
    if !bits.is_move_only() && !box_keeps_no_node_whatever_its_geometry(layout_arena, slot) {
        return false;
    }
    // A later change to the parent's output visits every child, whether on a dirty path or not.
    paint_order::paint_parent(layout_arena, slot)
        .and_then(|parent| layout_arena.paintable_visual_context_record(parent))
        .is_some_and(|parent| record.inherited_input == parent.output_for_descendants)
}

/// Whether the update builds a box that keeps no node anyway, to assert that the build changes nothing.
const CHECKS_BOXES_THAT_KEEP_NO_NODE: bool = cfg!(debug_assertions);

struct PendingBox {
    slot: NodeSlotId,
    input: DescendantVisualContexts,
    cascade: ChildCascade,
}

struct DeferredAnchorPositionedBox {
    pending: PendingBox,
    anchor: NodeSlotId,
}

fn anchor_is_awaiting_build(
    layout_arena: &impl PaintableRowsRead,
    anchor_node: NodeSlotId,
    awaiting: &HashSet<NodeSlotId>,
) -> bool {
    let mut paintable = layout_arena
        .paintable_row_is_populated(anchor_node)
        .then_some(anchor_node);
    while let Some(current) = paintable {
        if awaiting.contains(&current) {
            return true;
        }
        paintable = paint_order::paint_parent(layout_arena, current);
    }
    false
}

fn take_next_deferred_anchor_positioned(
    layout_arena: &impl PaintableRowsRead,
    deferred: &mut Vec<DeferredAnchorPositionedBox>,
    awaiting: &mut HashSet<NodeSlotId>,
) -> Option<PendingBox> {
    if deferred.is_empty() {
        return None;
    }
    // Cyclic or otherwise malformed anchor chains can leave every entry waiting on another;
    // the first entry is then built in queue order.
    let ready_position = deferred
        .iter()
        .position(|entry| !anchor_is_awaiting_build(layout_arena, entry.anchor, awaiting))
        .unwrap_or(0);
    let entry = deferred.remove(ready_position);
    awaiting.remove(&entry.pending.slot);
    Some(entry.pending)
}

pub(crate) fn update_visual_context_tree<Arena: PaintableRowsWrite>(
    layout_arena: &mut Arena,
    viewport: NodeSlotId,
    tree_inputs: FfiVisualContextTreeInputs,
    scope: VisualContextUpdateScope,
    state: &mut VisualContextState,
) -> IncrementalUpdateResult {
    let root_background_source = crate::layout::viewport_propagation::root_background_source(layout_arena);
    let mut plan = if scope.rebuilds_every_box() {
        WorkPlan::default()
    } else {
        match expand_dirty_entries(&*layout_arena, state, root_background_source, tree_inputs.force_dark) {
            Ok(plan) => plan,
            Err(reason) => return IncrementalUpdateResult::NeedsFullBuild(reason),
        }
    };
    let Some(tree) = state.tree.as_mut() else {
        return IncrementalUpdateResult::NeedsFullBuild(VisualContextUpdateScope::FreshTree);
    };
    let mut delta = VisualContextTreeDelta::default();
    debug_assert!(
        scope != VisualContextUpdateScope::FreshTree || state.dirty_boxes.removed.is_empty(),
        "removed handles name nodes of the discarded tree"
    );
    // OPTIMIZATION: The removed blocks are consumed here, as nothing reads them past this point: an applied update
    //               clears the dirty set, and a fallback from here on builds a fresh tree, which clears it first. So
    //               the list does not keep the room of the largest removal for the life of the page.
    let removed_blocks = std::mem::take(&mut state.dirty_boxes.removed);
    tombstone_removed_blocks(
        std::sync::Arc::make_mut(tree),
        &removed_blocks,
        &mut delta,
        state.trace.as_mut(),
    );
    for removed in &removed_blocks {
        state.backgrounds_clipped_by_other_boxes.remove(&removed.slot);
        state.positioned_descendants.remove(&removed.slot);
    }
    if scope.rebuilds_every_box() {
        state.offset_path_boxes.clear();
        state.backgrounds_clipped_by_other_boxes.clear();
        state.positioned_descendants.clear();
    } else if !state.positioned_descendants.is_empty() {
        // Only a changed subtree can select a different positioning chain. Forget its cached answers
        // before asking again for effects above the change, including the former parent of a removed box.
        let mut owners = Vec::new();
        for slot in plan
            .work
            .keys()
            .chain(&plan.revalidate_children_of)
            .chain(&plan.ancestors_of_work)
        {
            if let Some(previous) = state.positioned_descendants.remove(slot)
                && layout_arena
                    .paintable_visual_context_node_handles(*slot)
                    .is_some_and(|handles| !handles.effects.is_empty())
            {
                owners.push((*slot, previous));
            }
        }
        for (slot, previous) in owners {
            if super::box_build::PositionedDescendants::of(layout_arena, slot, &mut state.positioned_descendants)
                != previous
            {
                plan.work
                    .entry(slot)
                    .or_default()
                    .insert(VisualContextBoxDirtyKind::StyleStructuralChange);
            }
        }
    }

    let viewport_output = layout_arena
        .paintable_visual_context_record(viewport)
        .map(|record| *record.output_for_descendants);
    let Some(viewport_output) = viewport_output else {
        return IncrementalUpdateResult::NeedsFullBuild(VisualContextUpdateScope::FreshTree);
    };
    if scope.rebuilds_every_box() {
        std::sync::Arc::make_mut(tree)
            .set_visual_viewport_transform(super::node_values::visual_viewport_transform_data(&tree_inputs));
    }
    let space_origins = SpaceOrigins::new(tree_inputs.device_pixels_per_css_pixel);
    let mut stack: Vec<PendingBox> = Vec::new();
    let push_children = |layout_arena: &Arena,
                         stack: &mut Vec<PendingBox>,
                         parent: NodeSlotId,
                         input_for_children: DescendantVisualContexts,
                         cascade: ChildCascade,
                         visit_every_child: bool| {
        let pushed_children_begin = stack.len();
        // NB: What a script had laid out in skipped contents has a context too, which places it in the viewport.
        paint_order::for_each_laid_out_child(layout_arena, parent, |child| {
            if visit_every_child || plan.work.contains_key(&child) || plan.ancestors_of_work.contains(&child) {
                stack.push(PendingBox {
                    slot: child,
                    input: input_for_children,
                    cascade,
                });
            }
        });
        stack[pushed_children_begin..].reverse();
    };
    push_children(
        &*layout_arena,
        &mut stack,
        viewport,
        viewport_output,
        ChildCascade::default(),
        scope.rebuilds_every_box() || plan.revalidate_children_of.contains(&viewport),
    );

    // An anchor-positioned box's scroll shift nodes name the scroll-like nodes above its anchor, so
    // the box is built once the stack is drained, after every anchor this pass rebuilds.
    let defers_anchor_positioned = layout_arena.may_have_default_scroll_shift_anchor();
    let mut deferred_anchor_positioned: Vec<DeferredAnchorPositionedBox> = Vec::new();
    let mut deferred_awaiting_build: HashSet<NodeSlotId> = HashSet::default();
    loop {
        let (pending, may_defer_this_box) = match stack.pop() {
            Some(pending) => (pending, defers_anchor_positioned),
            None => match take_next_deferred_anchor_positioned(
                &*layout_arena,
                &mut deferred_anchor_positioned,
                &mut deferred_awaiting_build,
            ) {
                Some(pending) => (pending, false),
                None => break,
            },
        };
        let slot = pending.slot;
        let input = pending.input;
        let work_bits = plan.work.get(&slot).copied();
        // A box that only moved changes no more than the boxes a moved ancestor carries along: only the nodes that
        // depend on its geometry.
        let moved = pending.cascade.geometry_walk || work_bits.is_some_and(|bits| bits.is_move_only());
        let (rebuild, keeps_no_node, subtree_may_own_geometry_dependent_nodes) = if scope.rebuilds_every_box() {
            (true, false, false)
        } else {
            let record = layout_arena.paintable_visual_context_record(slot);
            // Reparenting a clip can change the common ancestor of two chains even when both tips keep their indices.
            let effect_may_have_a_new_output_clip = pending.cascade.clip_reparented
                && state.positioned_descendants.contains_key(&slot)
                && layout_arena
                    .paintable_visual_context_node_handles(slot)
                    .is_some_and(|handles| !handles.effects.is_empty());
            let rebuild = effect_may_have_a_new_output_clip
                || work_bits.is_some_and(|bits| !bits.is_move_only())
                || record.is_none_or(|record| *record.inherited_input != input)
                || (moved && record.is_some_and(|record| record.owns_geometry_dependent_nodes));
            // OPTIMIZATION: A relayout changes the geometry of most boxes of a document, and most of them own no node:
            //               a box like that whose style has its geometry give it none keeps what it has.
            let keeps_no_node = rebuild
                && work_bits.is_some_and(|bits| bits.changes_geometry_only())
                && record.is_some_and(|record| *record.inherited_input == input)
                && box_keeps_no_node_whatever_its_geometry(&*layout_arena, slot);
            (
                rebuild,
                keeps_no_node,
                record.is_some_and(|record| record.subtree_may_own_geometry_dependent_nodes),
            )
        };
        // NB: A build with debug assertions builds such a box anyway, and asserts that the build changed nothing.
        let rebuild = rebuild && (!keeps_no_node || CHECKS_BOXES_THAT_KEEP_NO_NODE);
        if rebuild && may_defer_this_box {
            let anchor = layout_arena.default_scroll_shift_anchor(slot);
            if !anchor.is_invalid() {
                deferred_awaiting_build.insert(slot);
                deferred_anchor_positioned.push(DeferredAnchorPositionedBox { pending, anchor });
                continue;
            }
        }
        let (child_cascade, output_for_children) = if rebuild {
            let (record_existed, previous_output, previous_stacking_context_facts) = {
                let existing_record = layout_arena.paintable_visual_context_record(slot);
                (
                    existing_record.is_some(),
                    existing_record.as_ref().map(|record| *record.output_for_descendants),
                    existing_record.as_ref().map(|record| record.stacking_context),
                )
            };
            let tree = std::sync::Arc::make_mut(state.tree.as_mut().expect("the tree exists throughout the pass"));
            let existing_handles = layout_arena.paintable_visual_context_node_handles(slot);
            let spaces_before = existing_handles.and_then(|handles| handles.spaces);
            let mut writer = BoxNodeWriter::new(tree, existing_handles, &mut delta);
            if state.trace.is_some() && scope != VisualContextUpdateScope::FreshTree {
                writer.note_events();
            }
            let environment = BoxBuildEnvironment {
                layout_arena: &*layout_arena,
                pixel_ratio: tree_inputs.device_pixels_per_css_pixel,
                space_origins,
                force_dark: tree_inputs.force_dark,
                root_background_source,
            };
            let mut assignment = build_box_visual_context_nodes(
                &environment,
                &mut writer,
                slot,
                input,
                &mut state.positioned_descendants,
            );
            let (handles, reconcile) = writer.finish();
            if keeps_no_node {
                let record = layout_arena
                    .paintable_visual_context_record(slot)
                    .expect("a box that keeps no node has a record");
                let data = layout_arena.paintable_data(slot);
                assert!(
                    !reconcile.shape_changed
                        && handles.spatial.is_empty()
                        && handles.clip_handles().next().is_none()
                        && handles.effects.is_empty()
                        && assignment.record.output_for_descendants == *record.output_for_descendants
                        && assignment.accumulated_visual_context == data.accumulated_visual_context
                        && assignment.accumulated_visual_context_for_descendants
                            == data.accumulated_visual_context_for_descendants
                        && assignment.own_scroll_node_index == data.own_scroll_node_index
                        && assignment.space_owner == data.space_owner
                        && assignment
                            .record
                            .stacking_context
                            .same_contributions_as(&record.stacking_context),
                    "the geometry of a box that keeps no node changed its visual contexts"
                );
            }
            let events = writer.take_events();
            if !events.is_empty()
                && let Some(trace) = state.trace.as_mut()
            {
                trace.note_box_events(slot, &events);
            }
            if layout_arena
                .node_style_if_live(slot)
                .is_some_and(|style| style.transform().has_offset_path)
            {
                state.offset_path_boxes.insert(slot);
            } else {
                state.offset_path_boxes.remove(&slot);
            }
            // A table part can gain its first originating cell when only that cell's row is dirty.
            if layout_arena.node_style_if_live(slot).is_some_and(|style| {
                (layout_arena.node_kind_if_live(slot) == Some(NodeKind::FieldSetBox)
                    || crate::painting::record::paint::table_backgrounds::paints_background_in_cells(style.display()))
                    && has_attached_background(style)
            }) {
                state.backgrounds_clipped_by_other_boxes.insert(slot);
            } else {
                state.backgrounds_clipped_by_other_boxes.remove(&slot);
            }
            let new_output = assignment.record.output_for_descendants;
            let origin_of_own_space_changed = handles.spaces != spaces_before;
            assignment.node_handles = handles;
            assignment.record.owns_geometry_dependent_nodes = box_owns_geometry_dependent_nodes(
                &*layout_arena,
                tree,
                slot,
                assignment.gathered_svg_filter_bounds.flatten().is_some(),
                &assignment.node_handles,
            );
            assignment.record.subtree_may_own_geometry_dependent_nodes =
                assignment.record.owns_geometry_dependent_nodes || subtree_may_own_geometry_dependent_nodes;
            if scope != VisualContextUpdateScope::FreshTree {
                let box_was_reattached =
                    work_bits.is_some_and(|bits| bits.contains(VisualContextBoxDirtyKind::ReattachedInLayoutTree));
                layout_arena.apply_stacking_context_facts_delta(
                    slot,
                    previous_stacking_context_facts.as_ref(),
                    &mut assignment.record.stacking_context,
                    box_was_reattached,
                );
            }

            let previous_contexts = record_existed.then(|| {
                let data = layout_arena.paintable_data(slot);
                (
                    data.accumulated_visual_context,
                    data.accumulated_visual_context_for_descendants,
                )
            });
            let contexts_changed = previous_contexts
                != Some((
                    assignment.accumulated_visual_context,
                    assignment.accumulated_visual_context_for_descendants,
                ));
            // A box can select different inherited nodes without owning any nodes itself.
            // Its recorded contexts must still be replaced in the next display list.
            delta.requires_display_list_recording |= contexts_changed;
            if reconcile.shape_changed || !record_existed || contexts_changed {
                layout_arena.note_paint_change(slot, RowPaintChange::EVERYTHING_IT_PAINTS);
            }
            // Flag the paint ancestors even when the box's previous record was flagged: The box may have moved under a
            // new one, such as an anonymous block that now wraps it.
            if assignment.record.subtree_may_own_geometry_dependent_nodes {
                let mut ancestor = paint_order::paint_parent(&*layout_arena, slot);
                while let Some(current) = ancestor {
                    let ancestor_was_flagged = layout_arena
                        .mark_paintable_subtree_may_own_geometry_dependent_nodes(current)
                        .unwrap_or(true);
                    if ancestor_was_flagged {
                        break;
                    }
                    ancestor = paint_order::paint_parent(&*layout_arena, current);
                }
            }
            // Parents and scroll-shift anchors precede their dependents. Publish each box
            // as we go so the rest of the walk can read the current contexts from its row.
            assignment.apply(layout_arena);
            let cascade = ChildCascade {
                input_changed: previous_output != Some(new_output),
                clip_reparented: pending.cascade.clip_reparented
                    || (reconcile.clip_reparented && !state.positioned_descendants.is_empty()),
                geometry_walk: pending.cascade.geometry_walk
                    || work_bits.is_some_and(|bits| bits.moves_descendants())
                    || origin_of_own_space_changed,
            };
            (cascade, Some(new_output))
        } else {
            let moves_descendants =
                pending.cascade.geometry_walk || work_bits.is_some_and(|bits| bits.moves_descendants());
            let cascade = ChildCascade {
                input_changed: false,
                clip_reparented: pending.cascade.clip_reparented,
                geometry_walk: moves_descendants && subtree_may_own_geometry_dependent_nodes,
            };
            (cascade, None)
        };
        let revalidate_children = plan.revalidate_children_of.contains(&slot);
        let visit_every_child = scope.rebuilds_every_box() || child_cascade.visits_every_child() || revalidate_children;
        if visit_every_child || plan.ancestors_of_work.contains(&slot) {
            let output_for_children = output_for_children.unwrap_or_else(|| {
                *layout_arena
                    .paintable_visual_context_record(slot)
                    .expect("a box that was not rebuilt keeps its record")
                    .output_for_descendants
            });
            push_children(
                &*layout_arena,
                &mut stack,
                slot,
                output_for_children,
                child_cascade,
                visit_every_child,
            );
        }
    }

    let tree = std::sync::Arc::make_mut(state.tree.as_mut().expect("the tree exists throughout the pass"));
    if incremental_tree_requires_fresh_build(tree, &delta) {
        return IncrementalUpdateResult::NeedsFullBuild(VisualContextUpdateScope::FreshTree);
    }
    debug_assert!(tree.node_references_are_consistent());
    let scroll_state = rebuild_scroll_state_from_tree(&*layout_arena, tree, &tree_inputs);
    tree.debug_assert_slot_accounting();
    if delta.structural_epoch_changed {
        tree.structural_epoch = allocate_structural_epoch();
        // The animations name nodes of the epoch they were published with; the main thread
        // publishes them again for this one.
        tree.clear_visual_animations();
    }
    // Whether any box but the viewport could take or keep a wheel event decides if scroll metadata
    // everywhere carries per-box wheel targets.
    if state.scroll_state.has_non_viewport_wheel_scroll_target_candidate
        != scroll_state.has_non_viewport_wheel_scroll_target_candidate
    {
        layout_arena.note_everything_paints_anew();
    }
    state.scroll_state = scroll_state;
    state.needs_to_refresh_scroll_state = true;
    IncrementalUpdateResult::Applied(delta)
}

#[cfg(debug_assertions)]
pub(crate) fn debug_assert_every_live_node_is_owned(
    layout_arena: &impl PaintableRowsRead,
    tree: &VisualContextTree,
    viewport: NodeSlotId,
) {
    let mut spatial_is_owned = vec![false; tree.spatial_nodes.len()];
    let mut clip_is_owned = vec![false; tree.clip_nodes.len()];
    let mut effect_is_owned = vec![false; tree.effect_nodes.len()];
    spatial_is_owned[VISUAL_VIEWPORT_NODE_INDEX.0 as usize] = true;
    let viewport_scroll_node = layout_arena.paintable_data(viewport).own_scroll_node_index;
    if (viewport_scroll_node.0 as usize) < spatial_is_owned.len() {
        spatial_is_owned[viewport_scroll_node.0 as usize] = true;
    }
    if let Some(root_isolation_effect) = tree.root_isolation_effect {
        effect_is_owned[root_isolation_effect.0 as usize] = true;
    }
    effect_is_owned[super::build::FIND_IN_PAGE_DIM_EFFECT.0 as usize] = true;
    effect_is_owned[super::build::FIND_IN_PAGE_HOLES_EFFECT.0 as usize] = true;
    fn claim(owned: &mut [bool], index: u32, kind: &str) {
        assert!(!owned[index as usize], "{kind} {index} is claimed twice");
        owned[index as usize] = true;
    }
    paint_order::for_each_in_laid_out_subtree(layout_arena, viewport, |slot| {
        let Some(handles) = layout_arena.paintable_visual_context_node_handles(slot) else {
            return;
        };
        for index in &handles.spatial {
            claim(&mut spatial_is_owned, index.0, "spatial node");
        }
        for index in handles.clip_handles() {
            claim(&mut clip_is_owned, index.0, "clip node");
        }
        for index in &handles.effects {
            claim(&mut effect_is_owned, index.0, "effect node");
        }
    });
    for (index, node) in tree.spatial_nodes.iter().enumerate() {
        assert!(
            !node.data.is_live() || spatial_is_owned[index],
            "live spatial node {index} has no owner"
        );
    }
    for (index, node) in tree.clip_nodes.iter().enumerate() {
        assert!(
            !node.data.is_live() || clip_is_owned[index],
            "live clip node {index} has no owner"
        );
    }
    for (index, node) in tree.effect_nodes.iter().enumerate() {
        assert!(
            !node.data.is_live() || effect_is_owned[index],
            "live effect node {index} has no owner"
        );
    }
}

#[cfg(not(debug_assertions))]
pub(crate) fn debug_assert_every_live_node_is_owned(
    _layout_arena: &impl PaintableRowsRead,
    _tree: &VisualContextTree,
    _viewport: NodeSlotId,
) {
}

/// Asserts that every box measures what it paints from where the transform nodes above it put the origin of its space.
#[cfg(debug_assertions)]
pub(crate) fn debug_assert_spaces_follow_transform_nodes(
    layout_arena: &impl PaintableRowsRead,
    tree: &VisualContextTree,
    viewport: NodeSlotId,
    device_pixels_per_css_pixel: f64,
) {
    let origins = SpaceOrigins::new(device_pixels_per_css_pixel);
    let origin_by_transform_nodes = |mut spatial: SpatialNodeIndex| {
        let mut origin = IntPoint::default();
        while spatial != VISUAL_VIEWPORT_NODE_INDEX {
            let node = &tree.spatial_nodes[spatial.0 as usize];
            if let SpatialData::Transform(transform) = &node.data {
                // NB: The user space of an SVG viewport stands in for the page.
                if transform.role == TransformDataRole::SvgViewportTransform {
                    break;
                }
                origin.x += transform.position.x;
                origin.y += transform.position.y;
            }
            spatial = node.parent;
        }
        origin
    };
    paint_order::for_each_in_paint_subtree(layout_arena, viewport, |slot| {
        if layout_arena.paintable_visual_context_record(slot).is_none() {
            return;
        }
        for placed in [
            PlacedContext::of_box(layout_arena, slot),
            PlacedContext::of_descendants_of(layout_arena, slot),
        ] {
            assert_eq!(
                origins.device_origin_on_page(placed.space),
                origin_by_transform_nodes(placed.context.spatial),
                "a box measures what it paints from another origin than its transform nodes put it at"
            );
        }
    });
}

#[cfg(not(debug_assertions))]
pub(crate) fn debug_assert_spaces_follow_transform_nodes(
    _layout_arena: &impl PaintableRowsRead,
    _tree: &VisualContextTree,
    _viewport: NodeSlotId,
    _device_pixels_per_css_pixel: f64,
) {
}

#[cfg(test)]
mod tests {
    use super::*;
    use libgfx_rust::CompositingAndBlendingOperator;
    use libgfx_rust::FloatRect;

    fn effects() -> EffectNodeData {
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 0.5,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: None,
            backdrop_filter: None,
        })
    }

    fn tree() -> VisualContextTree {
        VisualContextTree::create_identity()
    }

    #[test]
    fn a_tombstoned_parent_of_a_live_effect_requires_a_fresh_tree() {
        let mut tree = tree();
        let parent = tree.append_effect(
            effects(),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
            ClipNodeIndex::NONE,
        );
        tree.append_effect(effects(), parent, VISUAL_VIEWPORT_NODE_INDEX, ClipNodeIndex::NONE);

        let mut delta = VisualContextTreeDelta::default();
        assert!(tree.tombstone_effect_slot(parent));
        delta.note_tombstoned();

        assert!(incremental_tree_requires_fresh_build(&tree, &delta));
    }

    #[test]
    fn a_context_naming_a_tombstoned_clip_is_rejected() {
        let mut tree = tree();
        let clip = tree.append_clip(
            ClipNodeData::rect_clip(FloatRect::new(0.0, 0.0, 1.0, 1.0)),
            ClipNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let context = ContextRef {
            clip,
            ..ContextRef::default()
        };
        assert!(tree.context_is_valid(context));
        assert!(tree.tombstone_clip_slot(clip));
        assert!(!tree.context_is_valid(context));
    }
}
