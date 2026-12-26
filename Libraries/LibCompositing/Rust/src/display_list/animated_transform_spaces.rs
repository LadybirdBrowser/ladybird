/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The raster spaces at spatial nodes whose transform the compositor animates or the page keeps changing: which nodes
//! get one, the scale their content is rastered at, and where that content can show around the node wherever its
//! transform takes it.

use crate::display_list::commands::{EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
use crate::display_list::placement::{EXTENT_LIMIT_IN_DEVICE_PIXELS, ValuesFoldedDownSpatialChains};
use crate::host::{FfiVisualAnimationTargetKind, FfiVisualAnimationTransformOperationKind};
use crate::visual_animation::{
    MAXIMUM_TRANSFORM_OPERATION_VALUE_COUNT, VisualAnimation, VisualAnimationTransformOperation, VisualAnimationValue,
    interpolate_f32,
};
use crate::visual_context::{
    EffectNodeData, SpatialData, TransformData, TransformInMotion, VisualContextTree, largest_axis_scale,
};
use libgfx_rust::{FloatMatrix4x4, FloatRect, IntRect};
use std::collections::HashMap;

pub const MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT: usize = 32;
pub const MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION: usize = 32;
const LARGEST_RASTER_SCALE_PAST_PARENT_SCALE: f32 = 4.0;
pub(crate) const SMALLEST_RASTER_SCALE: f32 = 1.0 / 64.0;
const RASTER_SCALE_STEPS_PER_UNIT: f32 = 64.0;

fn transform_animations_of(tree: &VisualContextTree) -> impl Iterator<Item = &VisualAnimation> {
    tree.visual_animations()
        .iter()
        .filter(|animation| animation.target_kind == FfiVisualAnimationTargetKind::Transform)
}

/// The nodes whose transform the compositor animates or is in motion that `is_root` takes.
pub(crate) fn roots_of_transform_animations(
    tree: &VisualContextTree,
    is_root: impl Fn(SpatialNodeIndex) -> bool,
) -> impl Iterator<Item = SpatialNodeIndex> {
    transform_animations_of(tree)
        .flat_map(|animation| animation.node_indices.iter().map(|&index| SpatialNodeIndex(index)))
        .chain(tree.transforms_in_motion().iter().map(|in_motion| in_motion.node))
        .filter(move |&node| is_root(node))
}

/// Per spatial node, whether it is or is under a node whose transform the compositor animates or is in motion that
/// `is_root` takes, or empty where it takes none.
pub(crate) fn spatial_nodes_under_transform_animations(
    tree: &VisualContextTree,
    is_root: impl Fn(SpatialNodeIndex) -> bool,
) -> Vec<bool> {
    let roots: Vec<SpatialNodeIndex> = roots_of_transform_animations(tree, is_root).collect();
    if roots.is_empty() {
        return Vec::new();
    }
    tree.spatial_nodes_in_subtrees_of(&roots)
}

fn matrix_of_operations(operations: &[VisualAnimationTransformOperation]) -> FloatMatrix4x4 {
    operations.iter().fold(FloatMatrix4x4::identity(), |matrix, operation| {
        matrix.multiplied(operation.to_matrix())
    })
}

fn transform_keyframe_matrices(animation: &VisualAnimation) -> impl Iterator<Item = FloatMatrix4x4> + '_ {
    animation.keyframes.iter().filter_map(|keyframe| match &keyframe.value {
        VisualAnimationValue::Transform(operations) => Some(matrix_of_operations(operations)),
        _ => None,
    })
}

/// Whether every sample of a transform animation keeps what it transforms in the plane, so that its samples are 2D
/// affine. A sample interpolates the values of each operation of two keyframes, so each operation has to stay in the
/// plane at every keyframe, and a rotation out of the plane has to keep its angle, as one between two angles that stay
/// in the plane can leave it.
pub fn transform_animation_stays_in_plane(animation: &VisualAnimation) -> bool {
    transform_operations_of_keyframes(animation)
        .is_some_and(|operations_of_keyframes| transform_operations_stay_in_plane(&operations_of_keyframes))
}

// None for an animation with a keyframe that holds no transform.
fn transform_operations_of_keyframes(animation: &VisualAnimation) -> Option<Vec<&[VisualAnimationTransformOperation]>> {
    animation
        .keyframes
        .iter()
        .map(|keyframe| match &keyframe.value {
            VisualAnimationValue::Transform(operations) => Some(operations.as_slice()),
            _ => None,
        })
        .collect()
}

fn transform_operations_stay_in_plane(operations_of_keyframes: &[&[VisualAnimationTransformOperation]]) -> bool {
    use FfiVisualAnimationTransformOperationKind as Kind;
    let each_operation_stays_in_plane = operations_of_keyframes
        .iter()
        .flat_map(|operations| operations.iter())
        .all(|operation| operation.to_matrix().is_2d_affine());
    let each_rotation_out_of_plane_keeps_its_angle = operations_of_keyframes.windows(2).all(|pair| {
        pair[0]
            .iter()
            .zip(pair[1])
            .all(|(from, to)| !matches!(from.kind, Kind::RotateX | Kind::RotateY) || from.values() == to.values())
    });
    each_operation_stays_in_plane && each_rotation_out_of_plane_keeps_its_angle
}

/// Per spatial node of the tree, how many times at most the transforms from the node's space to the viewport scale
/// lengths along either axis at the keyframes of the transform animations that the compositor runs above it, as
/// `raster_scale_of` takes them, or none for a node under no such animation. Empty for a tree without transform
/// animations. `to_viewport_matrix` gives a node's matrix as the tree has it now. Each transform below the topmost
/// animation multiplies the bound by the most it scales, so the bound is infinite where one of them or an animation
/// leaves the plane.
pub fn largest_scales_under_transform_animations(
    tree: &VisualContextTree,
    to_viewport_matrix: impl Fn(SpatialNodeIndex) -> FloatMatrix4x4,
) -> Vec<Option<f32>> {
    let mut largest_scale_of_samples_at_node: Vec<Option<f32>> = Vec::new();
    for animation in transform_animations_of(tree) {
        let largest_scale = if transform_animation_stays_in_plane(animation) {
            transform_keyframe_matrices(animation)
                .map(largest_axis_scale)
                .fold(0.0f32, f32::max)
        } else {
            f32::INFINITY
        };
        for &node_index in &animation.node_indices {
            let Some(node) = tree.spatial_nodes.get(node_index as usize) else {
                continue;
            };
            if !matches!(node.data, SpatialData::Transform(_)) {
                continue;
            }
            if largest_scale_of_samples_at_node.is_empty() {
                largest_scale_of_samples_at_node = vec![None; tree.spatial_nodes.len()];
            }
            let slot = &mut largest_scale_of_samples_at_node[node_index as usize];
            *slot = Some(slot.map_or(largest_scale, |other| other.max(largest_scale)));
        }
    }
    if largest_scale_of_samples_at_node.is_empty() {
        return largest_scale_of_samples_at_node;
    }
    let mut largest_scales: Vec<Option<f32>> = vec![None; tree.spatial_nodes.len()];
    for index in tree.spatial_dependency_order() {
        if index == VISUAL_VIEWPORT_NODE_INDEX.0 {
            continue;
        }
        let node = SpatialNodeIndex(index);
        let parent = tree.spatial_nodes[index as usize].parent;
        let largest_scale_above = largest_scales[parent.0 as usize];
        largest_scales[index as usize] = match (largest_scale_of_samples_at_node[index as usize], largest_scale_above) {
            (Some(largest_scale_of_samples), Some(largest_scale_above)) => {
                Some(largest_scale_above * largest_scale_of_samples)
            }
            (Some(largest_scale_of_samples), None) => {
                let matrix_above = to_viewport_matrix(parent).flattened();
                Some(if matrix_above.is_2d_affine() {
                    largest_axis_scale(matrix_above) * largest_scale_of_samples
                } else {
                    f32::INFINITY
                })
            }
            (None, Some(largest_scale_above)) => {
                let local_matrix = tree.local_transform(node, &[]).matrix;
                Some(if local_matrix.is_2d_affine() {
                    largest_scale_above * largest_axis_scale(local_matrix)
                } else {
                    f32::INFINITY
                })
            }
            (None, None) => None,
        };
    }
    largest_scales
}

pub(crate) fn matrix_from_root_to_node_space(tree: &VisualContextTree, node: SpatialNodeIndex) -> FloatMatrix4x4 {
    let mut chain = Vec::new();
    let mut index = node;
    loop {
        chain.push(index);
        if index == VISUAL_VIEWPORT_NODE_INDEX {
            break;
        }
        index = tree.spatial_nodes[index.0 as usize].parent;
    }
    chain.iter().rev().fold(FloatMatrix4x4::identity(), |matrix, &index| {
        tree.local_transform(index, &[]).applied_to(matrix)
    })
}

/// The scale content under `anchor` is rastered at: as far as its parent scales it times the largest scale any of its
/// keyframes reach, so that the content stays as sharp as a direct raster at the largest, rounded so that samples
/// of one animation share it.
pub(crate) fn raster_scale_of(tree: &VisualContextTree, anchor: SpatialNodeIndex) -> f32 {
    let parent_scale = largest_axis_scale(matrix_from_root_to_node_space(
        tree,
        tree.spatial_nodes[anchor.0 as usize].parent,
    ));
    let largest_keyframe_scale = transform_animations_of(tree)
        .filter(|animation| animation.node_indices.contains(&anchor.0))
        .flat_map(transform_keyframe_matrices)
        .map(largest_axis_scale)
        .chain(
            tree.transform_in_motion_of(anchor)
                .map(|in_motion| in_motion.largest_scale),
        )
        .fold(0.0f32, f32::max);
    let scale_at_largest_keyframe = parent_scale * largest_keyframe_scale;
    if !parent_scale.is_finite() || scale_at_largest_keyframe.is_nan() {
        return 1.0;
    }
    // A parent that scales content down far enough puts the largest scale below the smallest one, which then wins.
    let largest_raster_scale = (parent_scale * LARGEST_RASTER_SCALE_PAST_PARENT_SCALE).max(SMALLEST_RASTER_SCALE);
    let raster_scale = scale_at_largest_keyframe
        .max(SMALLEST_RASTER_SCALE)
        .min(largest_raster_scale);
    if !raster_scale.is_finite() {
        return 1.0;
    }
    ((raster_scale * RASTER_SCALE_STEPS_PER_UNIT).round() / RASTER_SCALE_STEPS_PER_UNIT).max(SMALLEST_RASTER_SCALE)
}

fn effect_reads_what_is_below_it(data: &EffectNodeData) -> bool {
    match data {
        EffectNodeData::Effects(effects) => {
            effects.backdrop_filter.is_some()
                || effects.blend_mode != libgfx_rust::CompositingAndBlendingOperator::Normal
        }
        EffectNodeData::Mask(mask) => mask.masks_backdrop,
        _ => false,
    }
}

/// The spatial nodes whose transform the compositor animates or is in motion that get raster spaces of their own, as
/// the tree alone decides: the outermost of them, whose animations stay in the plane, under 2D affine transforms,
/// holding no effect that reads the root group and no part of a 3D sorting context, in tree order up to as many of each
/// kind as get one.
pub fn animated_transform_anchors(tree: &VisualContextTree) -> Vec<SpatialNodeIndex> {
    let nodes_in_motion: Vec<SpatialNodeIndex> = tree
        .transforms_in_motion()
        .iter()
        .map(|in_motion| in_motion.node)
        .collect();
    anchors_among_animated_transforms_and(tree, &nodes_in_motion, MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION)
}

/// Those of `nodes` that would get raster spaces of their own if their transforms were in motion and there were enough
/// spaces, that would keep none from a node whose transform the compositor animates, and that hold no effect that reads
/// what is below it, as no layer that moves on its own can hold one that reads past what moves with it.
pub fn nodes_that_can_anchor_spaces_in_motion(
    tree: &VisualContextTree,
    nodes: &[SpatialNodeIndex],
) -> Vec<SpatialNodeIndex> {
    let animated_nodes = transform_animations_of(tree)
        .flat_map(|animation| &animation.node_indices)
        .map(|&index| SpatialNodeIndex(index));
    let nodes_of_readers = tree
        .effect_nodes
        .iter()
        .filter(|effect| effect_reads_what_is_below_it(&effect.data))
        .map(|effect| effect.spatial);
    let mut holds_node_that_cannot_move_along = vec![false; tree.spatial_nodes.len()];
    for mut node in animated_nodes.chain(nodes_of_readers) {
        while let Some(holds) = holds_node_that_cannot_move_along.get_mut(node.0 as usize)
            && !std::mem::replace(holds, true)
        {
            node = tree.spatial_nodes[node.0 as usize].parent;
        }
    }
    let nodes: Vec<SpatialNodeIndex> = nodes
        .iter()
        .copied()
        .filter(|node| !holds_node_that_cannot_move_along[node.0 as usize])
        .collect();
    let mut anchors = anchors_among_animated_transforms_and(tree, &nodes, usize::MAX);
    anchors.retain(|anchor| nodes.contains(anchor));
    anchors
}

fn anchors_among_animated_transforms_and(
    tree: &VisualContextTree,
    nodes_in_motion: &[SpatialNodeIndex],
    maximum_count_of_anchors_in_motion: usize,
) -> Vec<SpatialNodeIndex> {
    let mut is_animated_by_spatial_index = vec![false; tree.spatial_nodes.len()];
    let mut is_in_motion_by_spatial_index = vec![false; tree.spatial_nodes.len()];
    for node in nodes_in_motion {
        is_animated_by_spatial_index[node.0 as usize] = true;
        is_in_motion_by_spatial_index[node.0 as usize] = true;
    }
    let mut stays_in_plane_by_spatial_index = vec![true; tree.spatial_nodes.len()];
    for animation in transform_animations_of(tree) {
        let stays_in_plane = transform_animation_stays_in_plane(animation);
        for &node_index in &animation.node_indices {
            let Some(is_animated) = is_animated_by_spatial_index.get_mut(node_index as usize) else {
                continue;
            };
            *is_animated = true;
            is_in_motion_by_spatial_index[node_index as usize] = false;
            stays_in_plane_by_spatial_index[node_index as usize] &= stays_in_plane;
        }
    }
    if !is_animated_by_spatial_index.contains(&true) {
        return Vec::new();
    }
    let mut chain_below_viewport_holds_animated_node = ValuesFoldedDownSpatialChains::<bool>::new();
    let mut matrices_from_root_to_node_spaces = ValuesFoldedDownSpatialChains::<FloatMatrix4x4>::new();
    let matrix_from_root_to_viewport_node_space = tree
        .local_transform(VISUAL_VIEWPORT_NODE_INDEX, &[])
        .applied_to(FloatMatrix4x4::identity());
    let mut subtrees_that_keep_nodes_from_anchoring_spaces = None;
    let mut anchors = Vec::new();
    let (mut animated_anchor_count, mut anchor_in_motion_count) = (0, 0);
    for (index, node) in tree.spatial_nodes.iter().enumerate() {
        let (anchor_count_of_kind, maximum_anchor_count_of_kind) = if is_in_motion_by_spatial_index[index] {
            (&mut anchor_in_motion_count, maximum_count_of_anchors_in_motion)
        } else {
            (&mut animated_anchor_count, MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT)
        };
        let anchor = SpatialNodeIndex(index as u32);
        if *anchor_count_of_kind == maximum_anchor_count_of_kind
            || !is_animated_by_spatial_index[index]
            || !stays_in_plane_by_spatial_index[index]
            || !matches!(node.data, SpatialData::Transform(_))
        {
            continue;
        }
        let is_outermost = node.parent == VISUAL_VIEWPORT_NODE_INDEX
            || chain_below_viewport_holds_animated_node.value_of(
                tree,
                node.parent,
                false,
                |node, chain_above_holds| chain_above_holds || is_animated_by_spatial_index[node.0 as usize],
            ) == Some(false);
        if !is_outermost {
            continue;
        }
        let is_under_2d_affine_transforms = matrices_from_root_to_node_spaces
            .value_of(
                tree,
                node.parent,
                matrix_from_root_to_viewport_node_space,
                |node, matrix_from_root_to_parent_space| {
                    tree.local_transform(node, &[])
                        .applied_to(matrix_from_root_to_parent_space)
                },
            )
            .is_some_and(|matrix| matrix.is_2d_affine());
        if !is_under_2d_affine_transforms {
            continue;
        }
        let subtrees = subtrees_that_keep_nodes_from_anchoring_spaces
            .get_or_insert_with(|| SubtreesThatKeepNodesFromAnchoringSpaces::of(tree));
        if subtrees.touch_sorting_context_by_spatial_index[index]
            || subtrees.hold_effect_reading_root_group_by_spatial_index[index]
        {
            continue;
        }
        *anchor_count_of_kind += 1;
        anchors.push(anchor);
    }
    anchors
}

// Per spatial node, whether its subtree holds part of a 3D sorting context, and whether it holds an effect that reads
// the root group, which rasters of a space of its own would not hold. An effect that reads a group isolated inside the
// subtree reads only what moves with it.
struct SubtreesThatKeepNodesFromAnchoringSpaces {
    touch_sorting_context_by_spatial_index: Vec<bool>,
    hold_effect_reading_root_group_by_spatial_index: Vec<bool>,
}

impl SubtreesThatKeepNodesFromAnchoringSpaces {
    fn of(tree: &VisualContextTree) -> Self {
        let mut touch_sorting_context_by_spatial_index: Vec<bool> = tree
            .roots_of_contexts_sorting_planes_by_depth()
            .iter()
            .map(Option::is_some)
            .collect();
        let mut hold_effect_reading_root_group_by_spatial_index = vec![false; tree.spatial_nodes.len()];
        for effect_node in &tree.effect_nodes {
            let reads_root_group = effect_reads_what_is_below_it(&effect_node.data)
                && tree.content_under_effect_composites_into_root_group(effect_node.parent);
            if reads_root_group
                && let Some(holds) =
                    hold_effect_reading_root_group_by_spatial_index.get_mut(effect_node.spatial.0 as usize)
            {
                *holds = true;
            }
        }
        let mut live_nodes_parents_first = Vec::with_capacity(tree.spatial_nodes.len());
        tree.visit_spatial_nodes_parents_first(|index| live_nodes_parents_first.push(index));
        for &index in live_nodes_parents_first.iter().rev() {
            if index == VISUAL_VIEWPORT_NODE_INDEX.0 as usize {
                continue;
            }
            let parent = tree.spatial_nodes[index].parent.0 as usize;
            touch_sorting_context_by_spatial_index[parent] |= touch_sorting_context_by_spatial_index[index];
            hold_effect_reading_root_group_by_spatial_index[parent] |=
                hold_effect_reading_root_group_by_spatial_index[index];
        }
        Self {
            touch_sorting_context_by_spatial_index,
            hold_effect_reading_root_group_by_spatial_index,
        }
    }
}

/// Whether an effect reads what is below it: it blends with it, or filters it as its backdrop.
pub fn effect_reads_below_it(tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
    effect_reads_what_is_below_it(&tree.effect_nodes[effect.0 as usize].data)
}

#[derive(Clone, Copy)]
struct ValueRange {
    lowest: f64,
    highest: f64,
}

impl ValueRange {
    fn of(value: f32) -> Self {
        Self {
            lowest: f64::from(value),
            highest: f64::from(value),
        }
    }

    fn widened_to(self, value: f32) -> Self {
        self.united(Self::of(value))
    }

    fn united(self, other: Self) -> Self {
        Self {
            lowest: self.lowest.min(other.lowest),
            highest: self.highest.max(other.highest),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            lowest: self.lowest + other.lowest,
            highest: self.highest + other.highest,
        }
    }

    fn times(self, other: Self) -> Self {
        let products = [
            self.lowest * other.lowest,
            self.lowest * other.highest,
            self.highest * other.lowest,
            self.highest * other.highest,
        ];
        Self {
            lowest: products.iter().copied().fold(f64::INFINITY, f64::min),
            highest: products.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        }
    }

    /// The tangents of the angles of the range, or none where the tangent has no bound over it.
    fn tangents(self) -> Option<Self> {
        let half_turns_before = |angle: f64| ((angle - std::f64::consts::FRAC_PI_2) / std::f64::consts::PI).floor();
        if half_turns_before(self.lowest) != half_turns_before(self.highest) {
            return None;
        }
        let tangents = Self {
            lowest: ak::math::tan(self.lowest),
            highest: ak::math::tan(self.highest),
        };
        (tangents.lowest <= tangents.highest).then_some(tangents)
    }
}

/// What a 2D operation can do to points, over the values the samples of its animation give it.
#[derive(Clone, Copy)]
enum SweptOperation {
    Translate {
        x: ValueRange,
        y: ValueRange,
    },
    Scale {
        x: ValueRange,
        y: ValueRange,
    },
    Rotate,
    Skew {
        tangent_of_x_angle: ValueRange,
        tangent_of_y_angle: ValueRange,
    },
    /// The entries of the matrix, in the order of an `AffineTransform`.
    Affine([ValueRange; 6]),
    KeepsPointsInPlace,
}

impl SweptOperation {
    fn of_transform_in_motion(in_motion: &TransformInMotion) -> Self {
        Self::Affine(std::array::from_fn(|entry| ValueRange {
            lowest: f64::from(in_motion.lowest_entries[entry]),
            highest: f64::from(in_motion.highest_entries[entry]),
        }))
    }
}

type ValueRangesOfOperation = [ValueRange; MAXIMUM_TRANSFORM_OPERATION_VALUE_COUNT];

// The lowest and highest value each value of each operation takes at a sample. A sample takes the keyframes around the
// progress the easing of the animation gives, where progress before the first keyframe goes on from the first two and
// progress past the last one from the last two, and takes each value as far from the first of the two towards the
// second as the easing of the first says, which can be before the first or past the second.
fn value_ranges_of_operations(
    animation: &VisualAnimation,
    operations_of_keyframes: &[&[VisualAnimationTransformOperation]],
) -> Option<Vec<ValueRangesOfOperation>> {
    let operation_count = operations_of_keyframes.first()?.len();
    if operations_of_keyframes
        .iter()
        .any(|operations| operations.len() != operation_count)
    {
        return None;
    }
    let mut value_ranges: Vec<ValueRangesOfOperation> = operations_of_keyframes[0]
        .iter()
        .map(|operation| operation.values_padded_with_zeros().map(ValueRange::of))
        .collect();
    let (lowest_progress, highest_progress) = animation.easing.output_range_over(0.0, 1.0);
    let last_interval = animation.keyframes.len().checked_sub(2)?;
    for (interval, keyframes) in animation.keyframes.windows(2).enumerate() {
        let (from, to) = (&keyframes[0], &keyframes[1]);
        let interval_width = to.offset - from.offset;
        let lowest_progress_in_interval = if interval == 0 {
            ((lowest_progress - from.offset) / interval_width).min(0.0)
        } else {
            0.0
        };
        let highest_progress_in_interval = if interval == last_interval {
            ((highest_progress - from.offset) / interval_width).max(1.0)
        } else {
            1.0
        };
        let (lowest_eased_progress, highest_eased_progress) = from
            .easing
            .output_range_over(lowest_progress_in_interval, highest_progress_in_interval);
        if !lowest_eased_progress.is_finite() || !highest_eased_progress.is_finite() {
            return None;
        }
        for (value_ranges_of_operation, (from, to)) in value_ranges.iter_mut().zip(
            operations_of_keyframes[interval]
                .iter()
                .zip(operations_of_keyframes[interval + 1]),
        ) {
            if from.kind != to.kind {
                return None;
            }
            for ((value_range, from), to) in value_ranges_of_operation
                .iter_mut()
                .zip(from.values_padded_with_zeros())
                .zip(to.values_padded_with_zeros())
            {
                for progress in [0.0, 1.0, lowest_eased_progress, highest_eased_progress] {
                    *value_range = value_range.widened_to(interpolate_f32(from, to, progress));
                }
            }
        }
    }
    Some(value_ranges)
}

// None for an animation that can turn what it transforms out of the plane, or skew it without bound.
fn swept_operations_of(animation: &VisualAnimation) -> Option<Vec<SweptOperation>> {
    use FfiVisualAnimationTransformOperationKind as Kind;
    let operations_of_keyframes = transform_operations_of_keyframes(animation)?;
    if !transform_operations_stay_in_plane(&operations_of_keyframes) {
        return None;
    }
    let (unmoved, unscaled) = (ValueRange::of(0.0), ValueRange::of(1.0));
    value_ranges_of_operations(animation, &operations_of_keyframes)?
        .into_iter()
        .zip(*operations_of_keyframes.first()?)
        .map(|([first, second, _], operation)| {
            let takes_one_value = operation.values().len() == 1;
            Some(match operation.kind {
                Kind::Translate | Kind::Translate3d => SweptOperation::Translate { x: first, y: second },
                Kind::TranslateX => SweptOperation::Translate { x: first, y: unmoved },
                Kind::TranslateY => SweptOperation::Translate { x: unmoved, y: first },
                Kind::Scale if takes_one_value => SweptOperation::Scale { x: first, y: first },
                Kind::Scale | Kind::Scale3d => SweptOperation::Scale { x: first, y: second },
                Kind::ScaleX => SweptOperation::Scale { x: first, y: unscaled },
                Kind::ScaleY => SweptOperation::Scale { x: unscaled, y: first },
                Kind::Rotate | Kind::RotateZ => SweptOperation::Rotate,
                Kind::Skew => SweptOperation::Skew {
                    tangent_of_x_angle: first.tangents()?,
                    tangent_of_y_angle: second.tangents()?,
                },
                Kind::SkewX => SweptOperation::Skew {
                    tangent_of_x_angle: first.tangents()?,
                    tangent_of_y_angle: unmoved,
                },
                Kind::SkewY => SweptOperation::Skew {
                    tangent_of_x_angle: unmoved,
                    tangent_of_y_angle: first.tangents()?,
                },
                // An animation that stays in the plane keeps these at the values that leave every point in place.
                Kind::TranslateZ | Kind::ScaleZ | Kind::RotateX | Kind::RotateY => SweptOperation::KeepsPointsInPlace,
            })
        })
        .collect()
}

/// Where content can show, as the lowest and highest coordinate on each axis. A sweep that takes content very far from
/// where it ends has one edge near the viewport and one far from it, which a rect cannot hold: adding its width to its
/// far edge loses the near one.
#[derive(Clone, Copy)]
pub struct SweptBounds {
    x: ValueRange,
    y: ValueRange,
}

impl SweptBounds {
    fn of(rect: FloatRect) -> Self {
        let from_start_over = |start: f32, length: f32| ValueRange {
            lowest: f64::from(start),
            highest: f64::from(start) + f64::from(length),
        };
        Self {
            x: from_start_over(rect.x, rect.width),
            y: from_start_over(rect.y, rect.height),
        }
    }

    fn if_finite(self) -> Option<Self> {
        [self.x.lowest, self.x.highest, self.y.lowest, self.y.highest]
            .iter()
            .all(|edge| edge.is_finite())
            .then_some(self)
    }

    fn translated(self, x: f32, y: f32) -> Self {
        Self {
            x: self.x.plus(ValueRange::of(x)),
            y: self.y.plus(ValueRange::of(y)),
        }
    }

    fn united(self, other: Self) -> Self {
        Self {
            x: self.x.united(other.x),
            y: self.y.united(other.y),
        }
    }

    /// The bounds of where `matrix` puts the content, or none where it takes the content out of the plane or the bounds
    /// are not finite.
    pub fn mapped_through(self, matrix: FloatMatrix4x4) -> Option<Self> {
        if !matrix.is_2d_affine() {
            return None;
        }
        let transform = matrix.extract_2d_affine();
        let times = |range: ValueRange, factor: f32| range.times(ValueRange::of(factor));
        Self {
            x: times(self.x, transform.a())
                .plus(times(self.y, transform.c()))
                .plus(ValueRange::of(transform.e())),
            y: times(self.x, transform.b())
                .plus(times(self.y, transform.d()))
                .plus(ValueRange::of(transform.f())),
        }
        .if_finite()
    }

    /// The device pixels the bounds touch, of those within the limit of extents.
    pub fn enclosing_int_rect_within_extent_limit(self) -> IntRect {
        let limit = f64::from(EXTENT_LIMIT_IN_DEVICE_PIXELS);
        let within_limit = |edge: f64| edge.clamp(-limit, limit) as i32;
        let (left, right) = (within_limit(self.x.lowest.floor()), within_limit(self.x.highest.ceil()));
        let (top, bottom) = (within_limit(self.y.lowest.floor()), within_limit(self.y.highest.ceil()));
        IntRect::new(left, top, right - left, bottom - top)
    }
}

fn swept_through(operation: SweptOperation, SweptBounds { x, y }: SweptBounds) -> SweptBounds {
    let (x, y) = match operation {
        SweptOperation::Translate {
            x: translation_x,
            y: translation_y,
        } => (x.plus(translation_x), y.plus(translation_y)),
        SweptOperation::Scale { x: scale_x, y: scale_y } => (x.times(scale_x), y.times(scale_y)),
        SweptOperation::Rotate => {
            let radius = [
                (x.lowest, y.lowest),
                (x.highest, y.lowest),
                (x.lowest, y.highest),
                (x.highest, y.highest),
            ]
            .iter()
            .map(|&(corner_x, corner_y)| (corner_x * corner_x + corner_y * corner_y).sqrt())
            .fold(0.0f64, f64::max);
            let within_radius = ValueRange {
                lowest: -radius,
                highest: radius,
            };
            (within_radius, within_radius)
        }
        SweptOperation::Skew {
            tangent_of_x_angle,
            tangent_of_y_angle,
        } => (x.plus(y.times(tangent_of_x_angle)), y.plus(x.times(tangent_of_y_angle))),
        SweptOperation::Affine([a, b, c, d, e, f]) => {
            (x.times(a).plus(y.times(c)).plus(e), x.times(b).plus(y.times(d)).plus(f))
        }
        SweptOperation::KeepsPointsInPlace => (x, y),
    };
    SweptBounds { x, y }
}

/// How far the transform animations of a tree can take the content of each node they animate, worked out once for the
/// questions a plan asks.
pub struct SweepsOfTransformAnimations {
    // Per animated node, the operations of each of its animations, or none for an animation that can take content
    // anywhere.
    swept_operations_of_animations_by_spatial_index: HashMap<u32, Vec<Option<Vec<SweptOperation>>>>,
    swept_matrix_in_motion_by_spatial_index: HashMap<u32, SweptOperation>,
}

// The nearest node at or above `node` that `takes_node` takes, where nothing but transforms and backface visibility
// nodes lies below it, as a sweep passes no other node.
fn nearest_node_taken_above_nothing_but_transforms(
    tree: &VisualContextTree,
    mut node: SpatialNodeIndex,
    takes_node: impl Fn(SpatialNodeIndex) -> bool,
) -> Option<SpatialNodeIndex> {
    let mut nodes_left_to_pass = tree.spatial_nodes.len();
    while !takes_node(node) {
        if node == VISUAL_VIEWPORT_NODE_INDEX || nodes_left_to_pass == 0 {
            return None;
        }
        nodes_left_to_pass -= 1;
        let spatial_node = tree.spatial_nodes.get(node.0 as usize)?;
        if !matches!(
            spatial_node.data,
            SpatialData::Transform(_) | SpatialData::BackfaceVisibility(_)
        ) {
            return None;
        }
        node = spatial_node.parent;
    }
    Some(node)
}

impl SweepsOfTransformAnimations {
    pub fn of(tree: &VisualContextTree) -> Self {
        let mut swept_operations_of_animations_by_spatial_index: HashMap<u32, Vec<Option<Vec<SweptOperation>>>> =
            HashMap::new();
        for animation in transform_animations_of(tree) {
            let swept_operations = swept_operations_of(animation);
            for &node_index in &animation.node_indices {
                swept_operations_of_animations_by_spatial_index
                    .entry(node_index)
                    .or_default()
                    .push(swept_operations.clone());
            }
        }
        Self {
            swept_operations_of_animations_by_spatial_index,
            swept_matrix_in_motion_by_spatial_index: tree
                .transforms_in_motion()
                .iter()
                .map(|in_motion| (in_motion.node.0, SweptOperation::of_transform_in_motion(in_motion)))
                .collect(),
        }
    }

    // Where content within `content_bounds`, in the coordinates of the content of the node of `transform`, can show in
    // those of the node's parent: where the tree holds it, wherever a sample of an animation of the node takes it, and
    // wherever its transform can be while it is in motion.
    // None where that cannot be bounded.
    fn swept_bounds_in_parent(
        &self,
        node: SpatialNodeIndex,
        transform: &TransformData,
        content_bounds: SweptBounds,
    ) -> Option<SweptBounds> {
        let mut bounds = content_bounds.mapped_through(transform.matrix_including_origin())?;
        if let Some(&swept_matrix) = self.swept_matrix_in_motion_by_spatial_index.get(&node.0) {
            bounds = bounds.united(swept_through(swept_matrix, content_bounds).if_finite()?);
        }
        let Some(swept_operations_of_animations) = self.swept_operations_of_animations_by_spatial_index.get(&node.0)
        else {
            return Some(bounds);
        };
        let (origin, position) = (transform.origin, transform.position);
        let content_bounds_around_origin = content_bounds.translated(-origin.x, -origin.y);
        for swept_operations in swept_operations_of_animations {
            let swept_around_origin = swept_operations
                .as_ref()?
                .iter()
                .rev()
                .try_fold(content_bounds_around_origin, |swept, &operation| {
                    swept_through(operation, swept).if_finite()
                })?;
            bounds = bounds
                .united(swept_around_origin.translated(position.x as f32 + origin.x, position.y as f32 + origin.y));
        }
        Some(bounds)
    }

    /// Where content within `content_rect`, in the coordinates of the content of `node`, can show in the coordinates of
    /// the content of the nearest node at or above `node` that `takes_node` takes, with that node, wherever the samples
    /// of the transform animations of the nodes below it take the content. None where that cannot be bounded: an
    /// animation turns the content out of the plane or skews it without bound, or something other than 2D affine
    /// transforms lies below the node taken.
    pub fn swept_bounds_at_nearest_node(
        &self,
        tree: &VisualContextTree,
        node: SpatialNodeIndex,
        content_rect: FloatRect,
        takes_node: impl Fn(SpatialNodeIndex) -> bool,
    ) -> Option<(SpatialNodeIndex, SweptBounds)> {
        // Most content that moves is moved by something a sweep does not pass, so nothing is mapped before that is
        // known.
        let node_taken = nearest_node_taken_above_nothing_but_transforms(tree, node, takes_node)?;
        let mut bounds = SweptBounds::of(content_rect).if_finite()?;
        let mut node_below_node_taken = node;
        while node_below_node_taken != node_taken {
            let spatial_node = &tree.spatial_nodes[node_below_node_taken.0 as usize];
            if let SpatialData::Transform(transform) = &spatial_node.data {
                bounds = self.swept_bounds_in_parent(node_below_node_taken, transform, bounds)?;
            }
            node_below_node_taken = spatial_node.parent;
        }
        Some((node_taken, bounds))
    }
}
