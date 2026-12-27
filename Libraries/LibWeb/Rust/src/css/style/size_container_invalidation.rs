/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Recording the elements whose style a size query container's new box moves.

use super::bridge::ContainerEffectKind;
use super::container_queries::ContainerVerdict;
use super::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use super::pipeline::Record;
use super::{RetainedState, StyleEngine, StyleNodeID};
use std::collections::hash_map::Entry;
use std::sync::Arc;

/// What the host learned about size container queries while it computed styles: which elements
/// were asked about, which elements asked, and which containers had no box to answer with yet.
#[derive(Clone, Default)]
pub(super) struct SizeContainerQueryFacts {
    /// Elements some size query or container-relative unit resolved against. `container-type` is
    /// set far more widely than it is asked about, so a container outside this set has no
    /// dependent below it to find.
    queried_containers: HashSet<StyleNodeID>,
    /// Elements whose style some size query or container-relative unit decided.
    dependents: HashSet<StyleNodeID>,
    pub(super) invalidated_starting_styles: HashSet<StyleNodeID>,
    /// Containers a style computation asked about before they had a committed box. The layout
    /// that gives them one is where their dependents move.
    needing_evaluation_after_layout: HashSet<StyleNodeID>,
    /// Containers asked about without a box that a full layout left without one, as one under an element that is not
    /// rendered stays. Their dependents read nothing new until a commit gives them a box.
    awaiting_box: HashSet<StyleNodeID>,
    /// Queried containers whose font moved since their dependents were last recorded, each with the record it held
    /// before the move. An animated container passes through its base record within every update, on its way to the
    /// record with its animated values, so only a font that differs from the one before it counts.
    font_moves: HashMap<StyleNodeID, Arc<Record>>,
    /// A container's eligibility changed, so units can newly select it even when it was not queried before.
    availability_changed: HashSet<StyleNodeID>,
    /// The size containers whose records say they answer size queries, as the records they were last published
    /// with say.
    available: HashSet<StyleNodeID>,
    /// Elements the dependent walks have visited, for the style invalidation counters.
    scan_visits: u64,
}

impl SizeContainerQueryFacts {
    /// Whether some element is a size container, or was resolved against as one.
    pub(super) fn has_any_container(&self) -> bool {
        !self.queried_containers.is_empty() || !self.available.is_empty()
    }

    pub(super) fn is_queried_container(&self, node: StyleNodeID) -> bool {
        self.queried_containers.contains(&node)
    }

    /// Whether a layout left `node` without the box a style computation asked it about.
    pub(super) fn is_awaiting_box(&self, node: StyleNodeID) -> bool {
        self.awaiting_box.contains(&node)
    }

    /// Font-relative size queries can change even when the container's box keeps the same dimensions.
    pub(super) fn note_held_record_change(&mut self, node: StyleNodeID, previous: Arc<Record>, current: &Record) {
        if !self.is_queried_container(node) {
            return;
        }
        match self.font_moves.entry(node) {
            Entry::Occupied(entry) => {
                if same_font(entry.get(), current) {
                    entry.remove();
                }
            }
            Entry::Vacant(entry) => {
                if !same_font(&previous, current) {
                    entry.insert(previous);
                }
            }
        }
    }

    /// Follows whether `node` answers size queries, noting where that changed.
    pub(super) fn set_availability(&mut self, node: StyleNodeID, available: bool) {
        if self.available.contains(&node) != available {
            set_contains(&mut self.available, node, available);
            self.availability_changed.insert(node);
        }
    }

    /// Forgets that `node` answers size queries, without noting a change.
    #[cfg(test)]
    pub(super) fn forget_availability(&mut self, node: StyleNodeID) {
        self.available.remove(&node);
    }

    pub(super) fn retire(&mut self, node: StyleNodeID) {
        self.queried_containers.remove(&node);
        self.dependents.remove(&node);
        self.invalidated_starting_styles.remove(&node);
        self.needing_evaluation_after_layout.remove(&node);
        self.awaiting_box.remove(&node);
        self.font_moves.remove(&node);
        self.availability_changed.remove(&node);
        self.available.remove(&node);
    }
}

fn same_font(first: &Record, second: &Record) -> bool {
    let font_group = crate::css::table_group_builder::group_index::FONT;
    let (first, second) = (
        first.payloads[font_group].as_ptr(),
        second.payloads[font_group].as_ptr(),
    );
    // SAFETY: Both records hold a reference to their font payloads.
    first == second || unsafe { crate::css::computed_values::style_group_payloads_equal(font_group, first, second) }
}

fn set_contains(set: &mut HashSet<StyleNodeID>, node: StyleNodeID, contains: bool) {
    if contains {
        set.insert(node);
    } else {
        set.remove(&node);
    }
}

impl StyleEngine {
    /// The host's two facts about an element: whether a size query or container-relative unit
    /// resolved against it, and whether one decided its style.
    pub fn set_element_size_container_query_facts(
        &mut self,
        node: StyleNodeID,
        is_queried_container: bool,
        depends_on_size_container_query: bool,
    ) {
        let facts = &mut self.retained.size_container_queries;
        set_contains(&mut facts.queried_containers, node, is_queried_container);
        set_contains(&mut facts.dependents, node, depends_on_size_container_query);
    }

    pub fn note_size_container_needs_evaluation_after_layout(&mut self, node: StyleNodeID) {
        self.retained
            .size_container_queries
            .needing_evaluation_after_layout
            .insert(node);
    }

    /// Whether an element of the document may remember its size, whether or not it has a box yet.
    pub(crate) fn may_have_elements_remembering_size(&self) -> bool {
        self.computed_group_sets.may_have_elements_remembering_size()
    }

    /// Whether some element is a size container, or a size query or a container-relative unit resolved against one: the
    /// style that such a query or unit decides moves with the layout of the container.
    pub(crate) fn may_have_styles_decided_by_size_containers(&self) -> bool {
        self.retained.size_container_queries.has_any_container()
    }

    /// The elements that a size query or a container-relative unit resolved against.
    pub(crate) fn queried_size_containers(&self) -> impl ExactSizeIterator<Item = StyleNodeID> {
        self.retained.size_container_queries.queried_containers.iter().copied()
    }

    #[must_use]
    pub fn has_size_containers_needing_evaluation_after_layout(&self) -> bool {
        !self
            .retained
            .size_container_queries
            .needing_evaluation_after_layout
            .is_empty()
            || !self.retained.size_container_queries.font_moves.is_empty()
            || !self.retained.size_container_queries.availability_changed.is_empty()
    }

    /// What the record the host installs for `node` read of its containers. A container the record
    /// found without a box may have been handed the box it holds since, as an earlier record of
    /// the same installation made it a size container (see
    /// `LayoutNodeArena::publish_new_size_container_geometry`). The element is computed again
    /// against that box before the update settles, as every later computation of it reads it.
    pub(crate) fn take_container_effects_for_install(
        &mut self,
        node: StyleNodeID,
    ) -> Option<std::sync::Arc<ContainerVerdict>> {
        let verdict = self.retained.take_container_effects_for_host(node)?;
        let read_a_box_given_since = verdict.effects.iter().any(|&(container, kind)| {
            matches!(
                kind,
                ContainerEffectKind::NeedsEvaluationAfterLayout | ContainerEffectKind::UnitsNeedEvaluationAfterLayout
            ) && self
                .retained
                .layout_style_snapshot(container)
                .is_some_and(|row| row.has_committed_box)
        });
        if read_a_box_given_since {
            self.invalidate_size_query_dependent(node);
        }
        Some(verdict)
    }

    /// Take the box geometry a completed layout commit gathered, keeping each row's scroll state.
    pub(crate) fn apply_layout_style_snapshot_commit(
        &mut self,
        rows: &[crate::layout::style_snapshot::CommittedGeometry],
    ) {
        let mut resized = self.retained.take_layout_style_snapshot_rows(rows);
        // A container its dependents read without a box answers them once a commit gives it one.
        let awaiting_box = &mut self.retained.size_container_queries.awaiting_box;
        if !awaiting_box.is_empty() {
            let mut recorded: HashSet<StyleNodeID> = resized.iter().copied().collect();
            for geometry in rows {
                if geometry.has_committed_box && awaiting_box.remove(&geometry.node) && recorded.insert(geometry.node) {
                    resized.push(geometry.node);
                }
            }
        }
        for container in resized {
            self.record_size_container_query_dependents(container);
        }
    }

    /// Take the box of an element whose new style makes it a size container, which no commit has gathered a row for.
    /// The container-relative units below it that were computed while it had no box resolved past it, to a container
    /// further out or the viewport, so they are computed again against its box before any layout runs again. Their
    /// records can come out the same as before the element became a container, so nothing else would ask for that.
    pub(crate) fn apply_new_size_container_geometry(&mut self, row: crate::layout::style_snapshot::CommittedGeometry) {
        let container = row.node;
        self.apply_layout_style_snapshot_commit(&[row]);
        self.record_size_container_query_dependents_after_input_change(container, true);
    }

    /// The elements the dependent walks have visited, optionally starting the count again.
    #[cfg(test)]
    pub fn size_query_container_scan_visits(&mut self, reset: bool) -> u64 {
        let visits = &mut self.retained.size_container_queries.scan_visits;
        if reset { std::mem::take(visits) } else { *visits }
    }

    /// A layout gave the containers that had no box when they were asked about one; their
    /// dependents are computed again against it. A container the layout left without a box is
    /// computed against once more, as no longer eligible, and its dependents then wait for the
    /// commit that gives it one; computing them again after every layout would only ask for this
    /// evaluation again.
    pub fn evaluate_size_containers_needing_evaluation_after_layout(&mut self) {
        let mut containers = std::mem::take(&mut self.retained.size_container_queries.needing_evaluation_after_layout);
        containers.retain(|&container| {
            let has_box = self
                .retained
                .layout_style_snapshot(container)
                .is_some_and(|row| row.has_committed_box);
            // The units below a container the layout left without a box started out against no box at all. They are
            // computed again once, now resolving past it, and then wait for a commit that gives it a box.
            has_box || self.retained.size_container_queries.awaiting_box.insert(container)
        });
        let availability_changed = std::mem::take(&mut self.retained.size_container_queries.availability_changed);
        containers.extend(availability_changed.iter().copied());
        containers.extend(std::mem::take(&mut self.retained.size_container_queries.font_moves).into_keys());
        for container in containers {
            // A container that has left the document has no dependents left to move.
            if self.retained.projection.is_live(container) {
                self.record_size_container_query_dependents_after_input_change(
                    container,
                    availability_changed.contains(&container),
                );
            }
        }
    }

    /// What `container` answers to the queries below it changed: its content box moved along an
    /// axis its container type queries, or its scroll state moved. Every element whose style a
    /// size query or container-relative unit decided below it, and the container itself for its
    /// own pseudo-elements, is recorded to compute again.
    pub fn record_size_container_query_dependents(&mut self, container: StyleNodeID) {
        self.record_size_container_query_dependents_after_input_change(container, false);
    }

    fn record_size_container_query_dependents_after_input_change(
        &mut self,
        container: StyleNodeID,
        availability_changed: bool,
    ) {
        let (changed, visits) = if availability_changed {
            self.retained.size_container_query_dependents_in_subtree(container)
        } else {
            self.retained.size_container_query_dependents(container)
        };
        self.retained.size_container_queries.scan_visits += visits;
        for node in changed {
            self.invalidate_size_query_dependent(node);
        }
    }

    fn invalidate_size_query_dependent(&mut self, node: StyleNodeID) {
        if self.has_starting_style_rules() {
            self.retained
                .size_container_queries
                .invalidated_starting_styles
                .insert(node);
        }
        self.record_container_query_input(node);
    }
}

impl RetainedState {
    /// The elements whose style a size query or container-relative unit decided below `container`, and the container
    /// itself for its own pseudo-elements, with the number of elements the walk for them visited. None where nothing
    /// resolved against the container.
    pub(super) fn size_container_query_dependents(&self, container: StyleNodeID) -> (Vec<StyleNodeID>, u64) {
        if !self.size_container_queries.queried_containers.contains(&container) {
            return (Vec::new(), 0);
        }
        self.size_container_query_dependents_in_subtree(container)
    }

    fn size_container_query_dependents_in_subtree(&self, container: StyleNodeID) -> (Vec<StyleNodeID>, u64) {
        let facts = &self.size_container_queries;
        if facts.dependents.is_empty() {
            return (Vec::new(), 0);
        }
        let mut changed = Vec::new();
        // The container's own pseudo-elements select it as their query container too, and their
        // styles are computed again with the element's.
        if facts.dependents.contains(&container) {
            changed.push(container);
        }

        // The flat tree below the container is the inverse of the walk that selects a query
        // container, which is what makes it the right one for finding that container's dependents.
        let mut visits = 0;
        let mut stack: Vec<StyleNodeID> = self.projection.flat_tree_children(container).collect();
        while let Some(node) = stack.pop() {
            // A text node holds a place among a slot's assigned nodes, but has no style of its own.
            if node.text_index().is_some() {
                continue;
            }
            visits += 1;
            if facts.dependents.contains(&node) {
                changed.push(node);
            }
            stack.extend(self.projection.flat_tree_children(node));
        }
        (changed, visits)
    }
}
