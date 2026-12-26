/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The raster spaces at the planes of the 3D rendering contexts that sort their planes by depth: which planes get one,
//! which of them are rastered in their own coordinates and at what scale, and how a frame composites those rasters.

use crate::display_list::animated_transform_spaces::matrix_from_root_to_node_space;
use crate::display_list::commands::SpatialNodeIndex;
use crate::display_list::layers::SpaceToFrame;
use crate::visual_context::world_transforms::MINIMUM_PROJECTION_W;
use crate::visual_context::{SpatialData, VisualContextTree};
use libgfx_rust::{AffineTransform, FloatMatrix4x4, FloatRect, affine_to_matrix};
use std::collections::HashMap;

/// The most planes that get spaces of their own. A context whose planes do not all fit within it gets none, and is
/// placed in the space around it and sorted by depth in each raster of that space.
pub const MAXIMUM_PLANE_SPACE_COUNT: usize = 512;
// A half octave per step, from 1/16 to 4.
const SMALLEST_RASTER_SCALE_STEP: i32 = -8;
const LARGEST_RASTER_SCALE_STEP: i32 = 4;
// A plane magnified this little past a step is rastered at that step, as a perspective far from the plane magnifies its
// near side a little past the scale of its box.
const MAGNIFICATION_A_STEP_TAKES_PAST_ITS_SCALE: f32 = 1.0 + 1.0 / 64.0;

/// The planes of the outermost 3D rendering contexts that sort their planes by depth and of the contexts nested in
/// their planes, each named by the node the content of the plane is drawn in, parents first: the node that establishes
/// a context, and each transformed node that participates in it. An outermost context gets spaces for all of its planes
/// and those of the contexts nested in it while the tree shows one of them in perspective, or the compositor animates
/// one, in tree order as long as they fit within `MAXIMUM_PLANE_SPACE_COUNT`. A context whose planes the tree shows
/// without perspective is kept in the tiles of the space around it, which a scroll moves without drawing them again.
pub fn plane_anchors(tree: &VisualContextTree) -> Vec<SpatialNodeIndex> {
    if !tree.may_sort_planes_by_depth() {
        return Vec::new();
    }
    let roots = tree.roots_of_contexts_sorting_planes_by_depth();
    let contexts = tree.resolve_sorting_contexts();
    let mut planes_of_contexts: Vec<Vec<SpatialNodeIndex>> = Vec::new();
    let mut context_index_by_root: HashMap<u32, usize> = HashMap::new();
    tree.visit_spatial_nodes_parents_first(|index| {
        let node = SpatialNodeIndex(index as u32);
        let Some(root) = roots[index] else {
            return;
        };
        let is_plane = contexts.leaf_by_node.get(index) == Some(&node);
        if !is_plane || !matches!(tree.spatial_nodes[index].data, SpatialData::Transform(_)) {
            return;
        }
        let context_index = *context_index_by_root.entry(root.0).or_insert_with(|| {
            planes_of_contexts.push(Vec::new());
            planes_of_contexts.len() - 1
        });
        planes_of_contexts[context_index].push(node);
    });
    let compositor_animates_a_plane = tree.transform_animation_animates_plane_of_sorting_context();
    let mut anchors = Vec::new();
    for planes in planes_of_contexts {
        let some_plane_is_shown_in_perspective =
            compositor_animates_a_plane || planes.iter().any(|&plane| plane_is_shown_in_perspective(tree, plane));
        if some_plane_is_shown_in_perspective && anchors.len() + planes.len() <= MAXIMUM_PLANE_SPACE_COUNT {
            anchors.extend(planes);
        }
    }
    anchors
}

/// Whether the transforms of the tree from the viewport down to `plane` foreshorten the plane, so that drawing its
/// content takes a matrix with perspective. A half turn leaves terms of about 1e-10 where an exact one leaves zero,
/// which shift nothing by a thousandth of a pixel and count as none.
pub(crate) fn plane_is_shown_in_perspective(tree: &VisualContextTree, plane: SpatialNodeIndex) -> bool {
    let matrix_from_root = matrix_from_root_to_node_space(tree, plane);
    let m = &matrix_from_root.elements;
    m[3][0].abs() + m[3][1].abs() > 1e-7 * m[3][3].abs()
}

fn scale_of_step(step: i32) -> f32 {
    let octaves = step.div_euclid(2);
    let power_of_two = if octaves >= 0 {
        (1u32 << octaves) as f32
    } else {
        1.0 / (1u32 << -octaves) as f32
    };
    if step.rem_euclid(2) == 1 {
        power_of_two * std::f32::consts::SQRT_2
    } else {
        power_of_two
    }
}

fn step_at_or_above(scale: f32) -> i32 {
    (SMALLEST_RASTER_SCALE_STEP..=LARGEST_RASTER_SCALE_STEP)
        .find(|&step| scale_of_step(step) >= scale)
        .unwrap_or(LARGEST_RASTER_SCALE_STEP)
}

/// How many times at most `matrix` magnifies lengths along either axis of the plane at the corners of `rect`, which is
/// most where a plane recedes least, or none where a corner lies behind the eye.
fn largest_magnification_over(matrix: &FloatMatrix4x4, rect: FloatRect) -> Option<f32> {
    let m = &matrix.elements;
    let corners = [
        (rect.x, rect.y),
        (rect.right(), rect.y),
        (rect.x, rect.bottom()),
        (rect.right(), rect.bottom()),
    ];
    let mut largest = 0.0f32;
    for (x, y) in corners {
        let w = m[3][0] * x + m[3][1] * y + m[3][3];
        if w.is_nan() || w <= MINIMUM_PROJECTION_W {
            return None;
        }
        let projected_x = m[0][0] * x + m[0][1] * y + m[0][3];
        let projected_y = m[1][0] * x + m[1][1] * y + m[1][3];
        let w_squared = w * w;
        let along_x = (
            (m[0][0] * w - projected_x * m[3][0]) / w_squared,
            (m[1][0] * w - projected_y * m[3][0]) / w_squared,
        );
        let along_y = (
            (m[0][1] * w - projected_x * m[3][1]) / w_squared,
            (m[1][1] * w - projected_y * m[3][1]) / w_squared,
        );
        let length = |(dx, dy): (f32, f32)| (dx * dx + dy * dy).sqrt();
        largest = largest.max(length(along_x)).max(length(along_y));
    }
    largest.is_finite().then_some(largest)
}

/// The scale the content of `plane` is rastered at where it is rastered in the plane's own coordinates: as far as the
/// tree magnifies the box of the plane in the viewport, rounded up to a step of a half octave unless it is just past
/// one, so that the content stays about as sharp as a direct raster. A plane that was rastered at
/// `earlier_raster_scale` keeps that scale while it is at least the step the plane needs and at most twice it, so that
/// a plane that tilts back and forth is not rastered again for its scale. A plane partly behind the eye keeps its
/// earlier scale, or is rastered at 1.
pub(crate) fn raster_scale_of_plane(
    tree: &VisualContextTree,
    plane: SpatialNodeIndex,
    earlier_raster_scale: Option<f32>,
) -> f32 {
    let box_of_plane = match &tree.spatial_nodes[plane.0 as usize].data {
        SpatialData::Transform(transform) => transform.bounds,
        _ => FloatRect::default(),
    };
    let Some(magnification) = largest_magnification_over(&matrix_from_root_to_node_space(tree, plane), box_of_plane)
    else {
        return earlier_raster_scale.unwrap_or(1.0);
    };
    let needed = scale_of_step(step_at_or_above(
        magnification / MAGNIFICATION_A_STEP_TAKES_PAST_ITS_SCALE,
    ));
    match earlier_raster_scale {
        Some(earlier) if needed <= earlier && earlier <= 2.0 * needed => earlier,
        _ => needed,
    }
}

/// How a frame composites the rasters of a plane that is rastered in its own coordinates, which `raster_to_plane` takes
/// to the coordinates that `plane_to_frame` maps to the frame's pixels: through a 2D affine transform where the frame
/// shows the plane without perspective, and through the matrix otherwise.
pub(crate) fn space_to_frame_of_plane(
    plane_to_frame: FloatMatrix4x4,
    raster_to_plane: AffineTransform,
) -> SpaceToFrame {
    let matrix = plane_to_frame.multiplied(affine_to_matrix(raster_to_plane));
    let m = &matrix.elements;
    let w = m[3][3];
    if m[3][0] == 0.0 && m[3][1] == 0.0 && w != 0.0 && w.is_finite() {
        return SpaceToFrame::Transform(AffineTransform::new(
            m[0][0] / w,
            m[1][0] / w,
            m[0][1] / w,
            m[1][1] / w,
            m[0][3] / w,
            m[1][3] / w,
        ));
    }
    SpaceToFrame::Projective(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visual_context::TransformData;
    use crate::visual_context::test_nodes::transform;
    use libgfx_rust::translation_matrix;

    fn plane(matrix: FloatMatrix4x4, root: SpatialNodeIndex) -> SpatialData {
        SpatialData::Transform(TransformData {
            sorting_context_root_index: Some(root),
            bounds: FloatRect::new(0.0, 0.0, 100.0, 100.0),
            ..transform(matrix)
        })
    }

    fn root_of_context() -> SpatialData {
        SpatialData::Transform(TransformData {
            establishes_sorting_context: true,
            ..transform(FloatMatrix4x4::identity())
        })
    }

    fn with_right_side_nearer_by(scale: f32) -> FloatMatrix4x4 {
        let mut matrix = FloatMatrix4x4::identity();
        matrix.elements[3][0] = (1.0 / scale - 1.0) / 100.0;
        matrix
    }

    #[test]
    fn the_planes_of_a_context_that_sorts_by_depth_and_of_contexts_nested_in_it_get_spaces_parents_first() {
        let mut tree = VisualContextTree::create(transform(FloatMatrix4x4::identity()));
        let root = tree.append_spatial(
            root_of_context(),
            crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX,
        );
        let card = tree.append_spatial(plane(translation_matrix(0.0, 0.0, 10.0), root), root);
        let face = tree.append_spatial(plane(FloatMatrix4x4::identity(), root), card);
        let nested_root = tree.append_spatial(root_of_context(), face);
        let nested_plane = tree.append_spatial(plane(with_right_side_nearer_by(1.1), nested_root), nested_root);
        assert_eq!(plane_anchors(&tree), vec![root, card, face, nested_root, nested_plane]);

        let mut tree_at_rest = VisualContextTree::create(transform(FloatMatrix4x4::identity()));
        let root_at_rest = tree_at_rest.append_spatial(
            root_of_context(),
            crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX,
        );
        tree_at_rest.append_spatial(plane(translation_matrix(0.0, 0.0, 10.0), root_at_rest), root_at_rest);
        assert!(tree_at_rest.may_sort_planes_by_depth());
        assert!(plane_anchors(&tree_at_rest).is_empty());

        let mut flat_tree = VisualContextTree::create(transform(FloatMatrix4x4::identity()));
        let flat_root = flat_tree.append_spatial(
            root_of_context(),
            crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX,
        );
        flat_tree.append_spatial(plane(FloatMatrix4x4::identity(), flat_root), flat_root);
        assert!(plane_anchors(&flat_tree).is_empty());
    }

    #[test]
    fn a_plane_is_rastered_at_the_step_its_magnification_needs_and_keeps_a_scale_up_to_twice_that() {
        let mut tree = VisualContextTree::create(transform(FloatMatrix4x4::identity()));
        let root = tree.append_spatial(
            root_of_context(),
            crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX,
        );
        let at_rest = tree.append_spatial(plane(translation_matrix(0.0, 0.0, 10.0), root), root);
        let magnified = tree.append_spatial(plane(with_right_side_nearer_by(1.1), root), root);
        assert_eq!(raster_scale_of_plane(&tree, at_rest, None), 1.0);
        assert_eq!(raster_scale_of_plane(&tree, magnified, None), std::f32::consts::SQRT_2);
        assert_eq!(
            raster_scale_of_plane(&tree, at_rest, Some(std::f32::consts::SQRT_2)),
            std::f32::consts::SQRT_2
        );
        assert_eq!(raster_scale_of_plane(&tree, at_rest, Some(4.0)), 1.0);
        assert_eq!(
            raster_scale_of_plane(&tree, magnified, Some(1.0)),
            std::f32::consts::SQRT_2
        );
    }

    #[test]
    fn a_frame_composites_a_plane_it_shows_without_perspective_through_a_2d_affine_transform() {
        let at_rest = translation_matrix(10.0, 20.0, 5.0);
        assert_eq!(
            space_to_frame_of_plane(at_rest, AffineTransform::identity().scaled(0.5, 0.5)),
            SpaceToFrame::Transform(AffineTransform::new(0.5, 0.0, 0.0, 0.5, 10.0, 20.0))
        );
        assert!(matches!(
            space_to_frame_of_plane(with_right_side_nearer_by(2.0), AffineTransform::identity()),
            SpaceToFrame::Projective(_)
        ));
    }
}
