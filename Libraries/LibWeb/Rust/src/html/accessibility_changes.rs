/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Remembers what was last handed over of each node of a document's accessibility tree, so that a build can hand over
//! only the nodes whose data changed since then, and the IDs of the nodes that are gone. Each consumer of the tree keeps
//! its own.

use std::collections::HashMap;

use crate::html::accessibility_data::NodeData;

/// Whether a node goes in a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeChange {
    Changed,
    Unchanged,
}

/// OPTIMIZATION: One of these stays alive for every node of the tree, so it holds a hash of the fields a build computes
///               again rather than a copy of them. Another node with the same hash would leave out a node that changed,
///               but for a 64-bit hash that's far less likely than any other way the update could go missing.
struct NodeState {
    record_version: u64,
    /// UNKNOWN_GEOMETRY_VERSION where it isn't known.
    geometry_version: u64,
    computed_fields_hash: u64,
    build: u32,
}

const UNKNOWN_GEOMETRY_VERSION: u64 = u64::MAX;

#[derive(Default)]
pub(crate) struct ChangeTracker {
    /// By the unique ID of the node.
    states: HashMap<i64, NodeState>,
    /// The number of the last build, or 0 before the first.
    build: u32,
    known_at_begin: usize,
    known_noted: usize,
    is_whole_tree: bool,
}

/// A hash of the fields that a build computes again for every node, kept or not.
fn hash_computed_fields(data: &NodeData) -> u64 {
    let mut hash = 0u64;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        hash ^= hash >> 29;
    };
    let pair = |high: i32, low: i32| (u64::from(high as u32) << 32) | u64::from(low as u32);
    mix(data.parent_id as u64);
    mix(data.child_ids.len() as u64);
    for &id in &data.child_ids {
        mix(id as u64);
    }
    mix(pair(data.bounds.x, data.bounds.y));
    mix(pair(data.bounds.width, data.bounds.height));
    mix(pair(data.caret_offset, data.selection_start));
    mix(pair(data.selection_end, i32::from(data.is_focused)));
    if let Some(selection) = &data.text_control_selection {
        mix((u64::from(selection.start_utf16) << 32) | u64::from(selection.end_utf16));
        mix(pair(selection.origin.0, selection.origin.1));
    }
    hash
}

impl ChangeTracker {
    /// Begins a build, which notes each node it reaches, and ends. Answers whether it hands over the whole tree, as the
    /// first one does, and one that is asked to.
    pub(crate) fn begin(&mut self, whole_tree: bool) -> bool {
        self.is_whole_tree = whole_tree || self.build == 0;
        if self.is_whole_tree {
            self.states.clear();
        }
        self.build = self.build.checked_add(1).unwrap_or(1);
        self.known_at_begin = self.states.len();
        self.known_noted = 0;
        self.is_whole_tree
    }

    /// Notes a node. Its data is the same as last time when its kept record and geometry have the same versions, see
    /// document_accessibility.rs, and every field computed again on each build is the same. A record version of 0 or a
    /// geometry version that isn't known counts as changed.
    pub(crate) fn note(&mut self, data: &NodeData, record_version: u64, geometry_version: Option<u64>) -> NodeChange {
        let state = NodeState {
            record_version,
            geometry_version: geometry_version.unwrap_or(UNKNOWN_GEOMETRY_VERSION),
            computed_fields_hash: hash_computed_fields(data),
            build: self.build,
        };
        if let Some(known) = self.states.get_mut(&data.id)
            && known.build != self.build
        {
            self.known_noted += 1;
            if !self.is_whole_tree
                && record_version != 0
                && known.record_version == record_version
                && geometry_version.is_some_and(|version| version == known.geometry_version)
                && known.computed_fields_hash == state.computed_fields_hash
            {
                known.build = self.build;
                return NodeChange::Unchanged;
            }
        }
        self.states.insert(data.id, state);
        NodeChange::Changed
    }

    /// Ends the build, and answers the IDs of the nodes noted last time but not this time.
    pub(crate) fn end(&mut self) -> Vec<i64> {
        let mut removed_ids = Vec::new();
        // NB: Only when fewer of the nodes noted last time were noted this time are any of them gone.
        if self.known_noted < self.known_at_begin {
            let build = self.build;
            self.states.retain(|&id, state| {
                let is_noted = state.build == build;
                if !is_noted {
                    removed_ids.push(id);
                }
                is_noted
            });
        }
        removed_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_nodes_go_in_a_change() {
        let mut tracker = ChangeTracker::default();
        let mut first = NodeData::new(1);
        let second = NodeData::new(2);

        assert!(tracker.begin(false));
        assert_eq!(tracker.note(&first, 1, Some(0)), NodeChange::Changed);
        assert_eq!(tracker.note(&second, 2, None), NodeChange::Changed);
        assert!(tracker.end().is_empty());

        // The geometry of the second node isn't known, so it counts as changed.
        assert!(!tracker.begin(false));
        assert_eq!(tracker.note(&first, 1, Some(0)), NodeChange::Unchanged);
        assert_eq!(tracker.note(&second, 2, None), NodeChange::Changed);
        assert!(tracker.end().is_empty());

        first.is_focused = true;
        assert!(!tracker.begin(false));
        assert_eq!(tracker.note(&first, 1, Some(0)), NodeChange::Changed);
        assert_eq!(tracker.end(), [2]);

        assert!(!tracker.begin(false));
        assert_eq!(tracker.note(&first, 3, Some(0)), NodeChange::Changed);
        assert!(tracker.end().is_empty());

        assert!(tracker.begin(true));
        assert_eq!(tracker.note(&first, 3, Some(0)), NodeChange::Changed);
        assert!(tracker.end().is_empty());
    }
}
