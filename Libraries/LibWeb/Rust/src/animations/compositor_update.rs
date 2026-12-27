/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which animations of a document the compositor runs, which it replaces, and which are throttled, as a rendering
//! update decides it, and the wakeups that keep the main thread's view of them current. The host answers what the
//! layout, paint and observer state of the document says of their targets.

use super::animation::{AnimationCell, AnimationHandle};
use super::composite_order::composite_order;
use super::document_animations::{DocumentAnimationSetKind, DocumentAnimations};
use super::effect::{AnimationEffectCell, AnimationEffectId, CompositorAnimationStateAccess, EffectFlag, EffectHandle};
use super::ffi::{FfiKeepAlive, element_tree_order};
use super::host_timing::{FfiAnimationKind, FfiAnimationTimingState, FfiCompositorAnchorKind};
use super::keyframes::{KeyframeSet, KeyframeValue};
use super::throttling::{
    can_skip_per_frame_animation_tick, can_skip_per_frame_style_update, is_held_in_skipped_contents,
};
use super::timing::{AnimationEffectPhase, AnimationPlayState, TimeValueType};
use crate::css::absolutize::{Absolutized, ElementFacts, absolutize_with_element_facts};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{keyword, overflow, positioning, transform_box, vector_effect};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels, FfiCssPixelSize};
use crate::css::property_metadata::property_id;
use crate::css::selector::{PseudoElementType, pseudo_element_from_ffi};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData, retain_style_value};
use crate::css::transform_functions::multiply_transform_functions;
use crate::dom::attributes::{HTML_NAMESPACE, SVG_NAMESPACE};
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::document_element;
use crate::dom::element::as_element;
use crate::dom::intersection_observation::{CompositorObservations, TransformObservationQuery};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::units_equal_ascii;
use crate::fast_hash::{FastMap, FastSet};
use crate::html::body::body_element;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::layout::row_reads::RowSnapshot;
use crate::painting::client_rects::bounding_client_rect;
use crate::painting::css_filter;
use crate::painting::ffi::background_color_can_be_compositor_animated;
use crate::painting::ffi::committed_transform_reference_box;
use crate::painting::host::{
    FfiCompositorAnimationBuildOutcome, FfiCompositorAnimationHost, FfiCompositorAnimationRequest,
    FfiCompositorAnimationTiming, FfiVisualAnimationTargetKind, TARGETED_TRANSFORM_PROPERTY_ROTATE,
    TARGETED_TRANSFORM_PROPERTY_SCALE, TARGETED_TRANSFORM_PROPERTY_TRANSFORM, TARGETED_TRANSFORM_PROPERTY_TRANSLATE,
};
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::style_queries;
use crate::painting::viewport_mapping::FfiViewportMapping;
use crate::painting::visual_animation_builder::{
    CompositorAnimationEffectState, Host, Request, effect_only_translates_horizontally, effect_transform_preserves_axes,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use libcompositing_rust::easing::Easing;
use libgfx_rust::FloatMatrix4x4;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

/// The target of an effect as the host's `DOM::AbstractElement`: the host's `DOM::Element`, and the host's
/// `PseudoElement` where `has_pseudo_element`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FfiCompositorTarget {
    pub element: NonNull<c_void>,
    pub has_pseudo_element: bool,
    pub pseudo_element: u8,
}

/// A visual context node the host forces on a box for a compositor animation.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FfiCompositorFrameKind {
    EffectsLayer,
    BackgroundColor,
}

/// What the host prepares a compositor animation of an effect for: the target kind, and the target and its box.
/// `checked` asks the host to check that the compositor can run the animation for the box too.
#[repr(C)]
pub struct FfiCompositorAnimationPreparation {
    pub target_kind: u8,
    pub target: FfiCompositorTarget,
    pub layout_node: NodeSlotId,
    pub checked: bool,
}

/// What a paint-only effect animates, as far as proving its target offscreen goes.
struct OffscreenPaintQuery {
    targets_only_opacity: bool,
    targets_opacity: bool,
    /// Whether nothing the effect animates paints outside the border box of the target.
    paint_stays_within_border_box: bool,
    /// Whether the effect animates only properties that SVG descendants of the target cannot paint elsewhere.
    can_include_svg_descendants: bool,
}

/// A target of an in-effect transform animation, which an observation of a transformed subtree tells apart.
struct TransformAnimationTarget {
    element: NonNull<c_void>,
    effect: AnimationEffectId,
}

/// The transform animation of an effect whose effect on the intersection observations a pass asks about.
struct TransformObservation<'p, 'a> {
    pass: &'p Pass<'a>,
    effect: AnimationEffectId,
    only_translates_horizontally: bool,
    transform_targets: &'p [TransformAnimationTarget],
}

impl TransformObservationQuery for TransformObservation<'_, '_> {
    fn only_translates_horizontally(&self) -> bool {
        self.only_translates_horizontally
    }

    fn observation_has_another_transform_animation(
        &self,
        animated_target: NodeRef,
        observation_target: NodeRef,
    ) -> bool {
        self.transform_targets.iter().any(|transform_target| {
            if transform_target.effect == self.effect {
                return false;
            }
            // SAFETY: The effect keeps its target alive.
            let effect_target = unsafe { NodeRef::from_cell_unchecked(transform_target.element.cast()) };
            is_shadow_including_inclusive_descendant_of(effect_target, animated_target)
                && is_shadow_including_inclusive_descendant_of(observation_target, effect_target)
        })
    }

    fn ancestor_transform_can_map_horizontal_motion_to_vertical(
        &self,
        animated_target: NodeRef,
        observation_root: NodeRef,
    ) -> bool {
        self.pass
            .ancestor_transform_can_map_horizontal_motion_to_vertical(animated_target, observation_root)
    }
}

crate::stage::main_thread_ffi_entries!();

/// What the host answers and does for an update of a document's compositor animations, with `context`.
#[repr(C)]
pub struct FfiCompositorUpdateHost {
    pub context: *mut c_void,
    pub document_host: *const DocumentHost,
    pub read: *const BegunRead,
    /// The size of the document's viewport, and the mapping of its viewport, which the host keeps current.
    pub viewport_size: FfiCssPixelSize,
    pub viewport_mapping: *const FfiViewportMapping<'static>,
    pub force_dark_applies: bool,
    pub has_throttled_animation_style_update: bool,
    pub time_origin: f64,
    pub has_last_animation_frame_timestamp: bool,
    pub last_animation_frame_timestamp: f64,
    pub keep_alive: FfiKeepAlive,
    pub layout_node: unsafe extern "C" fn(context: *mut c_void, target: FfiCompositorTarget) -> NodeSlotId,
    /// Has the box retain content that its compositor animations may show, or stop retaining it.
    pub set_retains_animated_content:
        unsafe extern "C" fn(context: *mut c_void, layout_node: NodeSlotId, retains: bool),
    /// Fills in what the host knows of the request and the host the keyframes' values resolve with, answering whether
    /// the compositor can run the animation.
    pub prepare_compositor_animation: unsafe extern "C" fn(
        context: *mut c_void,
        preparation: &FfiCompositorAnimationPreparation,
        request: *mut c_void,
        keyframe_host: *mut c_void,
    ) -> bool,
    /// Forces the node on the box where it has none yet, answering whether it did.
    pub request_frame:
        unsafe extern "C" fn(context: *mut c_void, layout_node: NodeSlotId, kind: FfiCompositorFrameKind) -> bool,
    /// Stops forcing the node on the box, which an earlier pass kept.
    pub release_frame:
        unsafe extern "C" fn(context: *mut c_void, layout_node: NodeSlotId, kind: FfiCompositorFrameKind),
    /// Maps the viewport again, through the visual contexts forcing a node changed.
    pub refresh_viewport_mapping: unsafe extern "C" fn(context: *mut c_void),
    pub note_throttled_animation_style_update: unsafe extern "C" fn(context: *mut c_void),
}

/// What an update of a document's compositor animations leaves the host to do.
#[repr(C)]
#[derive(Default)]
pub struct FfiCompositorUpdateOutcome {
    pub has_observation_relevant_compositor_animation: bool,
    pub requested_withdrawn_effect_sample: bool,
    pub has_wakeup_delay: bool,
    pub wakeup_delay: f64,
}

/// What a wakeup of the compositor animations of a document leaves the host to do.
#[repr(C)]
#[derive(Default)]
pub struct FfiCompositorWakeupOutcome {
    pub has_next_wakeup_delay: bool,
    pub next_wakeup_delay: f64,
    pub reached_wakeup: bool,
    pub reached_compositor_active_start: bool,
}

/// What a keyframe value of `target` computes to for the compositor, which offloads an animation only where the value is
/// what a sample on the main thread would compute: a value written as a token stream is substituted against the
/// custom-property store the target holds now and the one it inherits from. Returns a retained style value, or null where
/// the value does not compute.
///
/// # Safety
///
/// The call must be made on the document's thread. The target must name a live element that holds a style, each store must
/// be null or live, and `declared_value` must be a live style value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_resolve_compositor_keyframe_value(
    host: &DocumentHost,
    read: &BegunRead,
    target: &FfiCompositorTarget,
    custom_property_store: *const c_void,
    inheritance_custom_property_store: *const c_void,
    document_base_url: *const u8,
    document_base_url_length: usize,
    property_id: u16,
    declared_value: *const c_void,
) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, declared_value, document_base_url) = unsafe {
        (
            main_thread(host),
            &*declared_value.cast::<StyleValueData>(),
            ak::slice_from_raw_parts(document_base_url, document_base_url_length),
        )
    };
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { NodeRef::from_cell(target.element.cast().as_ref(), &main_thread) };
    let pseudo_kind = target.has_pseudo_element.then_some(target.pseudo_element);
    let mut facts = ElementFacts::new(main_thread, host, read, element, pseudo_kind);

    // SAFETY: The value is live, and the handle takes the reference.
    let mut value = unsafe { RetainedStyleValueData::from_retained_pointer(retain_style_value(declared_value)) };
    if matches!(value.data(), StyleValueData::Unresolved(_)) {
        // Whether a `style()` query reads the sibling position is noted when the main thread samples the same value.
        let style_query_references = std::cell::RefCell::new(None);
        value = facts.with_engine(|engine, node| {
            engine.substitute_keyframe_value(
                node.expect("an element that holds a style has a style node"),
                pseudo_kind,
                custom_property_store,
                inheritance_custom_property_store,
                property_id,
                &[],
                &value,
                &style_query_references,
                // NB: The main thread drew the keys when it sampled the same value.
                None,
            )
        });
    }
    if matches!(
        value.data(),
        StyleValueData::GuaranteedInvalid | StyleValueData::Unresolved(_) | StyleValueData::PendingSubstitution { .. }
    ) {
        return std::ptr::null();
    }
    // Absolutizing against the target's used color-scheme collapses light-dark() as computing the value would, so
    // the color the builder resolves needs no length context.
    let (length, color_scheme) = facts.length_resolution_context_and_color_scheme();
    let absolutized = absolutize_with_element_facts(
        value.data(),
        &length,
        Some(color_scheme),
        document_base_url,
        Some(&facts),
    );
    match absolutized {
        Some(Absolutized::Changed(value)) => value.into_raw().cast(),
        Some(Absolutized::Unchanged) | None => value.into_raw().cast(),
    }
}

unsafe extern "C" {
    fn web_animation_set_needs_animated_style_update(effect: *const c_void, target: NonNull<c_void>);
}

/// Asks the next style update for an observation sample of `effect`.
pub(crate) fn request_observation_sample(effect: &AnimationEffectCell) {
    if effect.borrow_mut().set_flag(EffectFlag::NeedsObservationSample, true) {
        set_needs_animated_style_update(effect);
    }
}

/// Has the next animated style update of the document of the target of `effect` sample it.
pub(crate) fn set_needs_animated_style_update(effect: &AnimationEffectCell) {
    let target = effect.borrow().target_element();
    if let Some(target) = target {
        // SAFETY: The effect keeps its target alive.
        unsafe { web_animation_set_needs_animated_style_update(std::ptr::from_ref(effect).cast(), target) };
    }
}

pub(crate) fn is_transform_family(property: u16) -> bool {
    matches!(
        property,
        property_id::TRANSFORM | property_id::TRANSLATE | property_id::ROTATE | property_id::SCALE
    )
}

fn minimum(delay: &mut Option<f64>, candidate: f64) {
    if delay.is_none_or(|delay| candidate < delay) {
        *delay = Some(candidate);
    }
}

/// What the pass reads of an effect's record once.
struct EffectFacts {
    id: AnimationEffectId,
    target: Option<FfiCompositorTarget>,
    keyframes: Option<Arc<KeyframeSet>>,
    composite_is_replace: bool,
    may_run_on_the_compositor: bool,
}

impl EffectFacts {
    fn of(effect: &AnimationEffectCell) -> Self {
        let record = effect.borrow();
        Self {
            id: record.id(),
            target: record.target_element().map(|element| {
                let pseudo_element = record.pseudo_element();
                FfiCompositorTarget {
                    element,
                    has_pseudo_element: pseudo_element.is_some(),
                    pseudo_element: pseudo_element.map_or(0, |pseudo_element| pseudo_element.kind),
                }
            }),
            keyframes: record.keyframes().cloned(),
            composite_is_replace: record.composite() == crate::css::animation::FfiCompositeOperation::Replace,
            may_run_on_the_compositor: record.may_run_on_the_compositor(),
        }
    }

    fn properties(&self) -> &[u16] {
        self.keyframes
            .as_ref()
            .map_or(&[][..], |keyframes| keyframes.target_properties())
    }

    fn has_custom_properties(&self) -> bool {
        self.keyframes
            .as_ref()
            .is_some_and(|keyframes| !keyframes.target_custom_properties().is_empty())
    }

    fn has_target_properties(&self) -> bool {
        !self.properties().is_empty() || self.has_custom_properties()
    }

    fn targets(&self, property: u16) -> bool {
        self.properties().contains(&property)
    }

    fn targets_transform(&self) -> bool {
        self.properties().iter().copied().any(is_transform_family)
    }

    fn targeted_transform_properties(&self) -> u8 {
        let mut properties = 0;
        for (property, flag) in [
            (property_id::TRANSLATE, TARGETED_TRANSFORM_PROPERTY_TRANSLATE),
            (property_id::ROTATE, TARGETED_TRANSFORM_PROPERTY_ROTATE),
            (property_id::SCALE, TARGETED_TRANSFORM_PROPERTY_SCALE),
            (property_id::TRANSFORM, TARGETED_TRANSFORM_PROPERTY_TRANSFORM),
        ] {
            if self.targets(property) {
                properties |= flag;
            }
        }
        properties
    }
}

/// The effects competing for one property group of a target, and the one whose output the compositor could run.
struct CompetingPropertyEffects {
    winner: Option<(EffectHandle, AnimationHandle)>,
    all_effects_use_replace: bool,
    effect_count: u32,
}

impl Default for CompetingPropertyEffects {
    fn default() -> Self {
        Self {
            winner: None,
            all_effects_use_replace: true,
            effect_count: 0,
        }
    }
}

impl CompetingPropertyEffects {
    fn is_won_by(&self, effect: &EffectHandle) -> bool {
        self.winner.as_ref().is_some_and(|(winner, _)| winner.ptr_eq(effect))
    }
}

#[derive(Default)]
struct CompetingEffects {
    opacity: CompetingPropertyEffects,
    background_color: CompetingPropertyEffects,
    filter: CompetingPropertyEffects,
    transform: CompetingPropertyEffects,
}

/// One associated animation of the pass with its associated effect.
struct Candidate {
    timing: FfiAnimationTimingState,
    offscreen: Option<bool>,
    opacity_built: bool,
    animation: AnimationHandle,
    effect: EffectHandle,
    facts: EffectFacts,
    was_throttled: bool,
    was_published: bool,
}

/// The compositor animation of `kind` of an effect for the box `layout_node` of `target` the pass asks the host to
/// prepare, anchored at `timing_anchor` as the monotonic time and the local time there, where the host is `checked`
/// it can run it.
#[derive(Clone, Copy)]
struct CompositorAnimationAsk {
    target: FfiCompositorTarget,
    layout_node: NodeSlotId,
    kind: FfiVisualAnimationTargetKind,
    checked: bool,
    timing_anchor: (f64, f64),
}

/// The boxes a pass keeps a visual context node of one kind forced on, in the order it kept them.
#[derive(Default)]
struct ForcedFrames {
    boxes: Vec<NodeSlotId>,
    lookup: FastSet<NodeSlotId>,
}

impl ForcedFrames {
    fn keep(&mut self, layout_node: NodeSlotId) {
        if self.lookup.insert(layout_node) {
            self.boxes.push(layout_node);
        }
    }

    fn contains(&self, layout_node: NodeSlotId) -> bool {
        self.lookup.contains(&layout_node)
    }
}

/// The visual context nodes a pass keeps forced on boxes for the compositor animations of a document.
#[derive(Default)]
pub(crate) struct ForcedCompositorFrames {
    effects_layers: ForcedFrames,
    background_colors: ForcedFrames,
}

impl ForcedCompositorFrames {
    fn of_kind(&self, kind: FfiCompositorFrameKind) -> &ForcedFrames {
        match kind {
            FfiCompositorFrameKind::EffectsLayer => &self.effects_layers,
            FfiCompositorFrameKind::BackgroundColor => &self.background_colors,
        }
    }

    fn of_kind_mut(&mut self, kind: FfiCompositorFrameKind) -> &mut ForcedFrames {
        match kind {
            FfiCompositorFrameKind::EffectsLayer => &mut self.effects_layers,
            FfiCompositorFrameKind::BackgroundColor => &mut self.background_colors,
        }
    }
}

/// What a pass knows as it goes, which the host's queries read back through its callbacks.
struct Pass<'a> {
    host: &'a FfiCompositorUpdateHost,
    document_host: &'a DocumentHost,
    main_thread: RefCell<MainThread<'a>>,
    read: &'a BegunRead,
    frames_kept_by_last_pass: ForcedCompositorFrames,
    kept_frames: RefCell<ForcedCompositorFrames>,
    /// The boxes of the targets, with whether each retained its content as the pass reached it.
    retained_content_before: FastMap<NodeSlotId, bool>,
    boxes_retaining_content: RefCell<FastSet<NodeSlotId>>,
    competing_effects: Vec<(FfiCompositorTarget, CompetingEffects)>,
    competing_index: HashMap<FfiCompositorTarget, usize>,
    in_effect_transform_effects_by_layout_node: HashMap<NodeSlotId, Vec<(EffectHandle, AnimationHandle)>>,
    animated_transform_preserves_axes: RefCell<HashMap<AnimationEffectId, bool>>,
    observations: RefCell<CompositorObservations<'a>>,
}

fn existing_state(effect: &AnimationEffectCell) -> Option<*mut CompositorAnimationEffectState> {
    effect
        .borrow_mut()
        .compositor_animation_state(CompositorAnimationStateAccess::Existing)
        .map(std::ptr::from_mut)
}

fn state_of(effect: &AnimationEffectCell) -> *mut CompositorAnimationEffectState {
    std::ptr::from_mut(
        effect
            .borrow_mut()
            .compositor_animation_state(CompositorAnimationStateAccess::CreateIfMissing)
            .expect("the state is made where missing"),
    )
}

fn has_retained_compositor_animations(effect: &AnimationEffectCell) -> bool {
    // SAFETY: The effect keeps its state for as long as it lives.
    existing_state(effect).is_some_and(|state| unsafe { (*state).has_retained() })
}

impl Pass<'_> {
    /// The element of `target`.
    fn element(&self, target: FfiCompositorTarget) -> NodeRef {
        // SAFETY: The effect keeps its target alive.
        unsafe { NodeRef::from_cell_unchecked(target.element.cast()) }
    }

    /// Whether an observer tracks the visibility of the element of `target` or of something in it.
    fn visibility_is_observed(&self, target: FfiCompositorTarget) -> bool {
        self.observations.borrow().visibility_is_observed(self.element(target))
    }

    /// Whether the clips of the ancestors of the box of the element of `target` keep its subtree outside the viewport,
    /// however its transform moves it.
    fn transform_subtree_is_clipped_outside_viewport(&self, target: FfiCompositorTarget) -> bool {
        let viewport_bounds = CssPixelRect::new(
            CssPixels::from_raw(0),
            CssPixels::from_raw(0),
            self.host.viewport_size.width,
            self.host.viewport_size.height,
        );
        // SAFETY: The host lends its viewport mapping for the pass.
        let viewport_mapping = unsafe { &*self.host.viewport_mapping };
        CompositorObservations::transform_subtree_is_clipped_outside(
            &self.main_thread.borrow(),
            viewport_mapping,
            self.element(target),
            viewport_bounds,
            None,
            None,
        )
    }

    /// The box of `target`, where it is rendered: a box in the contents of an element that skips them is not.
    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    fn layout_node(&self, target: FfiCompositorTarget) -> Option<NodeSlotId> {
        // SAFETY: The host answers synchronously.
        let slot = unsafe { (self.host.layout_node)(self.host.context, target) };
        if slot == NodeSlotId::INVALID {
            return None;
        }
        let rows = self.document_host.fresh_rows(self.read);
        let mut ancestor = rows.node(slot).map(|row| row.parent);
        while let Some(row) = ancestor.and_then(|ancestor| rows.node(ancestor)) {
            if row.skips_contents {
                return None;
            }
            ancestor = Some(row.parent);
        }
        Some(slot)
    }

    /// Whether an element with content-visibility: auto is in the box of `target`, or is its element. Where it is decides
    /// whether it skips its contents, so rendering updates have to follow a transform that moves it.
    fn moves_auto_content_visibility(&self, target: FfiCompositorTarget) -> bool {
        let boxes = self
            .document_host
            .host_tables()
            .boxes_with_auto_content_visibility
            .borrow();
        if boxes.is_empty() {
            return false;
        }
        let Some(moved) = self.layout_node(target) else {
            return false;
        };
        let rows = self.document_host.fresh_rows(self.read);
        boxes.iter().any(|&slot| {
            core::iter::successors(Some(slot), |&slot| {
                rows.node(slot)
                    .map(|row| row.parent)
                    .filter(|parent| !parent.is_invalid())
            })
            .any(|slot| slot == moved)
        })
    }

    fn note_target_layout_node(&mut self, layout_node: NodeSlotId) {
        let rows = self.document_host.fresh_rows(self.read);
        self.retained_content_before
            .entry(layout_node)
            .or_insert_with(|| rows.flags(layout_node) & NodeFlag::HasAnimatedOpacityOrTransform as u32 != 0);
    }

    /// Forces the node on the box, which the host repaints, where it has none yet, answering whether it did.
    fn request_frame(&self, layout_node: NodeSlotId, kind: FfiCompositorFrameKind) -> bool {
        // SAFETY: The host answers synchronously.
        unsafe { (self.host.request_frame)(self.host.context, layout_node, kind) }
    }

    fn keep_frame(&self, layout_node: NodeSlotId, kind: FfiCompositorFrameKind) {
        self.kept_frames.borrow_mut().of_kind_mut(kind).keep(layout_node);
    }

    /// Whether the last pass kept the node forced on the box, which this pass has not kept yet.
    fn frame_is_stale(&self, layout_node: NodeSlotId, kind: FfiCompositorFrameKind) -> bool {
        self.frames_kept_by_last_pass.of_kind(kind).contains(layout_node)
            && !self.kept_frames.borrow().of_kind(kind).contains(layout_node)
    }

    /// Has the host take in what the pass decided of the boxes, and answers the frames it kept.
    fn finish(self) -> ForcedCompositorFrames {
        // Retention changes whether zero-opacity or singular-transform content is recorded. It is written once the
        // pass is complete, so an animation that stays on the compositor changes nothing.
        let boxes_retaining_content = self.boxes_retaining_content.into_inner();
        for (&layout_node, &retained_before) in &self.retained_content_before {
            let retains = boxes_retaining_content.contains(&layout_node);
            if retains != retained_before {
                // SAFETY: The host answers synchronously.
                unsafe { (self.host.set_retains_animated_content)(self.host.context, layout_node, retains) };
            }
        }

        let kept_frames = self.kept_frames.into_inner();
        for kind in [
            FfiCompositorFrameKind::EffectsLayer,
            FfiCompositorFrameKind::BackgroundColor,
        ] {
            for &layout_node in &self.frames_kept_by_last_pass.of_kind(kind).boxes {
                if !kept_frames.of_kind(kind).contains(layout_node) {
                    // SAFETY: The host answers synchronously.
                    unsafe { (self.host.release_frame)(self.host.context, layout_node, kind) };
                }
            }
        }
        kept_frames
    }

    fn competing(&self, target: &FfiCompositorTarget) -> Option<&CompetingEffects> {
        self.competing_index
            .get(target)
            .map(|&index| &self.competing_effects[index].1)
    }

    fn composite_order_is_before(&self, a: &AnimationCell, b: &AnimationCell) -> bool {
        if std::ptr::eq(a, b) {
            return false;
        }
        composite_order(&a.borrow(), &b.borrow(), &mut element_tree_order()).is_lt()
    }

    /// Prepares the request for a compositor animation of `kind` of the effect for the box `layout_node`, answering it
    /// with the host its keyframes resolve with, where the host finds the compositor can run it.
    fn prepare(
        &self,
        effect: &AnimationEffectCell,
        animation: &AnimationCell,
        facts: &EffectFacts,
        ask: CompositorAnimationAsk,
        default_easing: &Easing,
    ) -> Option<(FfiCompositorAnimationRequest, FfiCompositorAnimationHost)> {
        let CompositorAnimationAsk {
            target,
            layout_node,
            kind,
            checked,
            timing_anchor,
        } = ask;
        let effect_timing = effect.borrow().timing();
        let mut request = FfiCompositorAnimationRequest {
            target_kind: kind,
            layout_node,
            target_inherited_ui_values: std::ptr::null(),
            target_inherited_text_values: std::ptr::null(),
            timing: FfiCompositorAnimationTiming {
                monotonic_time_at_anchor_ns: (timing_anchor.0 * 1_000_000.0) as i64,
                local_time_at_anchor_ms: timing_anchor.1,
                playback_rate: animation.borrow().playback().effective_playback_rate(),
                effect: effect_timing,
                easing: default_easing.descriptor(),
            },
            keyframe_set: facts
                .keyframes
                .as_ref()
                .map_or(std::ptr::null(), |keyframes| Arc::as_ptr(keyframes).cast()),
            effect_composite_is_replace: facts.composite_is_replace,
            default_easing: default_easing.descriptor(),
            target_style_generation: 0,
            style_environment_version: 0,
            reference_box_width: 0.0,
            reference_box_height: 0.0,
            device_pixels_per_css_pixel: 1.0,
            targeted_transform_properties: facts.targeted_transform_properties(),
            targets_only_transform: facts.properties() == [property_id::TRANSFORM] && !facts.has_custom_properties(),
        };
        if checked
            && kind == FfiVisualAnimationTargetKind::Transform
            && !self.compositor_can_run_transform_of(target, layout_node, request.targeted_transform_properties)
        {
            return None;
        }
        let mut keyframe_host = std::mem::MaybeUninit::<FfiCompositorAnimationHost>::uninit();
        let preparation = FfiCompositorAnimationPreparation {
            target_kind: kind as u8,
            target,
            layout_node,
            checked,
        };
        // SAFETY: The host answers synchronously, and fills in the keyframe host where it answers true.
        unsafe {
            (self.host.prepare_compositor_animation)(
                self.host.context,
                &preparation,
                std::ptr::from_mut(&mut request).cast(),
                keyframe_host.as_mut_ptr().cast(),
            )
            .then(|| (request, keyframe_host.assume_init()))
        }
    }

    /// Builds the compositor animation of `kind` for the effect, which it keeps pending, where the compositor can run
    /// it.
    fn build(&self, candidate: &Candidate, kind: FfiVisualAnimationTargetKind) -> FfiCompositorAnimationBuildOutcome {
        let effect = &candidate.effect;
        let animation = &candidate.animation;
        let facts = &candidate.facts;
        let state = &candidate.timing;
        if state.compositor_anchor == FfiCompositorAnchorKind::None || !facts.has_target_properties() {
            return FfiCompositorAnimationBuildOutcome::default();
        }
        let targets_kind = match kind {
            FfiVisualAnimationTargetKind::Opacity => facts.targets(property_id::OPACITY),
            FfiVisualAnimationTargetKind::BackgroundColor => facts.targets(property_id::BACKGROUND_COLOR),
            FfiVisualAnimationTargetKind::Filter => facts.targets(property_id::FILTER),
            FfiVisualAnimationTargetKind::Transform => facts.targets_transform(),
        };
        if !targets_kind || !facts.may_run_on_the_compositor {
            return FfiCompositorAnimationBuildOutcome::default();
        }
        let Some(target) = facts.target else {
            return FfiCompositorAnimationBuildOutcome::default();
        };
        let monotonic_time_at_anchor = if state.compositor_anchor == FfiCompositorAnchorKind::OriginRelativeTime {
            state.compositor_anchor_origin_relative_time + self.host.time_origin
        } else if self.host.has_last_animation_frame_timestamp {
            self.host.last_animation_frame_timestamp + self.host.time_origin
        } else {
            return FfiCompositorAnimationBuildOutcome::default();
        };
        let Some(layout_node) = self.layout_node(target) else {
            return FfiCompositorAnimationBuildOutcome::default();
        };
        if facts
            .keyframes
            .as_ref()
            .is_none_or(|keyframes| keyframes.keyframes().len() < 2)
        {
            return FfiCompositorAnimationBuildOutcome::default();
        }
        let default_easing = default_easing_of(animation, state);
        let Some((request, keyframe_host)) = self.prepare(
            effect,
            animation,
            facts,
            CompositorAnimationAsk {
                target,
                layout_node,
                kind,
                checked: true,
                timing_anchor: (monotonic_time_at_anchor, state.compositor_anchor_local_time),
            },
            &default_easing,
        ) else {
            return FfiCompositorAnimationBuildOutcome::default();
        };
        let state = state_of(effect);
        // SAFETY: The effect keeps its state for as long as it lives, the document host is live for the pass, and the
        //         request and the keyframe host live for the call.
        unsafe {
            crate::painting::ffi::build_compositor_animation_effect(
                &mut *state,
                self.document_host,
                request,
                effect,
                animation,
                &keyframe_host,
            )
        }
    }

    /// Answers `question` of the transform keyframes of the effect for the box `layout_node`.
    fn ask_transform_keyframes(
        &self,
        effect: &EffectHandle,
        facts: &EffectFacts,
        layout_node: NodeSlotId,
        question: fn(&Request, &Host) -> bool,
    ) -> bool {
        let Some(animation) = effect.borrow().associated_animation() else {
            return false;
        };
        let Some(target) = facts.target else {
            return false;
        };
        if facts.keyframes.is_none() {
            return false;
        }
        let state = animation.borrow().timing_state(None);
        let default_easing = default_easing_of(&animation, &state);
        let Some((request, keyframe_host)) = self.prepare(
            effect,
            &animation,
            facts,
            CompositorAnimationAsk {
                target,
                layout_node,
                kind: FfiVisualAnimationTargetKind::Transform,
                checked: false,
                timing_anchor: (0.0, 0.0),
            },
            &default_easing,
        ) else {
            return false;
        };
        // SAFETY: The request lives for the call.
        let request = unsafe { Request::new(&request) };
        question(&request, &Host::new(&keyframe_host))
    }

    fn animated_transform_preserves_axes(&self, effect: &EffectHandle, layout_node: NodeSlotId) -> bool {
        let facts = EffectFacts::of(effect);
        if let Some(&cached) = self.animated_transform_preserves_axes.borrow().get(&facts.id) {
            return cached;
        }
        let preserves_axes = if facts.targets(property_id::ROTATE) {
            false
        } else if !facts.targets(property_id::TRANSFORM) {
            true
        } else {
            self.ask_transform_keyframes(effect, &facts, layout_node, effect_transform_preserves_axes)
        };
        self.animated_transform_preserves_axes
            .borrow_mut()
            .insert(facts.id, preserves_axes);
        preserves_axes
    }

    /// Whether a paint-only effect cannot show, as its target is offscreen.
    fn paint_only_effect_is_offscreen(&self, facts: &EffectFacts, target: FfiCompositorTarget) -> bool {
        // NB: Only properties whose changes are confined to painting are eligible. In particular, color can
        //     affect SVG stroke geometry, and transforms can affect layout. Filters require an ancestor clip.
        if facts.has_custom_properties() {
            return false;
        }
        let mut paint_stays_within_border_box = true;
        for &property in facts.properties() {
            match property {
                property_id::BACKGROUND_COLOR
                // NB: Keyframes containing var() retain the shorthand until substitution.
                | property_id::BACKGROUND_POSITION
                | property_id::BACKGROUND_POSITION_X
                | property_id::BACKGROUND_POSITION_Y
                | property_id::BACKGROUND_SIZE
                | property_id::BACKGROUND_REPEAT
                | property_id::BACKGROUND_ORIGIN
                | property_id::BACKGROUND_CLIP
                | property_id::BACKGROUND_BLEND_MODE
                | property_id::BORDER_TOP_COLOR
                | property_id::BORDER_RIGHT_COLOR
                | property_id::BORDER_BOTTOM_COLOR
                | property_id::BORDER_LEFT_COLOR => {}
                property_id::OPACITY
                | property_id::FILTER
                | property_id::BOX_SHADOW
                | property_id::OUTLINE_COLOR
                | property_id::OUTLINE_OFFSET
                | property_id::OUTLINE_STYLE
                | property_id::OUTLINE_WIDTH
                | property_id::TEXT_DECORATION_COLOR
                | property_id::TEXT_DECORATION_STYLE
                | property_id::TEXT_DECORATION_THICKNESS => paint_stays_within_border_box = false,
                _ => return false,
            }
        }
        let query = OffscreenPaintQuery {
            targets_only_opacity: facts
                .properties()
                .iter()
                .all(|&property| property == property_id::OPACITY),
            targets_opacity: facts.targets(property_id::OPACITY),
            paint_stays_within_border_box,
            can_include_svg_descendants: facts
                .properties()
                .iter()
                .all(|&property| matches!(property, property_id::OPACITY | property_id::FILTER)),
        };
        self.paint_is_offscreen(target, &query)
    }

    /// Whether the compositor can run an animation of the transform of `target`, whose box is `layout_node`, that
    /// targets the transform properties `targeted`.
    fn compositor_can_run_transform_of(
        &self,
        target: FfiCompositorTarget,
        layout_node: NodeSlotId,
        targeted: u8,
    ) -> bool {
        let mut main_thread = self.main_thread.borrow_mut();
        // SAFETY: The target of an effect is a live element.
        let element = unsafe { NodeRef::from_cell(target.element.cast().as_ref(), &main_thread) };
        let document = element.document();
        let is_svg_target = as_element(&main_thread, element)
            .namespace()
            .is_some_and(|value| units_equal_ascii(value.units(), SVG_NAMESPACE));
        let snapshot = self.document_host.fresh_rows(self.read);
        self.document_host.read_rows(self.read, false, |rows| {
            let Some(style) = rows.node_style_if_live(layout_node) else {
                return false;
            };
            if is_svg_target {
                // FIXME: Let the root of an SVG document run on the compositor too.
                if rows.node_kind_if_live(layout_node) == Some(NodeKind::SVGSVGBox)
                    && element.parent().is_none_or(|parent| !parent.is_element())
                {
                    return false;
                }

                // NB: A box's own bounding box leaves out its own transform, but those of the boxes around it
                //     include it.
                let mut ancestor = rows.node_parent_if_live(layout_node);
                while let Some(slot) =
                    ancestor.filter(|&slot| rows.node_kind_if_live(slot).is_some_and(node_facts::kind_is_svg_box))
                {
                    if svg_box_uses_its_bounding_box(&mut main_thread, document, &snapshot, rows, slot) {
                        return false;
                    }
                    ancestor = rows.node_parent_if_live(slot);
                }

                // NB: The width of a non-scaling stroke undoes the scale of all transforms around it, and only
                //     recording does that.
                let mut node = Some(layout_node);
                while let Some(slot) = node {
                    node = next_in_subtree(rows, slot, layout_node);
                    if rows
                        .node_kind_if_live(slot)
                        .is_some_and(|kind| !node_facts::kind_is_text(kind))
                        && rows
                            .node_style_if_live(slot)
                            .is_some_and(|style| style.svg_reset().vector_effect == vector_effect::NON_SCALING_STROKE)
                    {
                        return false;
                    }
                }
            }

            let transform = style.transform();
            let targets = |property: u8| targeted & property != 0;
            let origin_z = transform
                .transform_origin_z
                .length_percentage()
                .expect("computed transform-origin lost its style value")
                .to_px(CssPixels::from_raw(0));
            !((!targets(TARGETED_TRANSFORM_PROPERTY_TRANSLATE) && !transform.translate.pointer.is_null())
                || (!targets(TARGETED_TRANSFORM_PROPERTY_ROTATE) && !transform.rotate.pointer.is_null())
                || (!targets(TARGETED_TRANSFORM_PROPERTY_SCALE) && !transform.scale.pointer.is_null())
                || (!targets(TARGETED_TRANSFORM_PROPERTY_TRANSFORM) && !transform.transformations.pointer.is_null())
                || origin_z != CssPixels::from_raw(0))
        })
    }

    /// Whether a transform or a transform animation of a box around the box of `animated_target`, up to the box of
    /// `observation_root`, can turn horizontal motion into vertical motion.
    fn ancestor_transform_can_map_horizontal_motion_to_vertical(
        &self,
        animated_target: NodeRef,
        observation_root: NodeRef,
    ) -> bool {
        let target = FfiCompositorTarget {
            element: NonNull::from(animated_target.cell()).cast(),
            has_pseudo_element: false,
            pseudo_element: 0,
        };
        let Some(layout_node) = self.layout_node(target) else {
            return true;
        };
        // NB: Asking whether the transform animations of a box keep its axes in place can call into the host, so the
        //     boxes up to the observation root are read first.
        let ancestors = {
            let main_thread = self.main_thread.borrow_mut();
            let document = animated_target.document();
            let snapshot = self.document_host.fresh_rows(self.read);
            self.document_host.read_rows(self.read, false, |rows| {
                let mut ancestors = Vec::new();
                let mut ancestor = rows.node_parent_if_live(layout_node);
                while let Some(slot) = ancestor {
                    ancestor = rows.node_parent_if_live(slot);
                    let transform_can_map_axes = rows.node_style_if_live(slot).is_some_and(|style| {
                        style_queries::has_css_transform(rows, slot, style)
                            && !transform_preserves_horizontal_axis(rows, slot, style)
                    });
                    ancestors.push((slot, transform_can_map_axes));
                    if transform_can_map_axes
                        || dom_node_of_row(&main_thread, document, &snapshot, slot) == Some(observation_root)
                    {
                        break;
                    }
                }
                ancestors
            })
        };
        ancestors.into_iter().any(|(slot, transform_can_map_axes)| {
            transform_can_map_axes
                || self
                    .in_effect_transform_effects_by_layout_node
                    .get(&slot)
                    .is_some_and(|effects| {
                        !effects
                            .iter()
                            .all(|(effect, _)| self.animated_transform_preserves_axes(effect, slot))
                    })
        })
    }

    /// Whether the box `layout_node` of an ancestor of a target, whose element is `element`, has an animation that can
    /// move or expand its paint.
    fn ancestor_animation_moves_paint(&self, layout_node: NodeSlotId, element: Option<NodeRef>) -> bool {
        if self
            .in_effect_transform_effects_by_layout_node
            .contains_key(&layout_node)
        {
            return true;
        }
        let Some(element) = element.filter(|element| element.is_element()) else {
            return false;
        };
        let target = FfiCompositorTarget {
            element: NonNull::from(element.cell()).cast(),
            has_pseudo_element: false,
            pseudo_element: 0,
        };
        self.competing(&target)
            .is_some_and(|effects| effects.filter.winner.is_some())
    }

    /// Whether the paint of `target` that an effect animates as `query` says is offscreen, so the effect cannot show.
    fn paint_is_offscreen(&self, target: FfiCompositorTarget, query: &OffscreenPaintQuery) -> bool {
        if target.has_pseudo_element
            && !matches!(
                pseudo_element_from_ffi(target.pseudo_element),
                PseudoElementType::Before | PseudoElementType::After
            )
        {
            return false;
        }
        let main_thread = self.main_thread.borrow_mut();
        // SAFETY: The target of an effect is a live element.
        let element = unsafe { NodeRef::from_cell(target.element.cast().as_ref(), &main_thread) };
        let document = element.document();
        let namespace_is = |namespace| {
            as_element(&main_thread, element)
                .namespace()
                .is_some_and(|value| units_equal_ascii(value.units(), namespace))
        };
        let is_svg_target = namespace_is(SVG_NAMESPACE);
        if (!is_svg_target && !namespace_is(HTML_NAMESPACE))
            || document_element(document) == Some(element)
            || body_element(document) == Some(element)
        {
            return false;
        }
        if is_svg_target && !query.targets_only_opacity {
            return false;
        }
        if query.targets_opacity && self.visibility_is_observed(target) {
            return false;
        }
        let mut paint_stays_within_border_box = query.paint_stays_within_border_box;

        let Some(layout_node) = self.layout_node(target) else {
            return false;
        };
        let snapshot = self.document_host.fresh_rows(self.read);
        self.document_host.read_rows(self.read, false, |rows| {
            if !rows.node_kind_if_live(layout_node).is_some_and(node_facts::kind_is_box) {
                return false;
            }

            // NB: SVG resources and referenced subtrees can be painted outside their own ancestor clips.
            //     Restrict this proof to unreferenced graphics in an ordinary SVG tree.
            let svg_element_can_be_painted_elsewhere = |main_thread: &MainThread<'_>, element: NodeRef| {
                let element = as_element(main_thread, element);
                element.id().is_some()
                    || ![
                        "svg", "g", "circle", "ellipse", "rect", "path", "line", "polygon", "polyline",
                    ]
                    .iter()
                    .any(|name| units_equal_ascii(element.local_name().units(), name))
            };
            let is_svg_element = |node: NodeRef| node.class_id().is_a(NodeClassId::SVGElement);
            let mut ancestor = Some(element);
            while let Some(node) = ancestor {
                if is_svg_element(node) && svg_element_can_be_painted_elsewhere(&main_thread, node) {
                    return false;
                }
                ancestor = node.parent_or_shadow_host();
            }
            let has_children = |slot| rows.node_first_child_if_live(slot).is_some();
            if is_svg_target && has_children(layout_node) {
                return false;
            }

            // NB: A descendant can explicitly inherit even a normally non-inherited paint property. Reject
            //     content that can escape ancestor clips or be rendered elsewhere through SVG references.
            let mut descendant = Some(layout_node);
            while let Some(slot) = descendant {
                descendant = next_in_subtree(rows, slot, layout_node);
                let Some(kind) = rows
                    .node_kind_if_live(slot)
                    .filter(|&kind| !node_facts::kind_is_text(kind))
                else {
                    continue;
                };
                if node_facts::kind_is_svg_box(kind) {
                    let dom_node = dom_node_of_row(&main_thread, document, &snapshot, slot);
                    if !query.can_include_svg_descendants
                        || !dom_node.is_some_and(|node| {
                            is_svg_element(node) && !svg_element_can_be_painted_elsewhere(&main_thread, node)
                        })
                    {
                        return false;
                    }
                }
                let style = rows.node_style_if_live(slot);
                if style.is_some_and(|style| style.position() == positioning::FIXED)
                    || (slot != layout_node && style.is_some_and(|style| style.is_absolutely_positioned()))
                {
                    return false;
                }
            }

            let viewport_bounds =
                CssPixelRect::from_location_and_size(CssPixelPoint::default(), self.host.viewport_size.into());
            // SAFETY: The host keeps the mapping live for the pass.
            let viewport_mapping = unsafe { &*self.host.viewport_mapping }.resolve();
            let bounds_in_viewport = |slot| bounding_client_rect(rows, slot, &viewport_mapping.mapping());
            let mut containing_blocks = FastSet::default();
            let mut container = rows.node_containing_block_if_live(layout_node);
            while let Some(slot) = container {
                containing_blocks.insert(slot);
                container = rows.node_containing_block_if_live(slot);
            }

            let mut visible_bounds = viewport_bounds;
            let mut ancestor = Some(layout_node);
            while let Some(slot) = ancestor {
                ancestor = rows.node_parent_if_live(slot);
                let style = rows.node_style_if_live(slot);
                let can_move_or_expand_paint = style.is_some_and(|style| {
                    style_queries::has_css_transform(rows, slot, style)
                        || style.transform().has_perspective
                        || style_queries::is_sticky_position(style)
                        || style_queries::handle_value(&style.effects().filter.filter_list).is_some()
                }) || self
                    .ancestor_animation_moves_paint(slot, dom_node_of_row(&main_thread, document, &snapshot, slot));
                if can_move_or_expand_paint {
                    // NB: A transform or filter outside a clip can bring its paint into view. A later, outer clip
                    //     can still prove that the entire transformed or filtered subtree remains offscreen.
                    visible_bounds = viewport_bounds;
                    paint_stays_within_border_box = false;
                    continue;
                }
                let Some(style) = style else {
                    continue;
                };
                if !containing_blocks.contains(&slot)
                    || rows.node_kind_if_live(slot).is_some_and(node_facts::kind_is_svg_box)
                {
                    continue;
                }
                if style.overflow_x() == overflow::VISIBLE || style.overflow_y() == overflow::VISIBLE {
                    continue;
                }
                if style.overflow_x() == overflow::CLIP || style.overflow_y() == overflow::CLIP {
                    let margin = &style.misc_layout().overflow_clip_margin;
                    if [&margin.top, &margin.right, &margin.bottom, &margin.left]
                        .iter()
                        .any(|side| side.offset != CssPixels::from_raw(0))
                    {
                        continue;
                    }
                }
                visible_bounds = visible_bounds.intersected(bounds_in_viewport(slot));
            }
            if visible_bounds.is_empty() {
                return true;
            }

            // NB: Otherwise, only a leaf box with bounded paint can be proven invisible from its own bounds.
            let bounds = bounds_in_viewport(layout_node);
            let intersects = bounds.left() < visible_bounds.right()
                && visible_bounds.left() < bounds.right()
                && bounds.top() < visible_bounds.bottom()
                && visible_bounds.top() < bounds.bottom();
            paint_stays_within_border_box && !has_children(layout_node) && !intersects
        })
    }
}

/// The row after `slot` in a preorder walk of the subtree of `root`, if any.
/// Whether the box in `slot` inside an SVG paints or places itself by its bounding box, which includes the transforms
/// of the boxes inside it. The compositor knows no bounding boxes, so such a box needs those transforms kept current by
/// the main thread.
fn svg_box_uses_its_bounding_box(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    snapshot: &RowSnapshot,
    rows: &impl PaintRead,
    slot: NodeSlotId,
) -> bool {
    if !dom_node_of_row(main_thread, document, snapshot, slot).is_some_and(|node| node.is_element()) {
        return false;
    }
    let Some(style) = rows.node_style_if_live(slot) else {
        return true;
    };
    let resource_in_user_space = |kind| {
        let mut child = rows.node_first_child_if_live(slot);
        while let Some(resource) = child {
            if rows.node_kind_if_live(resource) == Some(kind) {
                return dom_node_of_row(main_thread, document, snapshot, resource)
                    .is_some_and(|node| crate::svg::resources::resource_is_in_user_space(node.read(main_thread)));
            }
            child = rows.node_next_sibling_if_live(resource);
        }
        false
    };

    // NB: A filter function works on what is painted. A filter element's region comes from the bounding box.
    if css_filter::contains_url(&style.effects().filter) {
        return true;
    }

    // NB: A clip path element in user space leaves the bounding box alone, unlike its other units and a basic shape.
    let mask = style.mask();
    let clip_path_is_none = style_queries::handle_value(&mask.clip_path)
        .is_some_and(|value| matches!(value, StyleValueData::Keyword { keyword } if *keyword == keyword::NONE));
    if !clip_path_is_none && !resource_in_user_space(NodeKind::SVGClipBox) {
        return true;
    }

    // NB: A mask image or mask border image is sized from the bounding box.
    if style_queries::has_css_mask_image(mask) {
        return true;
    }

    // NB: So is a mask element, unless its area and content are both in user space.
    let first_mask_layer = style_queries::handle_value(&mask.mask_image).and_then(|value| match value {
        StyleValueData::ValueList { values, separator, .. } if *separator == style_queries::SEPARATOR_COMMA => {
            values.as_slice().first().map(|item| item.data())
        }
        _ => Some(value),
    });
    let first_mask_layer_is_url = matches!(first_mask_layer, Some(StyleValueData::Url { .. }));
    if first_mask_layer_is_url && !resource_in_user_space(NodeKind::SVGMaskBox) {
        return true;
    }

    // NB: Any transform property or animation of it may start from none, so a box's transform-box alone decides this.
    style.transform().transform_box != transform_box::VIEW_BOX
}

fn next_in_subtree(rows: &impl PaintRead, slot: NodeSlotId, root: NodeSlotId) -> Option<NodeSlotId> {
    if let Some(child) = rows.node_first_child_if_live(slot) {
        return Some(child);
    }
    let mut node = slot;
    while node != root {
        if let Some(sibling) = rows.node_next_sibling_if_live(node) {
            return Some(sibling);
        }
        node = rows.node_parent_if_live(node)?;
    }
    None
}

/// Whether the transform of the box in `slot`, whose style is `style`, keeps horizontal lines horizontal.
fn transform_preserves_horizontal_axis(rows: &impl PaintRead, slot: NodeSlotId, style: ComputedValuesView<'_>) -> bool {
    let transform = style.transform();
    if transform.has_perspective {
        return false;
    }
    let reference_box = committed_transform_reference_box(rows, slot).unwrap_or_default();
    let matrix = multiply_transform_functions(
        FloatMatrix4x4::identity(),
        transform.resolved_transforms.as_slice(),
        reference_box,
    );
    let epsilon = f32::EPSILON;
    matrix.elements[1][0].abs() <= epsilon
        && matrix.elements[2][0].abs() <= epsilon
        && matrix.elements[3][0].abs() <= epsilon
}

/// The easing a keyframe of the effect of `animation` that declares none runs: a CSS animation's, or linear.
fn default_easing_of(animation: &AnimationCell, state: &FfiAnimationTimingState) -> Easing {
    if state.kind != FfiAnimationKind::CssAnimation {
        return Easing::default();
    }
    animation.borrow().css_animation().default_easing.easing()
}

/// Whether the effect uses only replace keyframes.
fn uses_replace_keyframes(keyframes: Option<&Arc<KeyframeSet>>) -> bool {
    keyframes.is_some_and(|keyframes| !keyframes.has_additive_keyframe())
}

/// Whether a keyframe of the effect leaves a property `is_property` names out, taking the underlying value, which is
/// the output of the effects beneath the winner where there are any. The compositor only knows the element's own style.
fn takes_the_underlying_value(keyframes: Option<&Arc<KeyframeSet>>, is_property: impl Fn(u16) -> bool) -> bool {
    let Some(keyframes) = keyframes else {
        return false;
    };
    keyframes.keyframes().iter().any(|keyframe| {
        keyframes.target_properties().iter().any(|&property| {
            is_property(property)
                && keyframes
                    .declarations_of(keyframe)
                    .iter()
                    .find(|declaration| declaration.property_id == property)
                    .is_some_and(|declaration| declaration.value == KeyframeValue::ElementValue)
        })
    })
}

/// The candidates of a pass: the associated animations of the document with associated effects, which the host keeps
/// alive through `keep_alive` with `context` for the pass.
fn candidates_of(
    animations: &mut DocumentAnimations,
    keep_alive: Option<(FfiKeepAlive, *mut c_void)>,
) -> Vec<(AnimationHandle, EffectHandle)> {
    animations
        .set_mut(DocumentAnimationSetKind::Associated)
        .alive()
        .into_iter()
        .filter_map(|animation| {
            if let Some((keep_alive, context)) = keep_alive {
                // SAFETY: The host keeps the animation alive for the pass.
                unsafe { keep_alive(context, &animation) };
            }
            let effect = animation.borrow().effect().cloned()?;
            Some((animation, effect))
        })
        .collect()
}

/// https://www.w3.org/TR/web-animations-1/#animation-composite-order
/// Updates which of the associated animations of a document whose animations are `animations` the compositor runs,
/// replaces or throttles, through `host`.
///
/// # Safety
/// `animations` must be what a live document knows of animations, which asking for a sample reaches, and `host` must
/// hold live callbacks, a live document host and a live read of its render state for the call.
/// The intersection observers of the document are `intersection_observers`, the cell the document holds for them, or
/// null where it has none, which `collect_intersection_observers` hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_update_compositor_animations(
    animations: *mut DocumentAnimations,
    host: &FfiCompositorUpdateHost,
    intersection_observers: *mut c_void,
    collect_intersection_observers: Option<unsafe extern "C" fn(observers: *mut c_void, collector: *mut c_void)>,
) -> FfiCompositorUpdateOutcome {
    // SAFETY: Guaranteed by the caller.
    let document_host = unsafe { &*host.document_host };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|nodes| {
            let observations = CompositorObservations::collect(
                &mut main_thread(document_host),
                nodes,
                intersection_observers,
                collect_intersection_observers,
            );
            update_compositor_animations(animations, host, observations)
        })
    }
}

/// See [`animations_document_update_compositor_animations`], with the intersection observers of the document.
///
/// # Safety
///
/// As for [`animations_document_update_compositor_animations`].
unsafe fn update_compositor_animations<'a>(
    animations: *mut DocumentAnimations,
    host: &'a FfiCompositorUpdateHost,
    observations: CompositorObservations<'a>,
) -> FfiCompositorUpdateOutcome {
    let call = |function: unsafe extern "C" fn(*mut c_void)| {
        // SAFETY: The host answers synchronously.
        unsafe { function(host.context) }
    };
    // SAFETY: Guaranteed by the caller.
    let document_host = unsafe { &*host.document_host };
    let mut pass = Pass {
        host,
        document_host,
        // SAFETY: Guaranteed by the caller.
        main_thread: RefCell::new(unsafe { main_thread(document_host) }),
        // SAFETY: Guaranteed by the caller.
        read: unsafe { &*host.read },
        // SAFETY: Guaranteed by the caller.
        frames_kept_by_last_pass: std::mem::take(unsafe { &mut (*animations).forced_compositor_frames }),
        kept_frames: RefCell::default(),
        retained_content_before: FastMap::default(),
        boxes_retaining_content: RefCell::default(),
        competing_effects: Vec::new(),
        competing_index: HashMap::new(),
        in_effect_transform_effects_by_layout_node: HashMap::new(),
        animated_transform_preserves_axes: RefCell::new(HashMap::new()),
        observations: RefCell::new(observations),
    };
    let mut candidates = Vec::new();
    let mut transform_targets = Vec::new();
    // SAFETY: Guaranteed by the caller, and the borrow ends before any sample is asked for.
    let alive_candidates = candidates_of(unsafe { &mut *animations }, Some((host.keep_alive, host.context)));
    for (animation, effect) in alive_candidates {
        let facts = EffectFacts::of(&effect);
        let was_throttled = {
            let record = effect.borrow();
            record.has_flag(EffectFlag::CompositorDriven)
                || record.has_flag(EffectFlag::CompositorReplaced)
                || record.has_flag(EffectFlag::OffscreenThrottled)
        };
        let was_published = has_retained_compositor_animations(&effect);
        if let Some(target) = facts.target
            && let Some(layout_node) = pass.layout_node(target)
        {
            pass.note_target_layout_node(layout_node);
        }
        {
            let mut record = effect.borrow_mut();
            record.set_flag(EffectFlag::CompositorDriven, false);
            record.set_flag(EffectFlag::CompositorReplaced, false);
            record.set_flag(EffectFlag::OffscreenThrottled, false);
            record.set_flag(EffectFlag::ObservationRelevantCompositorAnimation, false);
        }

        let state = animation.borrow().timing_state(None);
        let candidate = Candidate {
            timing: state,
            offscreen: None,
            opacity_built: false,
            animation: animation.clone(),
            effect: effect.clone(),
            facts,
            was_throttled,
            was_published,
        };
        let facts = &candidate.facts;
        if state.play_state == AnimationPlayState::Idle
            || (!state.is_in_effect && state.phase != AnimationEffectPhase::Before)
        {
            candidates.push(candidate);
            continue;
        }
        let Some(target) = facts.target else {
            candidates.push(candidate);
            continue;
        };
        if state.is_in_effect && facts.targets_transform() {
            transform_targets.push(TransformAnimationTarget {
                element: target.element,
                effect: facts.id,
            });
        }
        let index = *pass.competing_index.entry(target).or_insert_with(|| {
            pass.competing_effects.push((target, CompetingEffects::default()));
            pass.competing_effects.len() - 1
        });
        let add_competing_effect =
            |pass: &mut Pass, select: fn(&mut CompetingEffects) -> &mut CompetingPropertyEffects| {
                let winner_animation = select(&mut pass.competing_effects[index].1)
                    .winner
                    .as_ref()
                    .map(|(_, animation)| animation.clone());
                let effect_produces_output = state.is_in_effect;
                let winner_produces_output = winner_animation
                    .as_ref()
                    .is_some_and(|animation| animation.borrow().timing_state(None).is_in_effect);
                let replaces_winner = match &winner_animation {
                    None => true,
                    Some(winner_animation) => {
                        (effect_produces_output && !winner_produces_output)
                            || (effect_produces_output == winner_produces_output
                                && pass.composite_order_is_before(winner_animation, &animation))
                    }
                };
                let property_effects = select(&mut pass.competing_effects[index].1);
                property_effects.effect_count += 1;
                if effect_produces_output && !facts.composite_is_replace {
                    property_effects.all_effects_use_replace = false;
                }
                if replaces_winner {
                    property_effects.winner = Some((effect.clone(), animation.clone()));
                }
            };
        if facts.targets(property_id::OPACITY) {
            add_competing_effect(&mut pass, |effects| &mut effects.opacity);
        }
        if facts.targets(property_id::BACKGROUND_COLOR) {
            add_competing_effect(&mut pass, |effects| &mut effects.background_color);
        }
        if facts.targets(property_id::FILTER) {
            add_competing_effect(&mut pass, |effects| &mut effects.filter);
        }
        if facts.targets_transform() {
            add_competing_effect(&mut pass, |effects| &mut effects.transform);
            if let Some(layout_node) = pass.layout_node(target) {
                pass.in_effect_transform_effects_by_layout_node
                    .entry(layout_node)
                    .or_default()
                    .push((effect.clone(), animation.clone()));
            }
        }
        candidates.push(candidate);
    }

    for (_, effects) in &mut pass.competing_effects {
        let validate_winner = |property_effects: &mut CompetingPropertyEffects, is_property: fn(u16) -> bool| {
            let keyframes = property_effects
                .winner
                .as_ref()
                .and_then(|(winner, _)| winner.borrow().keyframes().cloned());
            if !property_effects.all_effects_use_replace
                || (property_effects.winner.is_some() && !uses_replace_keyframes(keyframes.as_ref()))
                || (property_effects.winner.is_some()
                    && property_effects.effect_count > 1
                    && takes_the_underlying_value(keyframes.as_ref(), is_property))
            {
                property_effects.winner = None;
            }
        };
        validate_winner(&mut effects.opacity, |property| property == property_id::OPACITY);
        validate_winner(&mut effects.background_color, |property| {
            property == property_id::BACKGROUND_COLOR
        });
        validate_winner(&mut effects.filter, |property| property == property_id::FILTER);
        validate_winner(&mut effects.transform, is_transform_family);
    }

    // NB: An opacity of 1 does not otherwise create an effects frame. Give an otherwise publishable opacity
    //     animation a target before the normal handoff loop, and retain that target while the effect remains live.
    let mut forced_opacity_effects_layer = false;
    for candidate in &mut candidates {
        let facts = &candidate.facts;
        let Some(target) = facts.target else {
            continue;
        };
        if !facts.targets(property_id::OPACITY)
            || !pass
                .competing(&target)
                .is_some_and(|effects| effects.opacity.is_won_by(&candidate.effect))
        {
            continue;
        }
        let can_force_opacity_effects_layer = !facts.has_custom_properties()
            && facts.properties().iter().all(|&property| {
                matches!(property, property_id::OPACITY | property_id::BACKGROUND_COLOR)
                    || is_transform_family(property)
            });
        if pass.visibility_is_observed(target) || !can_force_opacity_effects_layer {
            continue;
        }

        if candidate.timing.can_throttle_offscreen_effect {
            let offscreen = pass.paint_only_effect_is_offscreen(facts, target);
            candidate.offscreen = Some(offscreen);
            if offscreen {
                continue;
            }
        }
        let build = pass.build(candidate, FfiVisualAnimationTargetKind::Opacity);
        candidate.opacity_built = build.built;
        let missing_visual_context_node = build.missing_visual_context_node;
        let Some(layout_node) = pass.layout_node(target) else {
            continue;
        };
        let already_forced_effects_layer = pass.frame_is_stale(layout_node, FfiCompositorFrameKind::EffectsLayer);
        if !missing_visual_context_node && !already_forced_effects_layer {
            continue;
        }
        if missing_visual_context_node && pass.request_frame(layout_node, FfiCompositorFrameKind::EffectsLayer) {
            forced_opacity_effects_layer = true;
        }
        pass.keep_frame(layout_node, FfiCompositorFrameKind::EffectsLayer);
    }
    if forced_opacity_effects_layer {
        call(host.refresh_viewport_mapping);
    }

    let mut outcome = FfiCompositorUpdateOutcome::default();
    let mut wakeup_delay = None;
    let mut has_throttled_animation_style_update = host.has_throttled_animation_style_update;
    let mut only_translates_horizontally_cache: HashMap<AnimationEffectId, bool> = HashMap::new();
    for candidate in &mut candidates {
        let effect = &candidate.effect;
        if forced_opacity_effects_layer {
            candidate.opacity_built = false;
            candidate.offscreen = None;
        }
        if !candidate.opacity_built
            && let Some(state) = existing_state(effect)
        {
            // SAFETY: The effect keeps its state for as long as it lives.
            unsafe { (*state).clear_pending() };
        }
        let published_compositor_animation = update_candidate(
            &pass,
            candidate,
            &transform_targets,
            &mut wakeup_delay,
            &mut only_translates_horizontally_cache,
        );

        if let Some(state) = existing_state(effect) {
            // SAFETY: The effect keeps its state for as long as it lives.
            unsafe {
                if !published_compositor_animation {
                    (*state).clear_retained();
                }
                (*state).clear_pending();
            }
        }
        let (is_throttled, is_observation_relevant) = {
            let record = effect.borrow();
            (
                record.has_flag(EffectFlag::CompositorDriven)
                    || record.has_flag(EffectFlag::CompositorReplaced)
                    || record.has_flag(EffectFlag::OffscreenThrottled),
                record.has_flag(EffectFlag::ObservationRelevantCompositorAnimation),
            )
        };
        if is_observation_relevant {
            outcome.has_observation_relevant_compositor_animation = true;
        }
        if candidate.was_throttled && !is_throttled {
            request_observation_sample(effect);
            outcome.requested_withdrawn_effect_sample = true;
        }
        if !has_throttled_animation_style_update && can_skip_per_frame_style_update(effect) {
            call(host.note_throttled_animation_style_update);
            has_throttled_animation_style_update = true;
        }
    }
    if let Some(delay) = wakeup_delay {
        outcome.has_wakeup_delay = true;
        outcome.wakeup_delay = delay;
    }
    let kept_frames = pass.finish();
    // SAFETY: Guaranteed by the caller.
    unsafe { (*animations).forced_compositor_frames = kept_frames };
    outcome
}

/// Decides how the compositor handles the effect of `candidate`, answering whether it published compositor animations
/// of it.
fn update_candidate(
    pass: &Pass,
    candidate: &Candidate,
    transform_targets: &[TransformAnimationTarget],
    wakeup_delay: &mut Option<f64>,
    only_translates_horizontally_cache: &mut HashMap<AnimationEffectId, bool>,
) -> bool {
    let host = pass.host;
    let effect = &candidate.effect;
    let facts = &candidate.facts;
    let Some(target) = facts.target else {
        return false;
    };
    if !facts.has_target_properties() {
        return false;
    }
    let state = &candidate.timing;
    if state.play_state == AnimationPlayState::Idle
        || (!state.is_in_effect && state.phase != AnimationEffectPhase::Before)
    {
        return false;
    }
    let set_flag = |flag: EffectFlag, value: bool| {
        effect.borrow_mut().set_flag(flag, value);
    };
    let mut schedule_next_phase_wakeup = |state: &FfiAnimationTimingState| {
        // NB: The record decides when the effect next changes phase.
        if let Some(delay) = state.next_phase_boundary_delay.get() {
            minimum(wakeup_delay, delay);
        }
    };

    // NB: The record decides whether the timing of the effect lets it be throttled.
    if state.can_throttle_offscreen_effect
        && candidate
            .offscreen
            .unwrap_or_else(|| pass.paint_only_effect_is_offscreen(facts, target))
    {
        set_flag(EffectFlag::OffscreenThrottled, true);
        schedule_next_phase_wakeup(state);
        return false;
    }

    let targets_opacity = facts.targets(property_id::OPACITY);
    let targets_background_color = facts.targets(property_id::BACKGROUND_COLOR);
    let targets_filter = facts.targets(property_id::FILTER);
    let targets_transform = facts.targets_transform();
    if !facts.may_run_on_the_compositor {
        return false;
    }
    let target_effects = pass
        .competing(&target)
        .expect("an effect in effect competes for its target");
    let all_targeted_properties_have_replace_winners = (!targets_opacity || target_effects.opacity.winner.is_some())
        && (!targets_background_color || target_effects.background_color.winner.is_some())
        && (!targets_filter || target_effects.filter.winner.is_some())
        && (!targets_transform || target_effects.transform.winner.is_some());
    let selected_for_opacity = targets_opacity && target_effects.opacity.is_won_by(effect);
    let selected_for_background_color = targets_background_color && target_effects.background_color.is_won_by(effect);
    let selected_for_filter = targets_filter && target_effects.filter.is_won_by(effect);
    let selected_for_transform = targets_transform && target_effects.transform.is_won_by(effect);

    // Background colors are display-list content, so associate their fill commands with a dedicated metadata
    // frame. Validate the descriptor before forcing that frame, which requires one repaint before the animation
    // can move to the compositor.
    let mut background_color_layout_node = None;
    let mut background_color_animation_was_built = false;
    if selected_for_background_color
        && let Some(layout_node) = pass.layout_node(target)
        && !host.force_dark_applies
        && background_color_can_be_compositor_animated(pass.document_host, pass.read, layout_node)
    {
        let build = pass.build(candidate, FfiVisualAnimationTargetKind::BackgroundColor);
        background_color_animation_was_built = build.built;
        if build.built || build.missing_visual_context_node {
            background_color_layout_node = Some(layout_node);
            if build.missing_visual_context_node {
                pass.request_frame(layout_node, FfiCompositorFrameKind::BackgroundColor);
            }
        }
    }

    // Filters need an effects frame whose filter payload can be replaced. Validate the descriptor before forcing
    // that frame, which requires one repaint before the animation can move to the compositor.
    let mut filter_layout_node = None;
    let mut filter_animation_was_built = false;
    if selected_for_filter && let Some(layout_node) = pass.layout_node(target) {
        let build = pass.build(candidate, FfiVisualAnimationTargetKind::Filter);
        filter_animation_was_built = build.built;
        if build.built || build.missing_visual_context_node {
            filter_layout_node = Some(layout_node);
            if build.missing_visual_context_node {
                pass.request_frame(layout_node, FfiCompositorFrameKind::EffectsLayer);
            }
        }
    }

    if !selected_for_opacity && !selected_for_background_color && !selected_for_filter && !selected_for_transform {
        if all_targeted_properties_have_replace_winners && state.can_throttle_replaced_effect {
            set_flag(EffectFlag::CompositorReplaced, true);
            schedule_next_phase_wakeup(state);
        }
        return false;
    }

    let compositor_animation_state = state_of(effect);
    let mut opacity_was_handed_off = !selected_for_opacity;
    if selected_for_opacity
        && (candidate.opacity_built || pass.build(candidate, FfiVisualAnimationTargetKind::Opacity).built)
    {
        opacity_was_handed_off = true;
    }
    let background_color_was_handed_off = !selected_for_background_color || background_color_animation_was_built;
    if let Some(layout_node) = background_color_layout_node {
        pass.keep_frame(layout_node, FfiCompositorFrameKind::BackgroundColor);
    }
    if let Some(layout_node) = filter_layout_node {
        pass.keep_frame(layout_node, FfiCompositorFrameKind::EffectsLayer);
    }
    let filter_was_handed_off = !selected_for_filter || filter_animation_was_built;
    let mut transform_was_handed_off = !selected_for_transform;
    if selected_for_transform {
        let build = pass.build(candidate, FfiVisualAnimationTargetKind::Transform);
        transform_was_handed_off = build.built;
        if build.only_translates_horizontally_is_known {
            only_translates_horizontally_cache.insert(facts.id, build.only_translates_horizontally);
        }
    }

    if selected_for_opacity && pass.visibility_is_observed(target) {
        // SAFETY: The effect keeps its state for as long as it lives.
        unsafe { (*compositor_animation_state).discard_pending(FfiVisualAnimationTargetKind::Opacity) };
        opacity_was_handed_off = false;
    }

    let mut transform_affects_observation = false;
    let mut requires_main_thread_observation_sampling = false;
    if selected_for_transform {
        let only_translates_horizontally = *only_translates_horizontally_cache.entry(facts.id).or_insert_with(|| {
            pass.layout_node(target).is_some_and(|layout_node| {
                pass.ask_transform_keyframes(effect, facts, layout_node, effect_only_translates_horizontally)
            })
        });
        let query = TransformObservation {
            pass,
            effect: facts.id,
            only_translates_horizontally,
            transform_targets,
        };
        // SAFETY: The host lends its viewport mapping for the pass.
        let viewport_mapping = unsafe { &*host.viewport_mapping };
        transform_affects_observation = pass
            .observations
            .borrow_mut()
            .transform_affects_intersection_observation(
                &pass.main_thread,
                viewport_mapping,
                pass.element(target),
                &query,
                &mut requires_main_thread_observation_sampling,
            );
    }
    // SAFETY: The effect keeps its state for as long as it lives.
    let compositor_animation_state = unsafe { &mut *compositor_animation_state };
    if requires_main_thread_observation_sampling {
        compositor_animation_state.discard_pending(FfiVisualAnimationTargetKind::Transform);
        transform_was_handed_off = false;
    }

    if !compositor_animation_state.has_pending() {
        if selected_for_transform
            && !transform_affects_observation
            && pass.transform_subtree_is_clipped_outside_viewport(target)
        {
            set_flag(EffectFlag::OffscreenThrottled, true);
        }
        return false;
    }
    if all_targeted_properties_have_replace_winners
        && opacity_was_handed_off
        && background_color_was_handed_off
        && filter_was_handed_off
        && transform_was_handed_off
    {
        set_flag(EffectFlag::CompositorDriven, true);
    }
    set_flag(
        EffectFlag::ObservationRelevantCompositorAnimation,
        transform_affects_observation || (selected_for_transform && pass.moves_auto_content_visibility(target)),
    );
    schedule_next_phase_wakeup(state);
    // OPTIMIZATION: Ordinary rendering updates advance the WebContent timeline without changing compositor
    //               playback. An effect published before keeps the anchors of the animations whose parameters
    //               did not change.
    let published = compositor_animation_state.publish_pending(candidate.was_published);
    pass.document_host.publish_compositor_animations(published);
    if let Some(layout_node) = pass.layout_node(target) {
        pass.boxes_retaining_content.borrow_mut().insert(layout_node);
    }
    true
}

/// The local time of the next iteration event of a CSS animation whose ticks are throttled, whose timing is `state`.
pub(crate) fn next_throttled_animation_iteration_event_time(
    state: &FfiAnimationTimingState,
    effect: &AnimationEffectCell,
) -> Option<f64> {
    // NB: The record decides this as far as the timing goes.
    let time = state.next_throttled_iteration_event_time.get()?;
    if !can_skip_per_frame_style_update(effect) || state.phase != AnimationEffectPhase::Active {
        return None;
    }
    Some(time)
}

/// Wakes the throttled and compositor-driven animations of a document whose animations are `animations` at
/// `timestamp`: asks for the samples of those that reached an instant the main thread must see, and answers when the
/// next is due.
///
/// # Safety
/// `animations` must be what a live document knows of animations, which asking for a sample reaches.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_service_compositor_animation_wakeup(
    animations: *mut DocumentAnimations,
    timestamp: f64,
) -> FfiCompositorWakeupOutcome {
    let mut next_wakeup_delay = None;
    let mut outcome = FfiCompositorWakeupOutcome::default();
    // SAFETY: Guaranteed by the caller, and the borrow ends before any sample is asked for.
    let candidates = candidates_of(unsafe { &mut *animations }, None);
    for (animation, effect) in candidates {
        if is_held_in_skipped_contents(&animation) {
            continue;
        }
        let state = animation.borrow().timing_state(Some(timestamp));
        let Some(current_time) = state.current_time_at_timestamp.get() else {
            continue;
        };
        if current_time.r#type != TimeValueType::Milliseconds {
            continue;
        }
        let current_time = current_time.value;
        let timing = state.effect;
        let playback_rate = state.playback.playback_rate;
        let (is_compositor_driven_or_replaced, is_offscreen_throttled) = {
            let record = effect.borrow();
            (
                record.has_flag(EffectFlag::CompositorDriven) || record.has_flag(EffectFlag::CompositorReplaced),
                record.has_flag(EffectFlag::OffscreenThrottled),
            )
        };
        let is_compositor_handled = is_compositor_driven_or_replaced || has_retained_compositor_animations(&effect);
        if !state.playback.has_pending_play_task
            && !state.playback.has_pending_pause_task
            && playback_rate > 0.0
            && timing.start_delay.r#type == TimeValueType::Milliseconds
            && state.phase == AnimationEffectPhase::Before
        {
            if current_time < timing.start_delay.value {
                minimum(
                    &mut next_wakeup_delay,
                    (timing.start_delay.value - current_time) / playback_rate,
                );
            } else {
                request_observation_sample(&effect);
                outcome.reached_wakeup = true;
                if is_compositor_handled {
                    outcome.reached_compositor_active_start = true;
                }
            }
        }
        if let Some(iteration_event_time) = next_throttled_animation_iteration_event_time(&state, &effect)
            && !can_skip_per_frame_animation_tick(&effect)
        {
            if current_time < iteration_event_time {
                minimum(
                    &mut next_wakeup_delay,
                    (iteration_event_time - current_time) / playback_rate,
                );
            } else {
                outcome.reached_wakeup = true;
            }
        }
        let is_offscreen_handled = is_offscreen_throttled && can_skip_per_frame_style_update(&effect);
        if (!is_compositor_handled && !is_offscreen_handled) || timing.iteration_count.is_infinite() {
            continue;
        }
        let active_end = timing.start_delay.value + timing.iteration_duration.value * timing.iteration_count;
        if current_time < active_end {
            minimum(&mut next_wakeup_delay, (active_end - current_time) / playback_rate);
            continue;
        }
        request_observation_sample(&effect);
        outcome.reached_wakeup = true;
    }
    if let Some(delay) = next_wakeup_delay {
        outcome.has_next_wakeup_delay = true;
        outcome.next_wakeup_delay = delay;
    }
    outcome
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn web_animation_set_needs_animated_style_update(
        _effect: *const std::ffi::c_void,
        _target: std::ptr::NonNull<std::ffi::c_void>,
    ) {
        unreachable!("the tests update no compositor animations")
    }
}
