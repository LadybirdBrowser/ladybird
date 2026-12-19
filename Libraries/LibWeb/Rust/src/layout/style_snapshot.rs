/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Layout outputs retained for the next style stage: what a container query asks of a container's
//! box. A layout commit gathers its rows in the arena and hands them to the style engine together
//! once it completes, so no style evaluation reads a partly committed set.

use crate::css::style::tree::StyleNodeID;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::NodeSlotId;
use crate::layout::used_values::FfiCssPixelSize;

/// What the last layout commit and scroll state say of one element's box, for the container
/// queries that ask about it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayoutStyleSnapshotRow {
    pub(crate) content_width_raw: i32,
    pub(crate) content_height_raw: i32,
    /// Whether the element has a box at all; a size query on one without is unknown.
    pub(crate) has_committed_box: bool,
    pub(crate) stuck: u8,
    pub(crate) snapped: u8,
    pub(crate) scrollable: u8,
    pub(crate) scrolled: u8,
}

/// The box geometry one commit gathers for one element.
#[derive(Clone, Copy)]
pub(crate) struct CommittedGeometry {
    pub(crate) node: StyleNodeID,
    pub(crate) content_width_raw: i32,
    pub(crate) content_height_raw: i32,
    pub(crate) has_committed_box: bool,
}

impl LayoutNodeArena {
    /// The style node a node's row is for; `None` for a node whose box the style engine takes no row of.
    fn snapshot_target(&self, node: NodeSlotId) -> Option<StyleNodeID> {
        let style_node = self
            .node_style_node(node)
            .filter(|style_node| style_node.element_index().is_some())?;
        if !self.has_style_engine() || self.bound_row(style_node) != node {
            return None;
        }
        Some(style_node)
    }

    fn committed_geometry(&self, node: NodeSlotId, style_node: StyleNodeID) -> CommittedGeometry {
        let rows = self.paintable_rows();
        let has_committed_box = rows.paintable_row_is_populated(node);
        let size = if has_committed_box {
            crate::painting::paintable_geometry::committed_content_size(&rows, node)
        } else {
            FfiCssPixelSize::default()
        };
        CommittedGeometry {
            node: style_node,
            content_width_raw: size.width.raw_value(),
            content_height_raw: size.height.raw_value(),
            has_committed_box,
        }
    }

    /// What a size container's new box moved from, for a commit that has no earlier fragment of it to compare. The
    /// layout tree can rebuild the box in the update that resizes it, with no commit between to say it lost the old one,
    /// so the row still holds the size of the box it replaced.
    pub(crate) fn gather_rebuilt_box_geometry(
        &mut self,
        node: NodeSlotId,
    ) -> Option<(FfiCssPixelSize, FfiCssPixelSize)> {
        let geometry = self.gather_layout_style_snapshot_geometry(node)?;
        let row = self.with_style_store(|engine| engine.layout_style_snapshot(geometry.node))?;
        if !row.has_committed_box {
            return None;
        }
        let size = |width_raw, height_raw| FfiCssPixelSize {
            width: crate::css::css_pixels::CssPixels::from_raw(width_raw),
            height: crate::css::css_pixels::CssPixels::from_raw(height_raw),
        };
        let (old_size, new_size) = (
            size(row.content_width_raw, row.content_height_raw),
            size(geometry.content_width_raw, geometry.content_height_raw),
        );
        (old_size != new_size).then_some((old_size, new_size))
    }

    /// Gathers the node's row for the style engine. Style asks layout only about size containers,
    /// and about scroll-state containers, whose rows the scroll state makes; an element that
    /// stops being one keeps its row up to date until it goes.
    /// Returns the gathered geometry for a size container, to compare to its previous box.
    pub(crate) fn gather_layout_style_snapshot_geometry(&mut self, node: NodeSlotId) -> Option<CommittedGeometry> {
        let is_size_container = node_is_size_container(self, node);
        // OPTIMIZATION: Most committed boxes are no size container, and while no container is held, none is gathered.
        if !is_size_container
            && self.has_style_engine()
            && !self.with_style_store(|engine| engine.has_layout_style_snapshots())
        {
            return None;
        }
        let style_node = self.snapshot_target(node)?;
        if !is_size_container && !self.with_style_store(|engine| engine.layout_style_snapshot(style_node).is_some()) {
            return None;
        }
        let row = self.committed_geometry(node, style_node);
        self.layout_style_snapshot_commit.push(row);
        is_size_container.then_some(row)
    }

    /// Hands the style engine the committed box of a node whose new style makes it a size
    /// container, which the last commit gathered no row for. Until the next commit, a size query
    /// on it reads that box, as the host's evaluation reads the box it holds.
    pub(crate) fn publish_new_size_container_geometry(&mut self, node: NodeSlotId) {
        if !node_is_size_container(self, node) {
            return;
        }
        let Some(style_node) = self.snapshot_target(node) else {
            return;
        };
        if self.with_style_store(|engine| engine.layout_style_snapshot(style_node).is_some()) {
            return;
        }
        let row = self.committed_geometry(node, style_node);
        if row.has_committed_box {
            self.with_style_engine(|engine| engine.apply_new_size_container_geometry(row));
        }
    }

    /// Gathers a row without a box for a node that holds a row and lost its bound box: no commit
    /// reaches a node without one, and a size query on it is unknown.
    pub(crate) fn gather_layout_style_snapshot_box_loss(&mut self, style_node: StyleNodeID) {
        debug_assert!(self.bound_row(style_node).is_invalid());
        if !self.has_style_engine()
            || !self.with_style_store(|engine| engine.layout_style_snapshot(style_node).is_some())
        {
            return;
        }
        self.layout_style_snapshot_commit.push(CommittedGeometry {
            node: style_node,
            content_width_raw: 0,
            content_height_raw: 0,
            has_committed_box: false,
        });
    }

    /// Hands the rows a completed commit gathered to the style engine.
    pub(crate) fn publish_layout_style_snapshot_commit(&mut self) {
        let rows = std::mem::take(&mut self.layout_style_snapshot_commit);
        if rows.is_empty() {
            return;
        }
        self.with_style_engine(|engine| engine.apply_layout_style_snapshot_commit(&rows));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::StyleEngine;

    #[test]
    fn a_commit_keeps_the_scroll_state_and_the_scroll_state_keeps_the_geometry() {
        let mut engine = StyleEngine::new();
        let node = StyleNodeID::element(1);
        engine.set_element_scroll_state(node, 1, 2, 4, 8);
        engine.apply_layout_style_snapshot_commit(&[CommittedGeometry {
            node,
            content_width_raw: 11,
            content_height_raw: 13,
            has_committed_box: true,
        }]);
        assert_eq!(
            engine.layout_style_snapshot(node),
            Some(LayoutStyleSnapshotRow {
                content_width_raw: 11,
                content_height_raw: 13,
                has_committed_box: true,
                stuck: 1,
                snapped: 2,
                scrollable: 4,
                scrolled: 8,
            })
        );
        engine.set_element_scroll_state(node, 0, 0, 0, 0);
        let row = engine.layout_style_snapshot(node).unwrap();
        assert!(row.has_committed_box);
        assert_eq!((row.content_width_raw, row.stuck), (11, 0));
    }
}

fn node_is_size_container(arena: &LayoutNodeArena, node: NodeSlotId) -> bool {
    crate::layout::node_facts::node_style_view(arena.data(node)).is_some_and(|style| {
        let box_values = style.box_values();
        box_values.is_size_container || box_values.is_inline_size_container
    })
}
