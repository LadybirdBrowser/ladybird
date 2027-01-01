/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{
    IncludeVisualViewportTransform, LocalTransform, LocalTransformKind, SpatialData, SpatialNodeIndex,
    VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree, should_cull_back_face,
};
use crate::display_list::placement::is_finite_rect;
use libgfx_rust::{
    AffineTransform, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize, map_rect_through_matrix, multiply_affine,
    scale_matrix, translation_matrix,
};
use std::cell::RefCell;
use std::sync::Arc;

/// A spatial node whose subtree a table maps into the node's own coordinates times `raster_scale`, under the root's
/// parent matrix, rather than through the node's transform, which the compositor animates: the subtree lands alike in
/// every sample of the animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterRoot {
    pub anchor: SpatialNodeIndex,
    pub raster_scale: f32,
    /// How far into the rasters the origin of the anchor's space is, in the coordinates of that space.
    pub room_before_origin: f32,
}

impl RasterRoot {
    /// From the coordinates of the rasters to those of the anchor's space.
    pub fn raster_to_space(&self) -> AffineTransform {
        let (scale, room) = (1.0 / self.raster_scale, self.room_before_origin);
        AffineTransform::new(scale, 0.0, 0.0, scale, -room, -room)
    }
}

/// Homogeneous coordinates this close to the eye plane have no meaningful projection.
pub const MINIMUM_PROJECTION_W: f32 = 0.0001;

/// The to-root matrix of every spatial node under one set of scroll offsets, filled in dependency order so that any
/// node's space is entered with a single matrix. A backface marker's entry carries the flattened matrix that feeds its
/// cull test and its descendants, while content recorded directly under the marker belongs to its parent's plane, so
/// `draw_space` redirects the marker to the parent's entry. A table filled without a root parent matrix is in the
/// layout viewport's space, and the queries below add the visual viewport transform where asked.
///
/// Scroll, sticky and anchor scroll shift translations under no transform but translations by whole device pixels
/// round to whole device pixels of the layout viewport, so scrolled content never lands on subpixel positions. Under
/// any other transform they stay exact.
pub struct WorldTransforms {
    entry_by_spatial_index: Vec<EntryOfSpatialNode>,
    has_sorting_contexts: bool,
}

/// The translation by `offset` of a scroll, sticky or anchor scroll shift node whose translations snap, on whole device
/// pixels. A sticky offset carries the fraction of the box's own position, which replay rounds the box by already, so
/// for a sticky box recorded at `origin` where the box lands is rounded, not the offset, or a box at a half pixel would
/// round twice. An anchor scroll shift starts out at its remembered offset, so that its scroll rounds as the scroll node
/// it reads does.
pub fn translation_on_whole_device_pixels(offset: FloatPoint, origin: Option<FloatPoint>) -> FloatPoint {
    match origin {
        Some(origin) => FloatPoint {
            x: (origin.x + offset.x).round() - origin.x.round(),
            y: (origin.y + offset.y).round() - origin.y.round(),
        },
        None => FloatPoint {
            x: offset.x.round(),
            y: offset.y.round(),
        },
    }
}

/// What a table holds of one spatial node.
#[derive(Clone, Copy)]
pub struct EntryOfSpatialNode {
    local: FloatMatrix4x4,
    to_root: FloatMatrix4x4,
    /// The to-root matrix the node would have if no raster root mapped its subtree, which back faces are tested with:
    /// a raster of a subtree in its own coordinates culls what the frame culls.
    to_root_outside_raster_root: FloatMatrix4x4,
    draw_space: SpatialNodeIndex,
    flattens_inherited_transform: bool,
    backface_culled: bool,
    translations_snap_to_device_pixels: bool,
}

impl EntryOfSpatialNode {
    /// What a table reads of a node it holds no entry of: one the tree has removed, or one that reads the node whose
    /// entry is being worked out.
    fn of_node_without_entry(node: SpatialNodeIndex) -> Self {
        Self {
            local: FloatMatrix4x4::identity(),
            to_root: FloatMatrix4x4::identity(),
            to_root_outside_raster_root: FloatMatrix4x4::identity(),
            draw_space: node,
            flattens_inherited_transform: false,
            backface_culled: false,
            translations_snap_to_device_pixels: false,
        }
    }
}

fn element_establishing_sorting_context_of(
    tree: &VisualContextTree,
    sorting_context_root: SpatialNodeIndex,
) -> Option<SpatialNodeIndex> {
    let mut index = sorting_context_root;
    loop {
        if tree.local_transform(index, &[]).establishes_sorting_context {
            return Some(index);
        }
        if index.0 == 0 {
            return None;
        }
        index = tree.spatial_nodes[index.0 as usize].parent;
    }
}

/// The entry of `node` in a table of `tree` under `scroll_offsets`, with `root_parent_matrix` as what the visual
/// viewport node's transform applies on top of, or with that transform left out, and the subtree of `raster_root`
/// mapped as it says. `local` is the node's local transform under those scroll offsets, and
/// `entry_worked_out_before` gives the entries of the nodes the entry reads: its parent, the element that establishes
/// its sorting context, and the root of its backface plane.
fn entry_of_spatial_node(
    tree: &VisualContextTree,
    node: SpatialNodeIndex,
    mut local: LocalTransform,
    root_parent_matrix: Option<FloatMatrix4x4>,
    raster_root: Option<RasterRoot>,
    entry_worked_out_before: impl Fn(SpatialNodeIndex) -> EntryOfSpatialNode,
) -> EntryOfSpatialNode {
    let is_visual_viewport_node = node.0 == 0;
    let parent = if is_visual_viewport_node {
        EntryOfSpatialNode::of_node_without_entry(node)
    } else {
        entry_worked_out_before(tree.spatial_nodes[node.0 as usize].parent)
    };
    let raster_root_here = raster_root.filter(|raster_root| raster_root.anchor == node);
    let local_outside_raster_root = raster_root_here.map(|_| local);
    if let Some(raster_root) = raster_root_here {
        let (scale, room) = (raster_root.raster_scale, raster_root.room_before_origin);
        local.matrix = scale_matrix(scale, scale, 1.0).multiplied(translation_matrix(room, room, 0.0));
        local.flattens_inherited_transform = false;
    }
    let keeps_content_on_whole_device_pixels =
        raster_root_here.is_none() && local.keeps_content_on_whole_device_pixels();
    let translations_snap_to_device_pixels =
        is_visual_viewport_node || (parent.translations_snap_to_device_pixels && keeps_content_on_whole_device_pixels);
    if let LocalTransformKind::Translation(offset) = local.kind
        && translations_snap_to_device_pixels
    {
        let origin = match &tree.spatial_nodes[node.0 as usize].data {
            SpatialData::Sticky(sticky) => Some(sticky.border_box_origin),
            SpatialData::AnchorScrollShift(shift) => Some(FloatPoint {
                x: -shift.remembered_offset.x,
                y: -shift.remembered_offset.y,
            }),
            _ => None,
        };
        let snapped_offset = translation_on_whole_device_pixels(offset, origin);
        local.matrix = translation_matrix(snapped_offset.x, snapped_offset.y, 0.0);
    }
    let to_root = match (is_visual_viewport_node, root_parent_matrix) {
        (true, None) => FloatMatrix4x4::identity(),
        (true, Some(root_parent_matrix)) => local.applied_to(root_parent_matrix),
        _ if raster_root_here.is_some() => local.applied_to(root_parent_matrix.unwrap_or(FloatMatrix4x4::identity())),
        _ => local.applied_to(parent.to_root),
    };
    let to_root_outside_raster_root = match local_outside_raster_root {
        Some(local_outside_raster_root) => local_outside_raster_root.applied_to(parent.to_root_outside_raster_root),
        None if is_visual_viewport_node => to_root,
        None => local.applied_to(parent.to_root_outside_raster_root),
    };
    let mut draw_space = node;
    let mut backface_culled = !is_visual_viewport_node && parent.backface_culled;
    // https://drafts.csswg.org/css-transforms-2/#3d-rendering-contexts
    // A participant in a 3D rendering context is its own plane, so the hidden backfaces of other planes in the
    // context don't cull it. But a context is part of the content flattened into the plane its establishing
    // element sits in, so whatever culls that plane culls the whole context: A participant starts from the
    // cull state of the element that establishes its context. The spec doesn't yet say if a hidden backface
    // culls the 3D rendering contexts nested in it:
    // https://github.com/w3c/csswg-drafts/issues/918
    if let Some(root) = local.sorting_context_root {
        backface_culled = element_establishing_sorting_context_of(tree, root)
            .is_some_and(|element| entry_worked_out_before(element).backface_culled);
    }
    if let Some(plane_root) = local.backface_plane_root {
        draw_space = parent.draw_space;
        backface_culled = backface_culled
            || should_cull_back_face(
                to_root_outside_raster_root,
                entry_worked_out_before(plane_root).to_root_outside_raster_root,
            );
    }
    EntryOfSpatialNode {
        local: local.matrix,
        to_root,
        to_root_outside_raster_root,
        draw_space,
        flattens_inherited_transform: local.flattens_inherited_transform,
        backface_culled,
        translations_snap_to_device_pixels,
    }
}

impl WorldTransforms {
    /// The table of every node of the tree, with `root_parent_matrix` as what the visual viewport node's transform
    /// applies on top of, or with that transform left out.
    pub fn new(
        tree: &VisualContextTree,
        scroll_offsets: &[FloatPoint],
        root_parent_matrix: Option<FloatMatrix4x4>,
    ) -> Self {
        let mut world = Self {
            entry_by_spatial_index: (0..tree.spatial_nodes.len() as u32)
                .map(|index| EntryOfSpatialNode::of_node_without_entry(SpatialNodeIndex(index)))
                .collect(),
            has_sorting_contexts: false,
        };
        for index in tree.spatial_dependency_order() {
            let node = SpatialNodeIndex(index);
            let local = tree.local_transform(node, scroll_offsets);
            world.has_sorting_contexts |= local.sorting_context_root.is_some();
            world.entry_by_spatial_index[index as usize] =
                entry_of_spatial_node(tree, node, local, root_parent_matrix, None, |read| world.entry_of(read));
        }
        world
    }

    /// Whether resolving the tree's 3D sorting contexts would produce any entries.
    pub fn has_sorting_contexts(&self) -> bool {
        self.has_sorting_contexts
    }

    /// The matrix from `node`'s space to the viewport, in a table filled without a root parent matrix.
    pub fn to_viewport_matrix(
        &self,
        node: SpatialNodeIndex,
        include_visual_viewport_transform: IncludeVisualViewportTransform,
    ) -> FloatMatrix4x4 {
        debug_assert!(self.entry_by_spatial_index[0].to_root == FloatMatrix4x4::identity());
        let matrix = self.entry_by_spatial_index[node.0 as usize].to_root;
        match include_visual_viewport_transform {
            IncludeVisualViewportTransform::No => matrix,
            IncludeVisualViewportTransform::Yes => self.entry_by_spatial_index[0].local.multiplied(matrix),
        }
    }

    pub fn transform_rect_to_viewport(
        &self,
        node: SpatialNodeIndex,
        rect: FloatRect,
        include_visual_viewport_transform: IncludeVisualViewportTransform,
    ) -> FloatRect {
        map_rect_through(self.to_viewport_matrix(node, include_visual_viewport_transform), rect)
    }

    /// The mapping from `node`'s space to the viewport, for many rects of one node.
    pub fn viewport_rect_mapping(
        &self,
        node: SpatialNodeIndex,
        include_visual_viewport_transform: IncludeVisualViewportTransform,
    ) -> RectMapping {
        RectMapping::new(self.to_viewport_matrix(node, include_visual_viewport_transform))
    }

    pub fn accumulated_2d_scale(
        &self,
        node: SpatialNodeIndex,
        include_visual_viewport_transform: IncludeVisualViewportTransform,
    ) -> FloatSize {
        let affine = self
            .to_viewport_matrix(node, include_visual_viewport_transform)
            .extract_2d_affine();
        FloatSize {
            width: affine.x_scale(),
            height: affine.y_scale(),
        }
    }

    pub fn plane_depth_at_point_for_hit_test(&self, plane: SpatialNodeIndex, screen_point: FloatPoint) -> Option<f32> {
        let inverse = self
            .to_viewport_matrix(plane, IncludeVisualViewportTransform::Yes)
            .inverse()?;
        let matrix = &inverse.elements;
        let depth = -(screen_point.x * matrix[2][0] + screen_point.y * matrix[2][1] + matrix[2][3]) / matrix[2][2];
        depth.is_finite().then_some(depth)
    }

    /// How far the nodes on the spatial chain from `node` up to the viewport move a box when its transforms are left
    /// out, in device pixels.
    pub fn offset_to_viewport_ignoring_transforms(
        &self,
        tree: &VisualContextTree,
        node: SpatialNodeIndex,
    ) -> FloatPoint {
        let mut offset = FloatPoint::default();
        let mut current = node;
        while current != VISUAL_VIEWPORT_NODE_INDEX {
            if let LocalTransformKind::Translation(_) = tree.local_transform(current, &[]).kind {
                let local = &self.entry_by_spatial_index[current.0 as usize].local.elements;
                offset.x += local[0][3];
                offset.y += local[1][3];
            }
            current = tree.spatial_nodes[current.0 as usize].parent;
        }
        offset
    }
}

/// What readers ask of the transforms of a tree's spatial nodes under one set of scroll offsets, whether the table
/// behind it was filled for every node or works out the entries it is asked for.
pub trait SpatialNodeTransforms {
    fn spatial_node_count(&self) -> usize;
    /// What the table holds of `node`, or what it reads of a node it holds no entry of.
    fn entry_of(&self, node: SpatialNodeIndex) -> EntryOfSpatialNode;

    fn local_matrix(&self, node: SpatialNodeIndex) -> FloatMatrix4x4 {
        self.entry_of(node).local
    }

    fn to_root_matrix(&self, node: SpatialNodeIndex) -> FloatMatrix4x4 {
        self.entry_of(node).to_root
    }

    /// The node whose to-root matrix content recorded in `node` is drawn with: a backface marker's parent, as
    /// `WorldTransforms` says.
    fn draw_space_of(&self, node: SpatialNodeIndex) -> SpatialNodeIndex {
        self.entry_of(node).draw_space
    }

    fn is_backface_culled(&self, node: SpatialNodeIndex) -> bool {
        self.entry_of(node).backface_culled
    }

    fn flattens_inherited_transform_at(&self, node: SpatialNodeIndex) -> bool {
        self.entry_of(node).flattens_inherited_transform
    }

    fn translations_snap_to_device_pixels(&self, node: SpatialNodeIndex) -> bool {
        self.entry_of(node).translations_snap_to_device_pixels
    }

    /// The matrix that content recorded in `space` is drawn with.
    fn draw_matrix(&self, space: SpatialNodeIndex) -> FloatMatrix4x4 {
        let entry = self.entry_of(space);
        if entry.draw_space == space {
            return entry.to_root;
        }
        self.entry_of(entry.draw_space).to_root
    }

    /// Where content drawn within `rect` in `space` lands in the root's space.
    fn map_rect_to_root(&self, space: SpatialNodeIndex, rect: FloatRect) -> FloatRect {
        map_rect_through(self.draw_matrix(space), rect)
    }

    /// Maps `rect` from `from`'s space into `to`'s, or gives `None` when either space is not a two-dimensional
    /// transform of the root or `to`'s cannot be inverted.
    fn map_rect_between_spaces(
        &self,
        rect: FloatRect,
        from: SpatialNodeIndex,
        to: SpatialNodeIndex,
    ) -> Option<FloatRect> {
        if from == to {
            return Some(rect);
        }
        let from_matrix = self.draw_matrix(from);
        let to_matrix = self.draw_matrix(to);
        if !from_matrix.is_2d_affine() || !to_matrix.is_2d_affine() {
            return None;
        }
        let root_to_target = to_matrix.extract_2d_affine().inverse()?;
        Some(multiply_affine(root_to_target, from_matrix.extract_2d_affine()).map_rect(rect))
    }

    /// As `map_rect_between_spaces`, with spaces in perspective too, unless a corner of `rect` lies behind the eye or
    /// does not project back onto `to`'s plane in front of the eye.
    fn bounds_of_rect_mapped_between_spaces(
        &self,
        rect: FloatRect,
        from: SpatialNodeIndex,
        to: SpatialNodeIndex,
    ) -> Option<FloatRect> {
        if let Some(mapped) = self.map_rect_between_spaces(rect, from, to) {
            return Some(mapped);
        }
        let corners_in_root = corners_projected_if_in_front_of_eye(self.draw_matrix(from), corners_of(rect))?;
        let corners_in_to = corners_on_plane_projecting_onto(self.draw_matrix(to), corners_in_root)?;
        Some(bounds_of_corners(corners_in_to)).filter(|bounds| is_finite_rect(*bounds))
    }

    fn bounds_in_root_of_rect_drawn_in(&self, space: SpatialNodeIndex, rect: FloatRect) -> Option<FloatRect> {
        bounds_of_projected_rect_if_corners_in_front_of_eye(self.draw_matrix(space), rect)
            .filter(|bounds| is_finite_rect(*bounds))
    }

    fn bounds_in_space_of_root_rect(&self, space: SpatialNodeIndex, rect: FloatRect) -> Option<FloatRect> {
        bounds_on_plane_of_rect_it_projects_onto(self.draw_matrix(space), rect)
    }
}

impl SpatialNodeTransforms for WorldTransforms {
    fn spatial_node_count(&self) -> usize {
        self.entry_by_spatial_index.len()
    }

    fn entry_of(&self, node: SpatialNodeIndex) -> EntryOfSpatialNode {
        self.entry_by_spatial_index
            .get(node.0 as usize)
            .copied()
            .unwrap_or_else(|| EntryOfSpatialNode::of_node_without_entry(node))
    }
}

const NO_ENTRY: u32 = u32::MAX;
const ENTRY_BEING_WORKED_OUT: u32 = u32::MAX - 1;

/// The storage of a `WorldTransformsWorkedOutAsRead`, which one table can take over from another.
#[derive(Default)]
pub struct EntriesWorkedOutAsRead {
    entry_index_by_spatial_index: Vec<u32>,
    entries: Vec<EntryOfSpatialNode>,
    nodes_waiting_for_an_entry_they_read: Vec<SpatialNodeIndex>,
}

impl EntriesWorkedOutAsRead {
    pub fn capacity_in_spatial_nodes(&self) -> usize {
        self.entry_index_by_spatial_index.capacity()
    }

    fn entry_of(&self, node: SpatialNodeIndex) -> Option<EntryOfSpatialNode> {
        match self.entry_index_by_spatial_index.get(node.0 as usize) {
            Some(&entry_index) if entry_index < ENTRY_BEING_WORKED_OUT => Some(self.entries[entry_index as usize]),
            _ => None,
        }
    }
}

/// The tree a `WorldTransformsWorkedOutAsRead` reads: one it borrows, or one it holds on to until `read_tree` gives it
/// another, as a table that outlives the frame it was made in does.
pub enum TreeRead<'a> {
    Borrowed(&'a VisualContextTree),
    Followed(RefCell<Arc<VisualContextTree>>),
}

impl<'a> From<&'a VisualContextTree> for TreeRead<'a> {
    fn from(tree: &'a VisualContextTree) -> Self {
        Self::Borrowed(tree)
    }
}

impl From<Arc<VisualContextTree>> for TreeRead<'_> {
    fn from(tree: Arc<VisualContextTree>) -> Self {
        Self::Followed(RefCell::new(tree))
    }
}

pub enum ScrollOffsetsRead<'a> {
    Borrowed(&'a [FloatPoint]),
    Shared(Arc<[FloatPoint]>),
}

impl<'a> From<&'a [FloatPoint]> for ScrollOffsetsRead<'a> {
    fn from(scroll_offsets: &'a [FloatPoint]) -> Self {
        Self::Borrowed(scroll_offsets)
    }
}

impl From<Arc<[FloatPoint]>> for ScrollOffsetsRead<'_> {
    fn from(scroll_offsets: Arc<[FloatPoint]>) -> Self {
        Self::Shared(scroll_offsets)
    }
}

/// The table `WorldTransforms::new` fills, with the subtree of `raster_root` mapped as it says, worked out one node at
/// a time as readers ask, each entry from the entries it reads. A raster of part of a list reads the nodes of what it
/// draws and the chains above them, which on a page of many spaces is a small part of the tree.
pub struct WorldTransformsWorkedOutAsRead<'a> {
    tree: TreeRead<'a>,
    scroll_offsets: ScrollOffsetsRead<'a>,
    root_parent_matrix: Option<FloatMatrix4x4>,
    raster_root: Option<RasterRoot>,
    worked_out: RefCell<EntriesWorkedOutAsRead>,
}

impl<'a> WorldTransformsWorkedOutAsRead<'a> {
    /// A table in `storage`, which it empties.
    pub fn new(
        tree: impl Into<TreeRead<'a>>,
        scroll_offsets: impl Into<ScrollOffsetsRead<'a>>,
        root_parent_matrix: Option<FloatMatrix4x4>,
        raster_root: Option<RasterRoot>,
        mut storage: EntriesWorkedOutAsRead,
    ) -> Self {
        let tree = tree.into();
        let spatial_node_count = match &tree {
            TreeRead::Borrowed(tree) => tree.spatial_nodes.len(),
            TreeRead::Followed(tree) => tree.borrow().spatial_nodes.len(),
        };
        storage.entry_index_by_spatial_index.clear();
        storage
            .entry_index_by_spatial_index
            .resize(spatial_node_count, NO_ENTRY);
        storage.entries.clear();
        storage.nodes_waiting_for_an_entry_they_read.clear();
        Self {
            tree,
            scroll_offsets: scroll_offsets.into(),
            root_parent_matrix,
            raster_root,
            worked_out: RefCell::new(storage),
        }
    }

    pub(crate) fn raster_inputs(&self) -> (Option<FloatMatrix4x4>, Option<RasterRoot>) {
        (self.root_parent_matrix, self.raster_root)
    }

    pub fn into_storage(self) -> EntriesWorkedOutAsRead {
        self.worked_out.into_inner()
    }

    /// Has a table that holds on to its tree read entries not worked out yet from `tree` from now on. Every entry a
    /// reader of the table reads has to be the same in `tree` as in the tree the table was reading.
    pub fn read_tree(&self, tree: &Arc<VisualContextTree>) {
        let TreeRead::Followed(followed_tree) = &self.tree else {
            return;
        };
        debug_assert_eq!(tree.spatial_nodes.len(), followed_tree.borrow().spatial_nodes.len());
        if !Arc::ptr_eq(&followed_tree.borrow(), tree) {
            *followed_tree.borrow_mut() = tree.clone();
        }
    }
}

impl SpatialNodeTransforms for WorldTransformsWorkedOutAsRead<'_> {
    fn spatial_node_count(&self) -> usize {
        self.worked_out.borrow().entry_index_by_spatial_index.len()
    }

    fn entry_of(&self, node: SpatialNodeIndex) -> EntryOfSpatialNode {
        let mut worked_out = self.worked_out.borrow_mut();
        if let Some(entry) = worked_out.entry_of(node) {
            return entry;
        }
        let followed_tree;
        let tree: &VisualContextTree = match &self.tree {
            TreeRead::Borrowed(tree) => tree,
            TreeRead::Followed(tree) => {
                followed_tree = tree.borrow();
                &followed_tree
            }
        };
        let scroll_offsets: &[FloatPoint] = match &self.scroll_offsets {
            ScrollOffsetsRead::Borrowed(scroll_offsets) => scroll_offsets,
            ScrollOffsetsRead::Shared(scroll_offsets) => scroll_offsets,
        };
        // The nodes `WorldTransforms::new` fills: those the tree has not removed.
        let has_entry_to_work_out = |node: SpatialNodeIndex| {
            tree.spatial_nodes
                .get(node.0 as usize)
                .is_some_and(|node| node.data.is_live())
        };
        if !has_entry_to_work_out(node) {
            return EntryOfSpatialNode::of_node_without_entry(node);
        }
        let mut waiting = std::mem::take(&mut worked_out.nodes_waiting_for_an_entry_they_read);
        waiting.push(node);
        worked_out.entry_index_by_spatial_index[node.0 as usize] = ENTRY_BEING_WORKED_OUT;
        while let Some(&current) = waiting.last() {
            let local = tree.local_transform(current, scroll_offsets);
            let parent = (current.0 != 0).then(|| tree.spatial_nodes[current.0 as usize].parent);
            let element_establishing_sorting_context = local
                .sorting_context_root
                .and_then(|root| element_establishing_sorting_context_of(tree, root));
            // A node that waits for its own entry further down is read as a filled table reads it there, where it is
            // filled after the node that reads it: without an entry.
            let read_without_entry = [parent, element_establishing_sorting_context, local.backface_plane_root]
                .into_iter()
                .flatten()
                .find(|&read| {
                    has_entry_to_work_out(read) && worked_out.entry_index_by_spatial_index[read.0 as usize] == NO_ENTRY
                });
            if let Some(read) = read_without_entry {
                worked_out.entry_index_by_spatial_index[read.0 as usize] = ENTRY_BEING_WORKED_OUT;
                waiting.push(read);
                continue;
            }
            let entry = entry_of_spatial_node(
                tree,
                current,
                local,
                self.root_parent_matrix,
                self.raster_root,
                |read| {
                    worked_out
                        .entry_of(read)
                        .unwrap_or_else(|| EntryOfSpatialNode::of_node_without_entry(read))
                },
            );
            worked_out.entry_index_by_spatial_index[current.0 as usize] = worked_out.entries.len() as u32;
            worked_out.entries.push(entry);
            waiting.pop();
        }
        worked_out.nodes_waiting_for_an_entry_they_read = waiting;
        worked_out
            .entry_of(node)
            .expect("the node has the entry worked out for it last")
    }
}

fn corners_of(rect: FloatRect) -> [(f32, f32); 4] {
    [
        (rect.x, rect.y),
        (rect.right(), rect.y),
        (rect.x, rect.bottom()),
        (rect.right(), rect.bottom()),
    ]
}

fn bounds_of_corners(corners: [(f32, f32); 4]) -> FloatRect {
    let (left, right) = corners
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), &(x, _)| {
            (left.min(x), right.max(x))
        });
    let (top, bottom) = corners
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(top, bottom), &(_, y)| {
            (top.min(y), bottom.max(y))
        });
    FloatRect::new(left, top, right - left, bottom - top)
}

fn corners_projected_if_in_front_of_eye(matrix: FloatMatrix4x4, corners: [(f32, f32); 4]) -> Option<[(f32, f32); 4]> {
    const SMALLEST_W_IN_FRONT_OF_EYE: f32 = 0.00001;
    let corners = corners.map(|(x, y)| matrix.map_vector4([x, y, 0.0, 1.0]));
    if corners.iter().any(|corner| corner[3] <= SMALLEST_W_IN_FRONT_OF_EYE) {
        return None;
    }
    Some(corners.map(|corner| (corner[0] / corner[3], corner[1] / corner[3])))
}

pub(crate) fn bounds_of_projected_rect_if_corners_in_front_of_eye(
    matrix: FloatMatrix4x4,
    rect: FloatRect,
) -> Option<FloatRect> {
    corners_projected_if_in_front_of_eye(matrix, corners_of(rect)).map(bounds_of_corners)
}

/// The bounds of the points of the z = 0 plane that `matrix` projects into `rect`, if each corner of the rect is where a
/// point of the plane in front of the eye projects.
pub(crate) fn bounds_on_plane_of_rect_it_projects_onto(matrix: FloatMatrix4x4, rect: FloatRect) -> Option<FloatRect> {
    let corners = corners_on_plane_projecting_onto(matrix, corners_of(rect))?;
    Some(bounds_of_corners(corners)).filter(|bounds| is_finite_rect(*bounds))
}

/// The points of the z = 0 plane that project through `matrix` onto `points`, if each is where a point in front of the
/// eye projects. The points of the plane then bound every point that projects into the quad of `points`.
fn corners_on_plane_projecting_onto(matrix: FloatMatrix4x4, points: [(f32, f32); 4]) -> Option<[(f32, f32); 4]> {
    let m = &matrix.elements;
    let plane_to_root = [0, 1, 3].map(|row| [0, 1, 3].map(|column| m[row][column] as f64));
    let root_to_plane = inverse_of_3x3(plane_to_root)?;
    let points = points.map(|(x, y)| root_to_plane.map(|row| row[0] * x as f64 + row[1] * y as f64 + row[2]));
    if points.iter().any(|point| point[2] <= 0.0) {
        return None;
    }
    Some(points.map(|point| ((point[0] / point[2]) as f32, (point[1] / point[2]) as f32)))
}

fn inverse_of_3x3(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let cofactor = |row: usize, column: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((column + 1) % 3, (column + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let determinant = m[0][0] * cofactor(0, 0) + m[0][1] * cofactor(0, 1) + m[0][2] * cofactor(0, 2);
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    Some([0, 1, 2].map(|row| [0, 1, 2].map(|column| cofactor(column, row) / determinant)))
}

fn map_rect_through(matrix: FloatMatrix4x4, rect: FloatRect) -> FloatRect {
    RectMapping::new(matrix).map_rect(rect)
}

/// A matrix that maps rects, with the check for a 2D affine matrix done once.
#[derive(Clone, Copy)]
pub enum RectMapping {
    Affine(AffineTransform),
    Projective(FloatMatrix4x4),
}

impl RectMapping {
    pub fn new(matrix: FloatMatrix4x4) -> Self {
        if matrix.is_2d_affine() {
            return Self::Affine(matrix.extract_2d_affine());
        }
        Self::Projective(matrix)
    }

    pub fn map_rect(&self, rect: FloatRect) -> FloatRect {
        match self {
            Self::Affine(affine) => affine.map_rect(rect),
            Self::Projective(matrix) => map_rect_through_matrix(*matrix, rect, MINIMUM_PROJECTION_W),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_nodes::{backface_visibility, transform};
    use super::*;

    #[test]
    fn a_raster_of_a_subtree_in_its_own_coordinates_culls_the_back_faces_the_frame_culls() {
        let mut tree = VisualContextTree::create(transform(FloatMatrix4x4::identity()));
        let flipped = tree.append_spatial(
            SpatialData::Transform(transform(scale_matrix(-1.0, 1.0, -1.0))),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let marker = tree.append_spatial(backface_visibility(VISUAL_VIEWPORT_NODE_INDEX), flipped);
        let world_with_raster_root = |raster_root| {
            WorldTransformsWorkedOutAsRead::new(
                &tree,
                &[] as &[FloatPoint],
                Some(FloatMatrix4x4::identity()),
                raster_root,
                EntriesWorkedOutAsRead::default(),
            )
        };
        assert!(world_with_raster_root(None).is_backface_culled(marker));
        let raster = world_with_raster_root(Some(RasterRoot {
            anchor: flipped,
            raster_scale: 2.0,
            room_before_origin: 0.0,
        }));
        assert!(raster.draw_matrix(marker) == scale_matrix(2.0, 2.0, 1.0));
        assert!(raster.is_backface_culled(marker));
    }
}
