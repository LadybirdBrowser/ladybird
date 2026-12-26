/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which transforms of a context are in motion: those the page keeps changing, as a script that animates an element
//! through its style does. Layers are planned with these as nodes that move on their own, so that what they move is
//! rastered once instead of with the page around it at every step.

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::animated_transform_spaces::MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION;
use libcompositing_rust::display_list::commands::SpatialNodeIndex;
use libcompositing_rust::visual_context::{SpatialData, VisualContextTree};
use std::collections::{BTreeMap, VecDeque};

pub const TIME_BETWEEN_CHECKS_OF_TRANSFORMS_IN_MOTION: Duration = Duration::from_milliseconds(500);

/// A transform that is changed once, or a few times in response to input, is not worth a layer.
const COUNT_OF_CHANGES_OF_STEADY_MOTION: usize = 4;
const LONGEST_TIME_THOSE_CHANGES_TAKE: Duration = Duration::from_milliseconds(250);
const LONGEST_TIME_BETWEEN_TWO_OF_THEM: Duration = Duration::from_milliseconds(100);

/// Layers are planned anew, and tiles rastered anew, both as a transform comes into motion and as it comes to rest, so
/// one that comes back into motion soon is kept for twice as long after its next change.
const SHORTEST_TIME_KEPT_AT_REST: Duration = Duration::from_milliseconds(1_000);
const LONGEST_TIME_KEPT_AT_REST: Duration = Duration::from_milliseconds(8_000);
const TIME_REMEMBERED_AFTER_COMING_TO_REST: Duration = Duration::from_milliseconds(10_000);

const SHORTEST_TIME_BETWEEN_CHOICES: Duration = Duration::from_milliseconds(250);

struct ChangingTransform {
    times_of_latest_changes: VecDeque<MonotonicTime>,
    keeps_changing: bool,
    time_kept_at_rest: Duration,
    came_to_rest_at: Option<MonotonicTime>,
}

impl ChangingTransform {
    fn changed_at(now: MonotonicTime) -> Self {
        Self {
            times_of_latest_changes: VecDeque::from([now]),
            keeps_changing: false,
            time_kept_at_rest: SHORTEST_TIME_KEPT_AT_REST,
            came_to_rest_at: None,
        }
    }

    fn latest_change(&self) -> MonotonicTime {
        *self.times_of_latest_changes.back().expect("a transform that changed")
    }

    fn change(&mut self, now: MonotonicTime) {
        if now - self.latest_change() > LONGEST_TIME_BETWEEN_TWO_OF_THEM {
            self.times_of_latest_changes.clear();
        }
        self.times_of_latest_changes.push_back(now);
        if self.times_of_latest_changes.len() > COUNT_OF_CHANGES_OF_STEADY_MOTION {
            self.times_of_latest_changes.pop_front();
        }
        let is_steady = self.times_of_latest_changes.len() == COUNT_OF_CHANGES_OF_STEADY_MOTION
            && now - self.times_of_latest_changes[0] <= LONGEST_TIME_THOSE_CHANGES_TAKE;
        if self.keeps_changing || !is_steady {
            return;
        }
        self.keeps_changing = true;
        if self.came_to_rest_at.take().is_some() {
            self.time_kept_at_rest = (self.time_kept_at_rest + self.time_kept_at_rest).min(LONGEST_TIME_KEPT_AT_REST);
        }
    }

    /// Answers whether the transform came to rest.
    fn check(&mut self, now: MonotonicTime) -> bool {
        if !self.keeps_changing || now - self.latest_change() < self.time_kept_at_rest {
            return false;
        }
        self.keeps_changing = false;
        self.came_to_rest_at = Some(now);
        true
    }

    fn is_remembered_at(&self, now: MonotonicTime) -> bool {
        self.keeps_changing
            || now - self.came_to_rest_at.unwrap_or(self.latest_change()) < TIME_REMEMBERED_AFTER_COMING_TO_REST
    }
}

#[derive(Default)]
pub struct TransformsInMotion {
    changing_transforms: BTreeMap<SpatialNodeIndex, ChangingTransform>,
    /// In the order of their indices.
    nodes_in_motion: Vec<SpatialNodeIndex>,
    latest_choice: Option<MonotonicTime>,
    latest_note: MonotonicTime,
}

impl TransformsInMotion {
    pub fn some_transform_keeps_changing(&self) -> bool {
        self.changing_transforms
            .values()
            .any(|transform| transform.keeps_changing)
    }

    /// Notes which transforms the tree the page published at `now` changed.
    pub fn tree_was_published(&mut self, previous: &VisualContextTree, tree: &VisualContextTree, now: MonotonicTime) {
        self.latest_note = now;
        self.changing_transforms.retain(|node, transform| {
            let index = node.0 as usize;
            let is_same_transform = match (previous.spatial_nodes.get(index), tree.spatial_nodes.get(index)) {
                (Some(before), Some(after)) => {
                    before.parent == after.parent && matches!(after.data, SpatialData::Transform(_))
                }
                _ => false,
            };
            is_same_transform && transform.is_remembered_at(now)
        });
        for (index, (before, after)) in previous.spatial_nodes.iter().zip(&tree.spatial_nodes).enumerate() {
            let (SpatialData::Transform(transform_before), SpatialData::Transform(transform)) =
                (&before.data, &after.data)
            else {
                continue;
            };
            if before.parent != after.parent
                || (transform_before.position == transform.position
                    && transform_before.matrix == transform.matrix
                    && transform_before.origin == transform.origin)
            {
                continue;
            }
            self.transform_changed(SpatialNodeIndex(index as u32), now);
        }
    }

    fn transform_changed(&mut self, node: SpatialNodeIndex, now: MonotonicTime) {
        match self.changing_transforms.get_mut(&node) {
            Some(transform) => transform.change(now),
            None => {
                self.changing_transforms
                    .insert(node, ChangingTransform::changed_at(now));
            }
        }
    }

    /// Answers whether some transform came to rest, which a frame is to show rastered with the page around it.
    pub fn check(&mut self, now: MonotonicTime) -> bool {
        self.latest_note = now;
        let mut some_transform_came_to_rest = false;
        for transform in self.changing_transforms.values_mut() {
            some_transform_came_to_rest |= transform.check(now);
        }
        some_transform_came_to_rest
    }

    /// The transforms to choose those in motion among, unless the latest choice holds: it is made anew now and then, as
    /// others come into motion or scroll into view, and once every transform came to rest.
    pub fn transforms_to_choose_among(&mut self) -> Option<Vec<SpatialNodeIndex>> {
        let now = self.latest_note;
        if self.some_transform_keeps_changing() {
            let was_chosen_just_now = self
                .latest_choice
                .is_some_and(|latest_choice| now - latest_choice < SHORTEST_TIME_BETWEEN_CHOICES);
            if was_chosen_just_now {
                return None;
            }
        } else if self.nodes_in_motion.is_empty() {
            return None;
        }
        self.latest_choice = Some(now);
        Some(
            self.changing_transforms
                .iter()
                .filter(|(_, transform)| transform.keeps_changing)
                .map(|(&node, _)| node)
                .collect(),
        )
    }

    /// Chooses among the transforms that can have layers, each with the area of the viewport it shows something in.
    /// Those in motion already stay so while they keep changing and what else shows fits beside them.
    pub fn choose(&mut self, transforms_with_visible_areas: &[(SpatialNodeIndex, i64)]) -> &[SpatialNodeIndex] {
        let mut visible: Vec<(SpatialNodeIndex, i64)> = transforms_with_visible_areas
            .iter()
            .copied()
            .filter(|&(_, area)| area > 0)
            .collect();
        visible.sort_by_key(|&(node, area)| (std::cmp::Reverse(area), node));
        visible.truncate(MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION);
        self.nodes_in_motion.retain(|node| {
            transforms_with_visible_areas
                .iter()
                .any(|(can_have_layer, _)| can_have_layer == node)
        });
        let some_visible_transform_has_no_layer = visible.iter().any(|(node, _)| !self.nodes_in_motion.contains(node));
        if some_visible_transform_has_no_layer {
            self.nodes_in_motion = visible.into_iter().map(|(node, _)| node).collect();
            self.nodes_in_motion.sort_unstable();
        }
        &self.nodes_in_motion
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: i64 = 16;
    const NODE: SpatialNodeIndex = SpatialNodeIndex(3);

    fn at(milliseconds: i64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds(milliseconds * 1_000_000)
    }

    fn move_every_frame(
        transforms: &mut TransformsInMotion,
        node: SpatialNodeIndex,
        start: i64,
        frame_count: i64,
    ) -> i64 {
        for frame in 0..frame_count {
            transforms.latest_note = at(start + frame * FRAME);
            transforms.transform_changed(node, transforms.latest_note);
        }
        start + (frame_count - 1) * FRAME
    }

    #[test]
    fn only_a_transform_that_changes_steadily_comes_into_motion() {
        let mut transforms = TransformsInMotion::default();
        move_every_frame(&mut transforms, NODE, 0, 3);
        assert!(!transforms.some_transform_keeps_changing());
        for step in 0..20 {
            transforms.transform_changed(NODE, at(1_000 + step * 150));
        }
        assert!(!transforms.some_transform_keeps_changing());
        move_every_frame(&mut transforms, NODE, 10_000, 4);
        assert!(transforms.some_transform_keeps_changing());
        assert_eq!(transforms.transforms_to_choose_among(), Some(vec![NODE]));
    }

    #[test]
    fn a_transform_that_comes_back_into_motion_soon_is_kept_at_rest_for_longer() {
        let mut transforms = TransformsInMotion::default();
        let mut start = 0;
        for time_kept_at_rest in [1_000, 2_000, 4_000, 8_000, 8_000] {
            let latest_change = move_every_frame(&mut transforms, NODE, start, 10);
            assert!(!transforms.check(at(latest_change + time_kept_at_rest - 1)));
            assert!(transforms.check(at(latest_change + time_kept_at_rest)));
            assert!(!transforms.some_transform_keeps_changing());
            start = latest_change + time_kept_at_rest + 5_000;
        }
        let forgotten = start + 20_000;
        let tree = VisualContextTree::create_identity();
        transforms.tree_was_published(&tree, &tree, at(forgotten));
        let latest_change = move_every_frame(&mut transforms, NODE, forgotten, 10);
        assert!(transforms.check(at(latest_change + 1_000)));
    }

    #[test]
    fn what_shows_gets_layers_first_and_keeps_them_while_nothing_else_needs_them() {
        let mut transforms = TransformsInMotion::default();
        let (small, large, hidden) = (SpatialNodeIndex(1), SpatialNodeIndex(2), SpatialNodeIndex(3));
        assert_eq!(
            transforms.choose(&[(small, 10), (large, 1_000), (hidden, 0)]),
            [small, large]
        );
        // One that scrolled out of view stays, until another comes into view.
        assert_eq!(
            transforms.choose(&[(small, 0), (large, 1_000), (hidden, 0)]),
            [small, large]
        );
        assert_eq!(
            transforms.choose(&[(small, 0), (large, 1_000), (hidden, 5)]),
            [large, hidden]
        );
        assert_eq!(transforms.choose(&[(hidden, 5)]), [hidden]);
        let more_than_fit: Vec<(SpatialNodeIndex, i64)> = (0..=MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION as u32)
            .map(|index| (SpatialNodeIndex(index), i64::from(index) + 1))
            .collect();
        let chosen = transforms.choose(&more_than_fit);
        assert_eq!(chosen.len(), MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION);
        assert!(!chosen.contains(&SpatialNodeIndex(0)));
    }

    #[test]
    fn a_choice_holds_for_a_while_unless_every_transform_came_to_rest() {
        let mut transforms = TransformsInMotion::default();
        assert_eq!(transforms.transforms_to_choose_among(), None);
        let latest_change = move_every_frame(&mut transforms, NODE, 0, 10);
        assert_eq!(transforms.transforms_to_choose_among(), Some(vec![NODE]));
        transforms.choose(&[(NODE, 1)]);
        assert!(!transforms.check(at(latest_change + 100)));
        assert_eq!(transforms.transforms_to_choose_among(), None);
        assert!(!transforms.check(at(latest_change + 250)));
        assert_eq!(transforms.transforms_to_choose_among(), Some(vec![NODE]));
        assert!(transforms.check(at(latest_change + 1_000)));
        assert_eq!(transforms.transforms_to_choose_among(), Some(Vec::new()));
        assert!(transforms.choose(&[]).is_empty());
        assert_eq!(transforms.transforms_to_choose_among(), None);
    }
}
