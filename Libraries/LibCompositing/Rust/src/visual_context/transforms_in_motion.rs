/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The transforms of a tree that its page keeps changing, as a script that animates an element through its style does.
//! A plan of layers made under the tree holds for every value of such a transform within its bounds, as it holds for
//! every sample of a transform that the compositor animates.

use super::{SpatialData, SpatialNodeIndex, TransformData, VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree};
use crate::visual_animation::VisualAnimationSample;
use libgfx_rust::{AffineTransform, FloatMatrix4x4};
use std::sync::Arc;

const ENTRY_COUNT: usize = 6;
const FIRST_TRANSLATION_ENTRY: usize = 4;
const LEAST_SLACK_OF_TRANSLATION_IN_DEVICE_PIXELS: f32 = 64.0;
const LEAST_SLACK_OF_LINEAR_ENTRY: f32 = 0.25;
const SCALE_STEP_PAST_NATURAL_SIZE: f32 = 1.25;
const SMALLEST_LARGEST_SCALE: f32 = 1.0 / 64.0;
const SMALLEST_SHARE_OF_LARGEST_SCALE: f32 = 0.4;
const SCALE_TOLERANCE: f32 = 1.001;

/// The largest factor a 2D affine matrix scales lengths along either axis by.
pub(crate) fn largest_axis_scale(matrix: FloatMatrix4x4) -> f32 {
    let affine = matrix.extract_2d_affine();
    let x_axis_scale = (affine.a() * affine.a() + affine.b() * affine.b()).sqrt();
    let y_axis_scale = (affine.c() * affine.c() + affine.d() * affine.d()).sqrt();
    x_axis_scale.max(y_axis_scale)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformInMotion {
    pub node: SpatialNodeIndex,
    /// The bounds of each entry of the matrix that takes the content of the node to its parent.
    pub lowest_entries: [f32; ENTRY_COUNT],
    pub highest_entries: [f32; ENTRY_COUNT],
    /// The scale content is rastered at, relative to the parent of the node.
    pub largest_scale: f32,
}

fn affine_matrix_to_parent(transform: &TransformData) -> Option<(AffineTransform, f32)> {
    let matrix = transform.matrix_including_origin();
    if !matrix.is_2d_affine() || transform.sorting_context_root_index.is_some() {
        return None;
    }
    let affine = matrix.extract_2d_affine();
    affine
        .values
        .iter()
        .all(|entry| entry.is_finite())
        .then(|| (affine, largest_axis_scale(matrix)))
}

// The scale moves in steps from the natural size, so that content that grows or shrinks is rastered anew a few times.
fn largest_scale_with_room_to_grow(scale: f32) -> f32 {
    let mut largest_scale = 1.0;
    while largest_scale * SCALE_TOLERANCE < scale {
        largest_scale *= SCALE_STEP_PAST_NATURAL_SIZE;
    }
    while largest_scale > SMALLEST_LARGEST_SCALE && largest_scale / 2.0 * SCALE_TOLERANCE >= scale {
        largest_scale /= 2.0;
    }
    largest_scale
}

impl TransformInMotion {
    /// None for a transform that takes its content out of the plane.
    pub fn starting_at(node: SpatialNodeIndex, transform: &TransformData) -> Option<Self> {
        let (affine, scale) = affine_matrix_to_parent(transform)?;
        let mut in_motion = Self {
            node,
            lowest_entries: affine.values,
            highest_entries: affine.values,
            largest_scale: largest_scale_with_room_to_grow(scale),
        };
        for entry in FIRST_TRANSLATION_ENTRY..ENTRY_COUNT {
            in_motion.lowest_entries[entry] -= LEAST_SLACK_OF_TRANSLATION_IN_DEVICE_PIXELS;
            in_motion.highest_entries[entry] += LEAST_SLACK_OF_TRANSLATION_IN_DEVICE_PIXELS;
        }
        Some(in_motion)
    }

    fn holds_scale(&self, scale: f32) -> bool {
        scale <= self.largest_scale * SCALE_TOLERANCE
            && (scale >= self.largest_scale * SMALLEST_SHARE_OF_LARGEST_SCALE
                || self.largest_scale <= SMALLEST_LARGEST_SCALE)
    }

    pub fn holds(&self, transform: &TransformData) -> bool {
        affine_matrix_to_parent(transform).is_some_and(|(affine, scale)| {
            self.holds_scale(scale)
                && (0..ENTRY_COUNT).all(|entry| {
                    (self.lowest_entries[entry]..=self.highest_entries[entry]).contains(&affine.values[entry])
                })
        })
    }

    /// Bounds that hold `transform` too, or none for a transform that takes its content out of the plane. Each bound
    /// that is passed moves on by as much as the bounds lie apart, so that a transform that keeps moving one way passes
    /// them less and less often.
    pub fn widened_to_hold(&self, transform: &TransformData) -> Option<Self> {
        let (affine, scale) = affine_matrix_to_parent(transform)?;
        let mut widened = *self;
        for (entry, &value) in affine.values.iter().enumerate() {
            let least_slack = if entry < FIRST_TRANSLATION_ENTRY {
                LEAST_SLACK_OF_LINEAR_ENTRY
            } else {
                LEAST_SLACK_OF_TRANSLATION_IN_DEVICE_PIXELS
            };
            let slack = (self.highest_entries[entry] - self.lowest_entries[entry]).max(least_slack);
            if value < self.lowest_entries[entry] {
                widened.lowest_entries[entry] = value - slack;
            }
            if value > self.highest_entries[entry] {
                widened.highest_entries[entry] = value + slack;
            }
        }
        if !self.holds_scale(scale) {
            widened.largest_scale = largest_scale_with_room_to_grow(scale);
        }
        Some(widened)
    }
}

impl VisualContextTree {
    /// In the order of the indices of their nodes.
    pub fn transforms_in_motion(&self) -> &[TransformInMotion] {
        &self.transforms_in_motion
    }

    pub fn transform_in_motion_of(&self, node: SpatialNodeIndex) -> Option<&TransformInMotion> {
        self.transforms_in_motion
            .binary_search_by_key(&node, |in_motion| in_motion.node)
            .ok()
            .map(|position| &self.transforms_in_motion[position])
    }

    pub fn set_transforms_in_motion(&mut self, transforms_in_motion: Arc<[TransformInMotion]>) {
        debug_assert!(transforms_in_motion.is_sorted_by_key(|in_motion| in_motion.node));
        debug_assert!(transforms_in_motion.iter().all(|in_motion| {
            matches!(&self.spatial_nodes[in_motion.node.0 as usize].data,
                SpatialData::Transform(transform) if in_motion.holds(transform))
        }));
        self.transforms_in_motion = transforms_in_motion;
    }

    /// Whether plans of layers made under this tree hold for the tree `published`, which differs from it only in its
    /// visual viewport and in transforms in motion that are within their bounds.
    pub fn plans_hold_for_transforms_of(&self, published: &Self) -> bool {
        debug_assert!(published.transforms_in_motion.is_empty());
        self.has_same_content_but_for_spatial_nodes(published, |node| {
            node == VISUAL_VIEWPORT_NODE_INDEX
                || self.transform_in_motion_of(node).is_some_and(|in_motion| {
                    match [self, published].map(|tree| &tree.spatial_nodes[node.0 as usize].data) {
                        [SpatialData::Transform(planned), SpatialData::Transform(current)] => {
                            let only_moved = TransformData {
                                position: current.position,
                                matrix: current.matrix,
                                origin: current.origin,
                                ..*planned
                            } == *current;
                            only_moved && in_motion.holds(current)
                        }
                        _ => false,
                    }
                })
        })
    }

    /// A copy of the tree, which plans of layers were made under, for a frame: its transforms in motion are as in
    /// `published`, and its nodes carry `samples` of its visual animations, if it has any.
    pub fn with_transforms_in_motion_of_and_samples(
        &self,
        published: &Self,
        samples: Option<&[Option<VisualAnimationSample>]>,
    ) -> Self {
        let mut of_frame = self.clone_to_write_samples_into();
        for in_motion in &*self.transforms_in_motion {
            let node = in_motion.node.0 as usize;
            of_frame.spatial_nodes[node] = published.spatial_nodes[node].clone();
        }
        if let Some(samples) = samples {
            of_frame.write_samples_of_visual_animations(samples);
        }
        of_frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::test_fixtures::transform;
    use libgfx_rust::{FloatRect, rotation_matrix, scale_matrix, translation_matrix};

    const NODE: SpatialNodeIndex = SpatialNodeIndex(1);

    fn moved_by(x: f32) -> TransformData {
        TransformData {
            matrix: translation_matrix(x, 0.0, 0.0),
            ..transform(FloatRect::new(0.0, 0.0, 100.0, 100.0))
        }
    }

    fn scaled_by(scale: f32) -> TransformData {
        TransformData {
            matrix: scale_matrix(scale, scale, 1.0),
            ..transform(FloatRect::new(0.0, 0.0, 100.0, 100.0))
        }
    }

    #[test]
    fn a_transform_that_keeps_moving_one_way_passes_its_bounds_less_and_less_often() {
        let mut in_motion = TransformInMotion::starting_at(NODE, &moved_by(0.0)).unwrap();
        let mut frames_that_passed_bounds = Vec::new();
        for frame in 0..2000 {
            let moved = moved_by(frame as f32 * 3.0);
            if !in_motion.holds(&moved) {
                in_motion = in_motion.widened_to_hold(&moved).unwrap();
                frames_that_passed_bounds.push(frame);
            }
            assert!(in_motion.holds(&moved));
        }
        assert!(frames_that_passed_bounds.len() <= 7, "{frames_that_passed_bounds:?}");
    }

    #[test]
    fn content_that_grows_from_nothing_is_rastered_anew_a_few_times() {
        let mut in_motion = TransformInMotion::starting_at(NODE, &scaled_by(0.0)).unwrap();
        let mut scales = vec![in_motion.largest_scale];
        for step in 0..=100 {
            let scaled = scaled_by(step as f32 / 100.0);
            if !in_motion.holds(&scaled) {
                in_motion = in_motion.widened_to_hold(&scaled).unwrap();
            }
            if scales.last() != Some(&in_motion.largest_scale) {
                scales.push(in_motion.largest_scale);
            }
            assert!(in_motion.holds(&scaled));
        }
        assert_eq!(scales.last(), Some(&1.0));
        assert!(scales.len() <= 7, "{scales:?}");
    }

    #[test]
    fn a_rotation_keeps_the_scale_and_soon_stays_within_its_bounds() {
        let rotated = |degrees: f32| TransformData {
            matrix: rotation_matrix([0.0, 0.0, 1.0], degrees.to_radians()),
            ..transform(FloatRect::default())
        };
        let mut in_motion = TransformInMotion::starting_at(NODE, &rotated(0.0)).unwrap();
        let mut times_bounds_were_passed = 0;
        for degrees in 0..720 {
            let rotated = rotated(degrees as f32);
            if !in_motion.holds(&rotated) {
                in_motion = in_motion.widened_to_hold(&rotated).unwrap();
                times_bounds_were_passed += 1;
            }
        }
        assert_eq!(in_motion.largest_scale, 1.0);
        assert!(times_bounds_were_passed <= 12, "{times_bounds_were_passed}");
    }
}
