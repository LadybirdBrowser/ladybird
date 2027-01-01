/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What WebContent last sent a context to draw, and the visual context tree it is drawn with: the one WebContent sent, with the visual viewport this context has pinch-zoomed or panned since, and with its visual animations sampled.

use crate::layer_plan::{LayerPlan, PreparedLayerPlan, WantedLayerPlan};
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::animated_transform_spaces::nodes_that_can_anchor_spaces_in_motion;
use libcompositing_rust::display_list::commands::{CanvasId, ClipMode, SpatialNodeIndex};
use libcompositing_rust::scrolling::{DisplayList, ScrollStateSnapshot, TransformWithOrigin};
use libcompositing_rust::visual_animation::VisualAnimationSample;
use libcompositing_rust::visual_context::{
    ClipNodeData, SpatialData, SpatialNodeTransforms, TransformInMotion, VisualContextTree, WorldTransforms,
};
use libgfx_rust::{
    AffineTransform, FloatMatrix4x4, FloatPoint, FloatRect, IntRect, IntSize, enclosing_int_rect, multiply_affine,
    scale_matrix,
};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::io::Write;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

pub struct PreparedVisualContextTree {
    pub published: Arc<VisualContextTree>,
    pub for_layer_plans: Arc<VisualContextTree>,
}

impl PreparedVisualContextTree {
    pub fn new(published: Arc<VisualContextTree>) -> Self {
        let for_layer_plans = VisualContextTree::with_visual_viewport_at_identity(&published);
        Self {
            published,
            for_layer_plans,
        }
    }
}

/// The scene's plan and the identity of the list it was made for.
struct HeldLayerPlan {
    plan: LayerPlan,
    display_list: Weak<DisplayList>,
}

#[derive(Default)]
pub struct ContextScene {
    display_list: Option<Rc<DisplayList>>,
    visual_context_tree: Option<Arc<VisualContextTree>>,
    // The dependency order is fixed until a different tree is published, even as the offsets change.
    sticky_nodes: OnceCell<Box<[SpatialNodeIndex]>>,
    layer_plan: Option<HeldLayerPlan>,
    async_visual_viewport_transform: Option<TransformWithOrigin>,
    visual_context_tree_for_compositing: Option<Arc<VisualContextTree>>,
    sampled_visual_context_tree: Option<Arc<VisualContextTree>>,
    samples_of_visual_animations: Option<SamplesOfVisualAnimations>,
    has_active_visual_animations: bool,
    /// The published tree with its visual viewport at identity, which plans of layers are made under. It stays the
    /// same copy while the trees WebContent publishes differ from it only in the visual viewport, and in where the
    /// transforms in motion are within their bounds.
    tree_of_layer_plans: Option<Arc<VisualContextTree>>,
    transforms_in_motion: Arc<[TransformInMotion]>,
    /// The tree of layer plans with its visual viewport at a raster scale other than 1, by that scale and the number of
    /// the copy of the tree of layer plans.
    tree_at_raster_scale: Option<(i32, u64, Arc<VisualContextTree>)>,
    sampled_raster_tree: Option<SampledRasterTree>,
    /// The raster scale frames hold while the compositor zooms the page, or none at rest.
    raster_scale_while_zooming: Option<i32>,
    /// The scroll nodes of the scrollers in use, in the order of their indices.
    scrollers_in_use: Arc<[SpatialNodeIndex]>,
    /// The canvases the display list draws that are still, in the order of their IDs.
    still_canvases: Arc<[CanvasId]>,
}

/// The values the visual animations took when the compositor last sampled them, and the time of that sample. A sample
/// at which no animation takes another value, as between two steps of a stepped easing, keeps the values it had, so
/// that the trees that hold them stay the same copies and frames keep what they worked out of those.
struct SamplesOfVisualAnimations {
    time_ns: i64,
    values: Rc<[Option<VisualAnimationSample>]>,
}

/// The tree frames raster with, holding the samples of the visual animations, with the number of the copy the samples
/// were written into and the values of the samples.
struct SampledRasterTree {
    copy_without_samples: u64,
    /// Of the published tree the transforms in motion were taken from, if there are any.
    copy_of_transforms_in_motion: Option<u64>,
    values_of_samples: Option<Rc<[Option<VisualAnimationSample>]>>,
    tree: Arc<VisualContextTree>,
}

/// What sampling the visual animations for a frame found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdvanceOfVisualAnimations {
    pub some_animation_is_active: bool,
    /// Whether an animation took another value than at the sample before, which a frame is to show.
    pub some_animation_took_another_value: bool,
}

/// What a frame rasters the page with and how it shows that raster.
pub struct RasterOfFrame {
    pub visual_context_tree: Arc<VisualContextTree>,
    pub raster_to_frame: Option<AffineTransform>,
    /// How many raster pixels the frame rasters each device pixel of the layout viewport at: a power of two, at which
    /// the rects of a plan stay on whole pixels.
    pub raster_scale: i32,
}

// A scale this close to another shows the raster at that scale.
const SCALE_ROUNDING_OF_RASTER_TO_FRAME: f32 = 1e-4;
const LARGEST_RASTER_SCALE: i32 = 8;

const DISTANCE_CONTENT_COUNTS_AS_VISIBLE_WITHIN: i32 = 256;

/// The raster scale of frames that show the page zoomed by `zoom` at rest: the smallest power of two the zoom does not
/// pass, so that frames scale their raster down, by at most half.
fn raster_scale_at_rest_for(zoom: f32) -> i32 {
    let mut raster_scale = 1;
    while raster_scale < LARGEST_RASTER_SCALE
        && (raster_scale as f32) < zoom * (1.0 - SCALE_ROUNDING_OF_RASTER_TO_FRAME)
    {
        raster_scale *= 2;
    }
    raster_scale
}

/// The largest power of two, from 1, that `zoom` reaches.
fn largest_raster_scale_reached_by(zoom: f32) -> i32 {
    let mut raster_scale = 1;
    while raster_scale < LARGEST_RASTER_SCALE
        && (raster_scale * 2) as f32 <= zoom * (1.0 + SCALE_ROUNDING_OF_RASTER_TO_FRAME)
    {
        raster_scale *= 2;
    }
    raster_scale
}

/// The raster scale of frames that show the page zoomed by `zoom` while the compositor zooms it, which keeps `held` for
/// as long as frames scale it by between half and twice: past twice, the largest power of two the zoom reaches, and
/// below half, the scale at rest.
fn raster_scale_while_zooming_to(held: i32, zoom: f32) -> i32 {
    let frame_scales_held_by = zoom / held as f32;
    if frame_scales_held_by > 2.0 {
        largest_raster_scale_reached_by(zoom)
    } else if frame_scales_held_by < 0.5 {
        raster_scale_at_rest_for(zoom)
    } else {
        held
    }
}

/// How a frame that places the layout viewport in its pixels through `viewport_to_frame` maps a raster of the tree of
/// layer plans at `raster_scale` to its pixels through the visual viewport `transform`: none where it shows the raster
/// as it is, a translation alone rounded to whole pixels, or a scale and a translation. A visual viewport that does more
/// than scale and translate the page, which no page gets, is left out.
fn raster_to_frame_through_visual_viewport(
    transform: &TransformWithOrigin,
    raster_scale: i32,
    viewport_to_frame: AffineTransform,
) -> Option<AffineTransform> {
    let matrix = transform.matrix_including_origin();
    let visual_viewport = matrix
        .is_2d_affine()
        .then(|| matrix.extract_2d_affine())
        .filter(|visual_viewport| {
            visual_viewport.b() == 0.0
                && visual_viewport.c() == 0.0
                && visual_viewport.a() > 0.0
                && visual_viewport.d() > 0.0
                && visual_viewport.values.iter().all(|value| value.is_finite())
        })
        .unwrap_or(AffineTransform::identity());
    let raster_to_layout_viewport = 1.0 / raster_scale as f32;
    let raster_to_frame = multiply_affine(viewport_to_frame, visual_viewport)
        .scaled(raster_to_layout_viewport, raster_to_layout_viewport);
    let keeps_size = |scale: f32| (scale - 1.0).abs() <= SCALE_ROUNDING_OF_RASTER_TO_FRAME;
    if !keeps_size(raster_to_frame.a()) || !keeps_size(raster_to_frame.d()) {
        return Some(raster_to_frame);
    }
    let (x, y) = (raster_to_frame.e().round(), raster_to_frame.f().round());
    (x != 0.0 || y != 0.0).then(|| AffineTransform::new(1.0, 0.0, 0.0, 1.0, x, y))
}

impl ContextScene {
    pub fn install(
        &mut self,
        display_list: Rc<DisplayList>,
        visual_context_tree: PreparedVisualContextTree,
        now: MonotonicTime,
    ) {
        self.display_list = Some(display_list);
        self.take_visual_context_tree(visual_context_tree, now);
    }

    fn take_visual_context_tree(&mut self, visual_context_tree: PreparedVisualContextTree, now: MonotonicTime) {
        self.take_visual_context_tree_unless_content_is_unchanged(visual_context_tree);
        let visual_context_tree = self.visual_context_tree.as_ref().unwrap();
        self.has_active_visual_animations = visual_context_tree.has_active_visual_animation_at(now.nanoseconds());
        // A replacement tree can be presented before the next vsync. Keep the time of the most recent sample so that
        // presentation remains continuous, but sample dormant and completed descriptors at the current boundary when
        // necessary.
        let sample_time_ns = if !visual_context_tree.has_visual_animations() {
            None
        } else if !self.has_active_visual_animations {
            Some(now.nanoseconds())
        } else {
            self.samples_of_visual_animations
                .as_ref()
                .map(|samples| samples.time_ns)
        };
        match sample_time_ns {
            Some(sample_time_ns) => {
                self.sample_visual_animations_at(sample_time_ns);
            }
            None => self.samples_of_visual_animations = None,
        }
    }

    /// Samples the visual animations of the tree at `time_ns`, and answers whether any of them took another value than
    /// at the sample before.
    fn sample_visual_animations_at(&mut self, time_ns: i64) -> bool {
        let values = self
            .visual_context_tree
            .as_ref()
            .unwrap()
            .visual_animation_samples_at(time_ns);
        if let Some(samples) = &mut self.samples_of_visual_animations
            && *samples.values == *values
        {
            samples.time_ns = time_ns;
            return false;
        }
        self.samples_of_visual_animations = Some(SamplesOfVisualAnimations {
            time_ns,
            values: values.into(),
        });
        self.sampled_visual_context_tree = None;
        true
    }

    // Keeping the held tree keeps what frames cached under the number of its copy, and the main thread publishes most
    // lists with the content of the tree before.
    fn take_visual_context_tree_unless_content_is_unchanged(&mut self, tree: PreparedVisualContextTree) {
        if self
            .visual_context_tree
            .as_ref()
            .is_some_and(|held| held.has_same_content_as(&tree.published))
        {
            return;
        }
        self.invalidate_visual_context_tree_for_compositing();
        self.sticky_nodes.take();
        self.visual_context_tree = Some(tree.published);
        self.renew_tree_of_layer_plans(&tree.for_layer_plans);
    }

    fn renew_tree_of_layer_plans(&mut self, for_layer_plans: &Arc<VisualContextTree>) {
        let mut bounds_changed = false;
        let transforms_in_motion: Vec<TransformInMotion> = self
            .transforms_in_motion
            .iter()
            .filter_map(|in_motion| {
                let widened = match for_layer_plans
                    .spatial_nodes
                    .get(in_motion.node.0 as usize)
                    .map(|node| &node.data)
                {
                    Some(SpatialData::Transform(transform)) if in_motion.holds(transform) => return Some(*in_motion),
                    Some(SpatialData::Transform(transform)) => in_motion.widened_to_hold(transform),
                    _ => None,
                };
                bounds_changed = true;
                widened
            })
            .collect();
        if bounds_changed {
            self.transforms_in_motion = transforms_in_motion.into();
        }
        if self.transforms_in_motion.is_empty() {
            self.tree_of_layer_plans = Some(VisualContextTree::tree_of_layer_plans_for(
                for_layer_plans,
                self.tree_of_layer_plans.as_ref(),
            ));
            return;
        }
        if self.tree_of_layer_plans.as_ref().is_some_and(|held| {
            *held.transforms_in_motion() == *self.transforms_in_motion
                && held.plans_hold_for_transforms_of(for_layer_plans)
        }) {
            return;
        }
        let mut tree = (**for_layer_plans).clone();
        tree.set_transforms_in_motion(self.transforms_in_motion.clone());
        self.tree_of_layer_plans = Some(Arc::new(tree));
    }

    /// Those of `nodes` whose content can have layers of its own while their transforms are in motion, each with the area
    /// of the viewport, and of a little around it, that their content shows in.
    pub fn visible_areas_of_transforms_that_can_have_layers(
        &self,
        nodes: &[SpatialNodeIndex],
        viewport_rect: IntRect,
        scroll_offsets: &[FloatPoint],
    ) -> Vec<(SpatialNodeIndex, i64)> {
        let (Some(list), Some(tree)) = (&self.display_list, &self.visual_context_tree) else {
            return Vec::new();
        };
        let nodes = nodes_that_can_anchor_spaces_in_motion(tree, nodes);
        if nodes.is_empty() {
            return Vec::new();
        }
        let mut position_of_node_at_or_above: Vec<Option<usize>> = vec![None; tree.spatial_nodes.len()];
        tree.visit_spatial_nodes_parents_first(|index| {
            position_of_node_at_or_above[index] = nodes
                .binary_search(&SpatialNodeIndex(index as u32))
                .ok()
                .or(position_of_node_at_or_above[tree.spatial_nodes[index].parent.0 as usize]);
        });
        let world = WorldTransforms::new(tree, scroll_offsets, None);
        let near_viewport = viewport_rect
            .inflated_edges(
                DISTANCE_CONTENT_COUNTS_AS_VISIBLE_WITHIN,
                DISTANCE_CONTENT_COUNTS_AS_VISIBLE_WITHIN,
                DISTANCE_CONTENT_COUNTS_AS_VISIBLE_WITHIN,
                DISTANCE_CONTENT_COUNTS_AS_VISIBLE_WITHIN,
            )
            .to_float();
        let mut visible_rects = vec![FloatRect::default(); nodes.len()];
        for run in list.storage().runs() {
            let Some(position) = position_of_node_at_or_above[run.context.spatial.0 as usize] else {
                continue;
            };
            let visible_rect = tree
                .clip_chain_from(run.context.clip)
                .filter_map(|clip| {
                    let node = &tree.clip_nodes[clip.0 as usize];
                    match &node.data {
                        ClipNodeData::Rect(clip) if clip.mode == ClipMode::Intersect => {
                            Some(world.map_rect_to_root(node.spatial, clip.rect))
                        }
                        _ => None,
                    }
                })
                .fold(
                    world
                        .map_rect_to_root(run.context.spatial, run.ink_bounds.to_float())
                        .intersected(near_viewport),
                    |visible_rect, clip_rect| visible_rect.intersected(clip_rect),
                );
            visible_rects[position] = visible_rects[position].united(visible_rect);
        }
        nodes
            .into_iter()
            .zip(visible_rects)
            .map(|(node, visible_rect)| (node, (visible_rect.width * visible_rect.height) as i64))
            .collect()
    }

    /// Takes the nodes whose transforms the page keeps changing, in the order of their indices, which plans of layers
    /// hold for within bounds from now on.
    pub fn set_nodes_in_motion(&mut self, nodes: &[SpatialNodeIndex]) {
        if self
            .transforms_in_motion
            .iter()
            .map(|in_motion| in_motion.node)
            .eq(nodes.iter().copied())
        {
            return;
        }
        let Some(tree) = &self.visual_context_tree else {
            return;
        };
        let for_layer_plans = VisualContextTree::with_visual_viewport_at_identity(tree);
        self.transforms_in_motion = nodes
            .iter()
            .filter_map(|&node| {
                let held = self
                    .transforms_in_motion
                    .iter()
                    .find(|in_motion| in_motion.node == node);
                held.copied().or_else(|| {
                    let SpatialData::Transform(transform) = &for_layer_plans.spatial_nodes.get(node.0 as usize)?.data
                    else {
                        return None;
                    };
                    TransformInMotion::starting_at(node, transform)
                })
            })
            .collect();
        self.renew_tree_of_layer_plans(&for_layer_plans);
    }

    /// Returns false, leaving everything as it was, for a tree that does not fit the installed display list.
    pub fn replace_visual_context_tree(
        &mut self,
        visual_context_tree: PreparedVisualContextTree,
        now: MonotonicTime,
    ) -> bool {
        if self.display_list.as_ref().is_none_or(|list| {
            list.compatible_visual_context_tree_structural_epoch() != visual_context_tree.published.structural_epoch
        }) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping stale visual context tree update (tree epoch {}, display list epoch {})",
                visual_context_tree.published.structural_epoch,
                self.display_list
                    .as_ref()
                    .map_or(0, |list| list.compatible_visual_context_tree_structural_epoch())
            );
            return false;
        }
        if self.display_list.as_ref().is_some_and(|list| {
            !visual_context_tree
                .published
                .display_list_contexts_are_valid(list.storage().runs())
        }) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping visual context tree update incompatible with the display list's recorded contexts"
            );
            return false;
        }
        self.take_visual_context_tree(visual_context_tree, now);
        true
    }

    pub(crate) fn wanted_layer_plan<'a>(
        &self,
        viewport_rect: IntRect,
        scroll_offsets: &'a [FloatPoint],
    ) -> Option<(Weak<DisplayList>, WantedLayerPlan<'a>)> {
        let list = self.display_list.as_ref()?;
        let tree = self.tree_of_layer_plans.as_ref()?;
        let earlier = self
            .layer_plan
            .as_ref()
            .map(|held| &held.plan.inputs)
            .filter(|inputs| Arc::ptr_eq(inputs.tree(), tree))
            .cloned();
        Some((
            Rc::downgrade(list),
            WantedLayerPlan {
                list: list.storage().clone(),
                tree: tree.clone(),
                scroll_offsets: Cow::Borrowed(scroll_offsets),
                viewport_rect,
                scrollers_in_use: self.scrollers_in_use.clone(),
                still_canvases: self.still_canvases.clone(),
                earlier,
            },
        ))
    }

    /// Takes the scroll nodes of the scrollers in use, in the order of their indices, which the plans of layers asked
    /// for from now on are made with.
    pub fn set_scrollers_in_use(&mut self, scrollers_in_use: &[SpatialNodeIndex]) {
        if *self.scrollers_in_use != *scrollers_in_use {
            self.scrollers_in_use = scrollers_in_use.into();
        }
    }

    /// Answers whether other canvases are still than before.
    pub fn set_still_canvases(&mut self, still_canvases: Vec<CanvasId>) -> bool {
        if *self.still_canvases == *still_canvases {
            return false;
        }
        self.still_canvases = still_canvases.into();
        true
    }

    pub(crate) fn reuse_layer_plan(&self, list: &Weak<DisplayList>, wanted: &WantedLayerPlan<'_>) -> Option<LayerPlan> {
        let held = self.layer_plan.as_ref()?;
        if Weak::ptr_eq(list, &held.display_list) {
            return wanted.matches(&held.plan.inputs).then(|| held.plan.clone());
        }

        // A new list can contain exactly the same chunks. Give it its own stack identity even in that case.
        let inputs = wanted.earlier.as_ref().map(|_| wanted.inputs())?;
        held.plan.inputs.plan_alike_as(&inputs).then(|| LayerPlan {
            inputs: Arc::new(inputs),
            stack: Arc::new((*held.plan.stack).clone()),
            ..held.plan.clone()
        })
    }

    pub(crate) fn hold_layer_plan(&mut self, display_list: Weak<DisplayList>, plan: LayerPlan) {
        self.layer_plan = Some(HeldLayerPlan { plan, display_list });
    }

    pub(crate) fn make_layer_plan(wanted: WantedLayerPlan<'_>) -> LayerPlan {
        PreparedLayerPlan::new(wanted, Instant::now()).into_plan("on-event-loop")
    }

    pub fn display_list(&self) -> &Option<Rc<DisplayList>> {
        &self.display_list
    }
    pub fn visual_context_tree(&self) -> &Option<Arc<VisualContextTree>> {
        &self.visual_context_tree
    }

    pub fn current_visual_context_tree(&self) -> &Arc<VisualContextTree> {
        assert!(self.display_list.is_some());
        assert!(self.visual_context_tree.is_some());
        self.visual_context_tree.as_ref().unwrap()
    }

    pub fn resolve_sticky_offsets(&self, snapshot: &mut ScrollStateSnapshot) {
        let tree = self.current_visual_context_tree();
        let nodes = self
            .sticky_nodes
            .get_or_init(|| tree.sticky_nodes_in_dependency_order().collect());
        for &node in nodes {
            let offset = tree.sticky_offset(node, snapshot.device_offsets());
            snapshot.set_device_offset_for_index(node, offset);
        }
    }

    pub fn count_of_transforms_in_motion(&self) -> usize {
        self.transforms_in_motion.len()
    }

    pub fn visual_context_tree_for_compositing(&mut self) -> &Arc<VisualContextTree> {
        if let Some(transform) = self.async_visual_viewport_transform
            && self.visual_context_tree_for_compositing.is_none()
        {
            self.sampled_visual_context_tree = None;
            self.visual_context_tree_for_compositing = Some(Arc::new(
                self.current_visual_context_tree()
                    .with_visual_viewport_transform(&transform),
            ));
        }
        let unsampled_tree = self
            .visual_context_tree_for_compositing
            .as_ref()
            .unwrap_or_else(|| self.visual_context_tree.as_ref().unwrap());
        let Some(samples) = &self.samples_of_visual_animations else {
            return unsampled_tree;
        };
        if self.sampled_visual_context_tree.is_none() {
            self.sampled_visual_context_tree = Some(Arc::new(
                unsampled_tree.with_samples_of_visual_animations(&samples.values),
            ));
        }
        self.sampled_visual_context_tree.as_ref().unwrap()
    }

    /// A frame rasters the tree of layer plans at a power of two of the layout viewport's device pixels, at least as
    /// many as `viewport_to_frame` places each of them in the frame with, and maps the raster to its pixels through the
    /// visual viewport and through `viewport_to_frame`.
    pub fn raster_of_frame(&mut self, viewport_to_frame: AffineTransform) -> RasterOfFrame {
        let scale_of_viewport_in_frame = viewport_to_frame.a().max(viewport_to_frame.d());
        let raster_scale = raster_scale_at_rest_for(scale_of_viewport_in_frame).max(self.raster_scale_of_frames());
        RasterOfFrame {
            visual_context_tree: self.sampled_tree_at_raster_scale(raster_scale),
            raster_to_frame: raster_to_frame_through_visual_viewport(
                &self.visual_viewport_transform(),
                raster_scale,
                viewport_to_frame,
            ),
            raster_scale,
        }
    }

    /// Document crops use layout viewport device pixels, regardless of how the user has pinched or panned.
    pub fn raster_of_document(&mut self, translation: AffineTransform) -> RasterOfFrame {
        RasterOfFrame {
            visual_context_tree: self.sampled_tree_at_raster_scale(1),
            raster_to_frame: (!translation.is_identity()).then_some(translation),
            raster_scale: 1,
        }
    }

    /// The raster scale of frames: the one they hold while the compositor zooms the page, and the one for the zoom at
    /// rest.
    pub fn raster_scale_of_frames(&self) -> i32 {
        self.raster_scale_while_zooming
            .unwrap_or_else(|| raster_scale_at_rest_for(self.visual_viewport_magnification()))
    }

    /// Zooms the visual viewport to `transform` for a step of a pinch, which frames show from a raster they hold the
    /// scale of until the zoom leaves the range they scale it by.
    pub fn zoom_visual_viewport(&mut self, transform: TransformWithOrigin) {
        let held = self.raster_scale_of_frames();
        self.set_async_visual_viewport_transform(transform);
        self.raster_scale_while_zooming = Some(raster_scale_while_zooming_to(
            held,
            self.visual_viewport_magnification(),
        ));
    }

    /// Ends the zoom of the compositor, after which frames raster at the scale for the zoom at rest. Answers whether
    /// that is another scale than the one they held.
    pub fn settle_raster_scale(&mut self) -> bool {
        let Some(held) = self.raster_scale_while_zooming.take() else {
            return false;
        };
        held != self.raster_scale_of_frames()
    }

    fn sampled_tree_at_raster_scale(&mut self, raster_scale: i32) -> Arc<VisualContextTree> {
        let tree_of_layer_plans = self
            .tree_of_layer_plans
            .clone()
            .expect("a frame draws a scene that holds a tree");
        let tree = if raster_scale == 1 {
            self.tree_at_raster_scale = None;
            tree_of_layer_plans
        } else {
            let copy_of_tree_of_layer_plans = tree_of_layer_plans.copy.number();
            match &self.tree_at_raster_scale {
                Some((scale, copy, tree)) if *scale == raster_scale && *copy == copy_of_tree_of_layer_plans => {
                    tree.clone()
                }
                _ => {
                    let tree = Arc::new(
                        tree_of_layer_plans.with_visual_viewport_transform(&TransformWithOrigin {
                            matrix: scale_matrix(raster_scale as f32, raster_scale as f32, 1.0),
                            origin: FloatPoint::default(),
                        }),
                    );
                    self.tree_at_raster_scale = Some((raster_scale, copy_of_tree_of_layer_plans, tree.clone()));
                    tree
                }
            }
        };
        let values_of_samples = self
            .samples_of_visual_animations
            .as_ref()
            .map(|samples| &samples.values);
        let some_transform_is_in_motion = !tree.transforms_in_motion().is_empty();
        let published = self
            .visual_context_tree
            .as_ref()
            .filter(|_| some_transform_is_in_motion);
        if values_of_samples.is_none() && published.is_none() {
            return tree;
        }
        let copy_without_samples = tree.copy.number();
        let copy_of_transforms_in_motion = published.map(|published| published.copy.number());
        if let Some(sampled) = &self.sampled_raster_tree
            && sampled.copy_without_samples == copy_without_samples
            && sampled.copy_of_transforms_in_motion == copy_of_transforms_in_motion
            && sampled.values_of_samples.as_ref().map(Rc::as_ptr) == values_of_samples.map(Rc::as_ptr)
        {
            return sampled.tree.clone();
        }
        let sampled = Arc::new(match (published, values_of_samples) {
            (Some(published), samples) => {
                tree.with_transforms_in_motion_of_and_samples(published, samples.map(|samples| &**samples))
            }
            (None, Some(samples)) => tree.with_samples_of_visual_animations(samples),
            (None, None) => unreachable!("a frame of the tree as it is needs no copy"),
        });
        self.sampled_raster_tree = Some(SampledRasterTree {
            copy_without_samples,
            copy_of_transforms_in_motion,
            values_of_samples: values_of_samples.cloned(),
            tree: sampled.clone(),
        });
        sampled
    }

    pub fn visual_viewport_transform(&self) -> TransformWithOrigin {
        if let Some(transform) = self.async_visual_viewport_transform {
            return transform;
        }
        if let Some(tree) = &self.visual_context_tree {
            return tree.visual_viewport_transform();
        }
        TransformWithOrigin {
            matrix: FloatMatrix4x4::identity(),
            origin: Default::default(),
        }
    }

    pub fn visual_viewport_scale(&self) -> Option<f32> {
        let tree = self.visual_context_tree.as_ref()?;
        if let Some(transform) = self.async_visual_viewport_transform {
            return Some(transform.matrix.elements[0][0]);
        }
        Some(tree.visual_viewport_transform().matrix.elements[0][0])
    }

    /// How many screen pixels a zoomed visual viewport shows one pixel of the layout viewport with. Scrollers scroll
    /// and stretch in the pixels of the layout viewport.
    pub fn visual_viewport_magnification(&self) -> f32 {
        let scale = self.visual_viewport_scale().unwrap_or(1.0);
        if scale < 1.0 { 1.0 } else { scale }
    }

    pub fn has_async_visual_viewport_transform(&self) -> bool {
        self.async_visual_viewport_transform.is_some()
    }

    pub fn set_async_visual_viewport_transform(&mut self, transform: TransformWithOrigin) {
        self.invalidate_visual_context_tree_for_compositing();
        self.async_visual_viewport_transform = Some(transform);
    }

    pub fn drop_async_visual_viewport_transform(&mut self) {
        self.invalidate_visual_context_tree_for_compositing();
        self.async_visual_viewport_transform = None;
        self.raster_scale_while_zooming = None;
    }

    /// Samples the visual animations at `now`, for a frame that shows them as of then.
    pub fn advance_visual_animations(&mut self, now: MonotonicTime) -> AdvanceOfVisualAnimations {
        let visual_context_tree = self.visual_context_tree.as_ref().unwrap();
        if !visual_context_tree.has_visual_animations() {
            return AdvanceOfVisualAnimations::default();
        }
        self.has_active_visual_animations = visual_context_tree.has_active_visual_animation_at(now.nanoseconds());
        AdvanceOfVisualAnimations {
            some_animation_is_active: self.has_active_visual_animations,
            some_animation_took_another_value: self.sample_visual_animations_at(now.nanoseconds()),
        }
    }

    /// Whether the visual animations need a frame in a viewport of `viewport_size` scrolled as `scroll_state_snapshot`
    /// tells: whether an animation still running at the time they were last sampled changes pixels that frames show,
    /// as the plan of layers the scene holds tells. Without a plan made for that viewport, every active animation needs
    /// one.
    pub fn visual_animations_need_frame(
        &self,
        scroll_state_snapshot: &ScrollStateSnapshot,
        viewport_size: IntSize,
        now: MonotonicTime,
    ) -> bool {
        let viewport_rect = IntRect::new(0, 0, viewport_size.width, viewport_size.height);
        if !self.has_active_visual_animations || viewport_rect.is_empty() {
            return false;
        }
        let Some(held) = &self.layer_plan else {
            return true;
        };
        let Some((list, wanted)) = self.wanted_layer_plan(viewport_rect, scroll_state_snapshot.device_offsets()) else {
            return true;
        };
        if !Weak::ptr_eq(&held.display_list, &list) || !wanted.matches(&held.plan.inputs) {
            return true;
        }
        let Some(part_of_viewport_frames_show) = self.part_of_layout_viewport_frames_show(viewport_rect) else {
            return true;
        };
        let sample_time_ns = self
            .samples_of_visual_animations
            .as_ref()
            .map_or(now.nanoseconds(), |samples| samples.time_ns);
        let animations = held.plan.inputs.tree().visual_animations();
        let stack = &held.plan.stack;
        stack.running_animations_can_show_within(
            |animation_index| {
                animations
                    .get(animation_index as usize)
                    .is_none_or(|animation| !animation.has_finished_at(sample_time_ns))
            },
            &stack.composite_offsets(scroll_state_snapshot.device_offsets()),
            part_of_viewport_frames_show,
        )
    }

    /// Samples the visual animations at `now` if they are running and need no frames, as no frame then does it.
    pub fn sample_visual_animations_that_need_no_frame(
        &mut self,
        scroll_state_snapshot: &ScrollStateSnapshot,
        viewport_size: IntSize,
        now: MonotonicTime,
    ) {
        if self.has_active_visual_animations
            && !self.visual_animations_need_frame(scroll_state_snapshot, viewport_size, now)
        {
            self.sample_visual_animations_at(now.nanoseconds());
        }
    }

    /// The part of the layout viewport, in its device pixels, that frames within `viewport_rect` show through the
    /// visual viewport.
    pub fn part_of_layout_viewport_frames_show(&self, viewport_rect: IntRect) -> Option<IntRect> {
        let raster_scale = self.raster_scale_of_frames();
        let shown_in_raster = match raster_to_frame_through_visual_viewport(
            &self.visual_viewport_transform(),
            raster_scale,
            AffineTransform::identity(),
        ) {
            Some(raster_to_frame) => raster_to_frame.inverse()?.map_rect(viewport_rect.to_float()),
            None => viewport_rect.to_float(),
        };
        let raster_to_layout_viewport = 1.0 / raster_scale as f32;
        let shown = FloatRect::new(
            shown_in_raster.x * raster_to_layout_viewport,
            shown_in_raster.y * raster_to_layout_viewport,
            shown_in_raster.width * raster_to_layout_viewport,
            shown_in_raster.height * raster_to_layout_viewport,
        );
        // A pixel more on each side covers the rounding of the transform.
        Some(
            enclosing_int_rect(shown)
                .inflated_edges(1, 1, 1, 1)
                .intersected(viewport_rect),
        )
    }

    fn invalidate_visual_context_tree_for_compositing(&mut self) {
        self.sampled_visual_context_tree = None;
        self.visual_context_tree_for_compositing = None;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use libcompositing_rust::animation_timing::{AnimationEffectTiming, TimeValue};
    use libcompositing_rust::display_list::builder::DisplayListBuilder;
    use libcompositing_rust::display_list::commands::{ContextRef, EffectNodeIndex, FillRect, SpatialNodeIndex};
    use libcompositing_rust::display_list::storage::DisplayListStorage;
    use libcompositing_rust::easing::{Easing, STEP_POSITION_JUMP_START};
    use libcompositing_rust::host::FfiVisualAnimationTargetKind;
    use libcompositing_rust::node_slot_id::NodeSlotId;
    use libcompositing_rust::visual_animation::{VisualAnimation, VisualAnimationKeyframe, VisualAnimationValue};
    use libcompositing_rust::visual_context::scroll_state::NO_SCROLL_STATE_SLOT;
    use libcompositing_rust::visual_context::{
        ClipNodeIndex, CompositorScrollNodeRecord, CompositorScrollTable, EffectNodeData, EffectsData, ScrollData,
        SpatialData, StickyData, TransformData, VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree,
    };
    use libgfx_rust::{Color, CompositingAndBlendingOperator, translation_matrix};
    use std::sync::Arc;

    const VIEWPORT: IntRect = IntRect::new(0, 0, 800, 600);
    const DISPLAY_LIST_ID: u64 = 7;

    fn fill_of(rect: IntRect) -> FillRect {
        FillRect {
            rect,
            color: Color::from_rgb(0, 128, 0),
            compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
            background_color_animation_effect: EffectNodeIndex::NONE,
        }
    }

    fn scene_installing(list: Arc<DisplayListStorage>, tree: Arc<VisualContextTree>) -> ContextScene {
        let display_list = DisplayList::new(
            list,
            DISPLAY_LIST_ID,
            tree.structural_epoch,
            None,
            None,
            Default::default(),
        );
        let mut scene = ContextScene::default();
        scene.install(
            Rc::new(display_list),
            PreparedVisualContextTree::new(tree),
            MonotonicTime::default(),
        );
        scene
    }

    #[test]
    fn sticky_offsets_follow_scrolls_and_a_replacement_tree() {
        let mut tree = VisualContextTree::create_identity();
        let scroller = tree.append_spatial(
            SpatialData::Scroll(ScrollData {
                state_slot: NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let original = Arc::new(tree.clone());
        let list = DisplayListStorage::recorded(&DisplayListBuilder::new().finish());
        let mut scene = scene_installing(list, original);
        let mut snapshot = ScrollStateSnapshot::default();
        snapshot.set_device_offset_for_index(scroller, FloatPoint { x: 0.0, y: -50.0 });
        scene.resolve_sticky_offsets(&mut snapshot);

        // The list remains valid, but the new tree has a sticky box where the previous tree had none.
        let sticky = tree.append_spatial(
            SpatialData::Sticky(StickyData {
                position_relative_to_scroller: FloatPoint { x: 0.0, y: 20.0 },
                containing_block_region: FloatRect::new(0.0, 0.0, 100.0, 500.0),
                inset_top: Some(0.0),
                ..StickyData::unconstrained(scroller, None, NO_SCROLL_STATE_SLOT, NodeSlotId::INVALID)
            }),
            scroller,
        );
        assert!(
            scene.replace_visual_context_tree(PreparedVisualContextTree::new(Arc::new(tree)), MonotonicTime::default())
        );
        scene.resolve_sticky_offsets(&mut snapshot);
        assert_eq!(snapshot.device_offset_for_index(sticky).y, 30.0);

        snapshot.set_device_offset_for_index(scroller, FloatPoint { x: 0.0, y: -10.0 });
        scene.resolve_sticky_offsets(&mut snapshot);
        assert_eq!(snapshot.device_offset_for_index(sticky).y, 0.0);
    }

    const VIEWPORT_SIZE: IntSize = IntSize {
        width: 800,
        height: 600,
    };
    const DOCUMENT_SCROLL_NODE: SpatialNodeIndex = SpatialNodeIndex(1);
    const BOX_ON_SCREEN: IntRect = IntRect::new(600, 400, 50, 50);
    const BOX_BELOW_SCREEN: IntRect = IntRect::new(100, 1500, 50, 50);
    const RUNS_FOREVER: f64 = f64::INFINITY;

    // A box of the document that an animation of one-second iterations, from time zero, fades out: evenly, or in
    // `step_count` steps.
    struct FadingBox {
        rect: IntRect,
        iteration_count: f64,
        step_count: Option<i32>,
    }

    const fn fading_forever(rect: IntRect) -> FadingBox {
        FadingBox {
            rect,
            iteration_count: RUNS_FOREVER,
            step_count: None,
        }
    }

    // A scene of a document that scrolls by up to 2000 px and holds `boxes`, with the plan of its layers where
    // `takes_plan` says so.
    fn scene_with_fading_boxes(boxes: &[FadingBox], takes_plan: bool) -> ContextScene {
        let mut tree = VisualContextTree::create_identity();
        let document = tree.append_spatial(
            SpatialData::Scroll(ScrollData {
                state_slot: NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        assert_eq!(document, DOCUMENT_SCROLL_NODE);
        assert!(
            tree.set_compositor_scroll_table(CompositorScrollTable {
                nodes: vec![CompositorScrollNodeRecord {
                    scroll_node_index: document,
                    parent_scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
                    scrollport_rect: VIEWPORT,
                    max_scroll_offset: FloatPoint { x: 0.0, y: 2000.0 },
                    is_viewport: true,
                    can_be_wheel_scrolled_vertically: true,
                    ..CompositorScrollNodeRecord::default()
                }]
                .into(),
                ..CompositorScrollTable::default()
            })
        );
        let document_context = ContextRef {
            spatial: document,
            ..ContextRef::default()
        };
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_of(IntRect::new(0, 0, 800, 2600)), &[], document_context);
        let keyframe = |offset: f64, opacity: f32| VisualAnimationKeyframe {
            offset,
            easing: Easing::default(),
            value: VisualAnimationValue::Opacity(opacity),
        };
        let mut animations = Vec::new();
        for fading_box in boxes {
            let effect = tree.append_effect(
                EffectNodeData::Effects(EffectsData {
                    isolation: false,
                    opacity: 1.0,
                    blend_mode: CompositingAndBlendingOperator::Normal,
                    filter: None,
                    backdrop_filter: None,
                }),
                EffectNodeIndex::NONE,
                document,
                ClipNodeIndex::NONE,
            );
            builder.append(
                &fill_of(fading_box.rect),
                &[],
                ContextRef {
                    effect,
                    ..document_context
                },
            );
            animations.push(VisualAnimation {
                target_kind: FfiVisualAnimationTargetKind::Opacity,
                node_indices: vec![effect.0],
                timing: AnimationEffectTiming {
                    iteration_duration: TimeValue::milliseconds(1000.0),
                    iteration_count: fading_box.iteration_count,
                    ..VisualAnimation::default().timing
                },
                easing: fading_box
                    .step_count
                    .map_or_else(Easing::default, |interval_count| Easing::Steps {
                        interval_count,
                        position: STEP_POSITION_JUMP_START,
                    }),
                keyframes: vec![keyframe(0.0, 1.0), keyframe(1.0, 0.0)],
                ..VisualAnimation::default()
            });
        }
        tree.set_visual_animations(animations);
        let tree = Arc::new(tree);
        let list = DisplayListStorage::recorded(&builder.finish());
        let mut scene = scene_installing(list, tree);
        if takes_plan {
            let (list, wanted) = scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            let plan = ContextScene::make_layer_plan(wanted);
            assert_eq!(plan.stack.why_list_is_one_layer, None);
            scene.hold_layer_plan(list, plan);
        }
        scene
    }

    fn view_through(scene: &mut ContextScene, visual_viewport: FloatMatrix4x4) {
        scene.set_async_visual_viewport_transform(TransformWithOrigin {
            matrix: visual_viewport,
            origin: FloatPoint::default(),
        });
    }

    fn needs_frame(scene: &ContextScene, document_scrolled_by: f32, viewport_size: IntSize, now_ns: i64) -> bool {
        let mut device_offsets = vec![FloatPoint::default(); 2];
        device_offsets[DOCUMENT_SCROLL_NODE.0 as usize] = FloatPoint {
            x: 0.0,
            y: -document_scrolled_by,
        };
        scene.visual_animations_need_frame(
            &ScrollStateSnapshot::from_device_offsets(device_offsets),
            viewport_size,
            MonotonicTime::from_nanoseconds(now_ns),
        )
    }

    #[test]
    fn every_active_animation_needs_frames_without_a_plan_made_for_the_viewport() {
        let box_below_screen = [fading_forever(BOX_BELOW_SCREEN)];
        assert!(needs_frame(
            &scene_with_fading_boxes(&box_below_screen, false),
            0.0,
            VIEWPORT_SIZE,
            0
        ));
        let scene = scene_with_fading_boxes(&box_below_screen, true);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        let wider_viewport = IntSize {
            width: 1000,
            height: 600,
        };
        assert!(needs_frame(&scene, 0.0, wider_viewport, 0));
        let empty_viewport = IntSize { width: 0, height: 0 };
        assert!(!needs_frame(&scene, 0.0, empty_viewport, 0));
    }

    #[test]
    fn an_animation_below_the_viewport_needs_frames_once_scrolled_into_view() {
        let scene = scene_with_fading_boxes(&[fading_forever(BOX_BELOW_SCREEN)], true);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        assert!(needs_frame(&scene, 1200.0, VIEWPORT_SIZE, 0));
    }

    #[test]
    fn a_zoomed_in_visual_viewport_needs_frames_only_for_animations_it_shows() {
        let mut scene = scene_with_fading_boxes(&[fading_forever(BOX_ON_SCREEN)], true);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        // Zoomed in on the top left quarter of the layout viewport, away from the box.
        view_through(&mut scene, scale_matrix(2.0, 2.0, 1.0));
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        // Panned to the bottom right quarter, which shows the box.
        let mut panned = scale_matrix(2.0, 2.0, 1.0);
        panned.elements[0][3] = -800.0;
        panned.elements[1][3] = -600.0;
        view_through(&mut scene, panned);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
    }

    #[test]
    fn a_finite_animation_needs_one_more_frame_after_it_ends() {
        let mut scene = scene_with_fading_boxes(
            &[
                FadingBox {
                    rect: BOX_ON_SCREEN,
                    iteration_count: 1.0,
                    step_count: None,
                },
                fading_forever(BOX_BELOW_SCREEN),
            ],
            true,
        );
        let (before_end_ns, past_end_ns) = (900_000_000, 1_100_000_000);
        let advance_to = |scene: &mut ContextScene, time_ns: i64| {
            scene.advance_visual_animations(MonotonicTime::from_nanoseconds(time_ns))
        };
        assert!(advance_to(&mut scene, before_end_ns).some_animation_is_active);
        // Sampled before it ended, the animation of the box on screen needs the frame that shows its end.
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, past_end_ns));
        assert!(advance_to(&mut scene, past_end_ns).some_animation_is_active);
        // The animation below the viewport runs on, and needs no frame.
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, past_end_ns));
    }

    // A transparent element that holds a box which an animation fades out forever, as the tree, the effects of the element
    // and of the box, and the list.
    fn fading_box_in_transparent_element() -> (
        VisualContextTree,
        EffectNodeIndex,
        EffectNodeIndex,
        Arc<DisplayListStorage>,
    ) {
        let mut tree = VisualContextTree::create_identity();
        let effects = |opacity: f32| {
            EffectNodeData::Effects(EffectsData {
                isolation: false,
                opacity,
                blend_mode: CompositingAndBlendingOperator::Normal,
                filter: None,
                backdrop_filter: None,
            })
        };
        let element = tree.append_effect(
            effects(0.0),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
            ClipNodeIndex::NONE,
        );
        let fading = tree.append_effect(effects(1.0), element, VISUAL_VIEWPORT_NODE_INDEX, ClipNodeIndex::NONE);
        let keyframe = |offset: f64, opacity: f32| VisualAnimationKeyframe {
            offset,
            easing: Easing::default(),
            value: VisualAnimationValue::Opacity(opacity),
        };
        tree.set_visual_animations(vec![VisualAnimation {
            target_kind: FfiVisualAnimationTargetKind::Opacity,
            node_indices: vec![fading.0],
            timing: AnimationEffectTiming {
                iteration_duration: TimeValue::milliseconds(1000.0),
                iteration_count: RUNS_FOREVER,
                ..VisualAnimation::default().timing
            },
            keyframes: vec![keyframe(0.0, 1.0), keyframe(1.0, 0.0)],
            ..VisualAnimation::default()
        }]);
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_of(VIEWPORT), &[], ContextRef::default());
        builder.append(
            &fill_of(BOX_ON_SCREEN),
            &[],
            ContextRef {
                effect: fading,
                ..ContextRef::default()
            },
        );
        (tree, element, fading, DisplayListStorage::recorded(&builder.finish()))
    }

    fn plan_layers_anew(scene: &mut ContextScene) {
        let wanted = scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
        assert!(scene.reuse_layer_plan(&wanted).is_none());
        let plan = ContextScene::make_layer_plan(wanted);
        assert_eq!(plan.stack.why_list_is_one_layer, None);
        scene.hold_layer_plan(plan);
    }

    /// A scene of that box with the plan of its layers, the size of its viewport, and the effect that the animation fades.
    pub(crate) fn scene_fading_box_in_transparent_element() -> (ContextScene, IntSize, EffectNodeIndex) {
        let (tree, _, fading, list) = fading_box_in_transparent_element();
        let mut scene = scene_installing(list, Arc::new(tree));
        plan_layers_anew(&mut scene);
        (scene, VIEWPORT_SIZE, fading)
    }

    #[test]
    fn an_animation_in_a_transparent_element_needs_frames_once_the_element_shows() {
        let (hidden_tree, element, _, list) = fading_box_in_transparent_element();
        let mut shown_tree = hidden_tree.clone();
        let EffectNodeData::Effects(effects) = &mut shown_tree.effect_nodes[element.0 as usize].data else {
            unreachable!();
        };
        effects.opacity = 1.0;

        let take_tree = |scene: &mut ContextScene, tree: &VisualContextTree| {
            let tree = PreparedVisualContextTree::new(Arc::new(tree.clone()));
            assert!(scene.replace_visual_context_tree(tree, MonotonicTime::default()));
        };

        let mut scene = scene_installing(list, Arc::new(hidden_tree.clone()));
        plan_layers_anew(&mut scene);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));

        // The plan made while the element was transparent does not hold once it shows.
        take_tree(&mut scene, &shown_tree);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        plan_layers_anew(&mut scene);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));

        take_tree(&mut scene, &hidden_tree);
        plan_layers_anew(&mut scene);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
    }

    #[test]
    fn a_plan_holds_and_frames_follow_while_a_transform_in_motion_stays_within_its_bounds() {
        let mut tree = VisualContextTree::create_identity();
        let moving = tree.append_spatial(
            SpatialData::Transform(TransformData {
                bounds: BOX_ON_SCREEN.to_float(),
                ..Default::default()
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_of(VIEWPORT), &[], ContextRef::default());
        builder.append(
            &fill_of(BOX_ON_SCREEN),
            &[],
            ContextRef {
                spatial: moving,
                ..ContextRef::default()
            },
        );
        let tree_moved_by = |x: f32| {
            let mut moved = tree.clone();
            let SpatialData::Transform(transform) = &mut moved.spatial_nodes[moving.0 as usize].data else {
                unreachable!();
            };
            transform.matrix = translation_matrix(x, 0.0, 0.0);
            PreparedVisualContextTree::new(Arc::new(moved))
        };
        let x_in_frame = |scene: &mut ContextScene| {
            let tree = scene.raster_of_frame(AffineTransform::identity()).visual_context_tree;
            tree.local_transform(moving, &[]).matrix.elements[0][3]
        };
        let layers_planned_anew = |scene: &mut ContextScene| {
            let (list, wanted) = scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            if scene.reuse_layer_plan(&list, &wanted).is_some() {
                return None;
            }
            let plan = ContextScene::make_layer_plan(wanted);
            let layer_count = plan.stack.layers().len();
            scene.hold_layer_plan(list, plan);
            Some(layer_count)
        };
        let now = MonotonicTime::default();
        let tree_at_start = Arc::new(tree.clone());
        let list = DisplayListStorage::recorded(&builder.finish());
        let mut scene = scene_installing(list, tree_at_start);
        assert_eq!(layers_planned_anew(&mut scene), Some(1));
        assert!(scene.replace_visual_context_tree(tree_moved_by(10.0), now));
        assert_eq!(layers_planned_anew(&mut scene), Some(1));

        scene.set_nodes_in_motion(&[moving]);
        assert_eq!(layers_planned_anew(&mut scene), Some(2));
        for x in [20.0, 30.0, 40.0] {
            assert!(scene.replace_visual_context_tree(tree_moved_by(x), now));
            assert_eq!(layers_planned_anew(&mut scene), None);
            assert_eq!(x_in_frame(&mut scene), x);
        }
        let past_bounds = 500.0;
        assert!(scene.replace_visual_context_tree(tree_moved_by(past_bounds), now));
        assert_eq!(layers_planned_anew(&mut scene), Some(2));
        assert_eq!(x_in_frame(&mut scene), past_bounds);

        scene.set_nodes_in_motion(&[]);
        assert_eq!(layers_planned_anew(&mut scene), Some(1));
        assert_eq!(x_in_frame(&mut scene), past_bounds);
    }

    #[test]
    fn a_stepped_animation_takes_another_value_and_frames_another_tree_only_at_its_steps() {
        let mut scene = scene_with_fading_boxes(
            &[FadingBox {
                rect: BOX_ON_SCREEN,
                iteration_count: RUNS_FOREVER,
                step_count: Some(4),
            }],
            true,
        );
        let mut value_changed_and_tree_of_frame_at = |time_ms: i64| {
            let advance = scene.advance_visual_animations(MonotonicTime::from_nanoseconds(time_ms * 1_000_000));
            (
                advance.some_animation_took_another_value,
                scene.raster_of_frame(AffineTransform::identity()).visual_context_tree,
            )
        };
        let (_, tree_within_first_step) = value_changed_and_tree_of_frame_at(50);
        let (value_changed, tree) = value_changed_and_tree_of_frame_at(200);
        assert!(!value_changed);
        assert!(Arc::ptr_eq(&tree, &tree_within_first_step));
        let (value_changed, tree) = value_changed_and_tree_of_frame_at(300);
        assert!(value_changed);
        assert!(!Arc::ptr_eq(&tree, &tree_within_first_step));
    }
}
