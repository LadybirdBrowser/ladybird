/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The animation elements of SVG, the timelines of SVG document fragments, and the time events of the animations.
//! https://svgwg.org/specs/animations/

pub mod saved_timeline;

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use libsnapshot_rust::SnapshotInParts;
use std::rc::Rc;
use std::sync::Arc;

use ak::{Utf16FlyString, Utf16StringUnits};
use libcompositing_rust::easing::Easing;
use libgc_api::Trace;
use libgfx_rust::geometry::FloatPoint;
use libgfx_rust::path::{Path, PathVertex};
use libwebcommon_rust::infra::strings::strip_leading_and_trailing_ascii_whitespace;

use smallvec::SmallVec;

use self::saved_timeline::SavedTimeline;
use super::attribute_parser::{
    TRANSFORM_ROTATE, TRANSFORM_SCALE, TRANSFORM_SKEW_X, TRANSFORM_SKEW_Y, TRANSFORM_TRANSLATE, Transform,
    animation_transform, parse_svg_clock_value_in_milliseconds, parse_svg_number, parse_svg_number_percentage,
    parse_svg_transform, transform_matrix, units_input,
};
use super::parser::{Input, Parser};
use super::path_parser::{ParsedPath, parse_utf16_path};
use super::style_references::decode_fragment_identifier;
use super::svg_element::{parse_presentation_attribute, presentation_attribute_property};
use crate::animations::animation::{AnimationHandle, AnimationKind, SmilHolder};
use crate::animations::bindings_api::{parse_easing_function, set_effect_target_element};
use crate::animations::easing::CompactEasing;
use crate::animations::effect::EffectHandle;
use crate::animations::ffi::run_procedure;
use crate::animations::keyframes::{
    CompositeOperationOrAuto, KeyframeProperty, KeyframeSet, ProcessedKeyframe, is_animatable_property, key_of_offset,
};
use crate::animations::pending_animation_events::TimeEventType;
use crate::animations::procedures::Invalidate;
use crate::animations::timeline_host::default_document_timeline;
use crate::animations::timing::{FillMode, PlaybackDirection, SpecifiedEffectTiming, SpecifiedIterationDuration};
use crate::css::calc::ANGLE_UNIT_NAMES;
use crate::css::property_metadata::property_id;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::style_compute::{LENGTH_UNIT_CANONICAL_PX_RATIOS, LENGTH_UNIT_NAMES, px_length_unit};
use crate::css::style_value::{
    RetainedStyleValueData, RetainedStyleValueDataList, StyleValueBox, StyleValueData, TransformationPayload,
};
use crate::css::style_value_arc::StyleValueArc;
use crate::css::transform_functions::transform_function;
use crate::dom::bindings::{may_run_script_and_node as bindings_main_thread_and_node, node};
use crate::dom::element::as_element;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rare_extras::{ensure_svg_extras, svg_extras};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{BorrowedString, units_equal_ascii};
use crate::dom::svg_geometry_element::equivalent_path;
use crate::dom::svg_graphics_element::{outermost_svg_element, owner_svg_element};
use crate::html::fragment_scrolling::is_completely_loaded;
use crate::html::hyperlink::xlink_href_value;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace, in_quirks_mode};
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

/// The field of the SVG extras of a node that holds the state of an animation element, the timeline of an outermost
/// svg element, or what a document does for them.
#[derive(Default)]
pub(crate) struct SmilField(OnceCell<Box<Smil>>);

enum Smil {
    AnimationElement(AnimationElementState),
    Svg(RefCell<Option<Rc<TimeContainer>>>),
    Document(DocumentState),
}

#[derive(Default)]
struct AnimationElementState {
    // NB: The animation of the element, which the element holds until it lets go of it, and the time container of the
    //     timeline it plays on.
    animation: RefCell<Option<(AnimationHandle, Rc<TimeContainer>)>>,
    // NB: The latest instance times that the DOM methods created, in milliseconds on the timeline of the SVG document
    //     fragment.
    begin_instance_time_from_dom: Cell<Option<f64>>,
    end_instance_time_from_dom: Cell<Option<f64>>,
    // NB: What the time events that were last queued said about the interval, and when they were queued.
    time_events_reported_active: Cell<bool>,
    time_events_begin_time: Cell<Option<f64>>,
    time_events_iteration: Cell<f64>,
    time_events_last_checked_time: Cell<Option<f64>>,
    referenced_motion_path: RefCell<Option<MotionPath>>,
}

#[derive(Default)]
struct DocumentState {
    time_containers_to_begin: RefCell<Vec<Rc<TimeContainer>>>,
    animate_motion_elements_to_update: RefCell<Vec<NodePointer>>,
    referencing_animations: RefCell<Vec<NodePointer>>,
    targets_dirty: Cell<bool>,
}

// SAFETY: Visits the cells of the animation in place, and the nodes by value, in memory that the node owns, which
//         nothing frees or moves but the destruction of its rare data.
unsafe impl Trace for SmilField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        match self.0.get().map(|smil| &**smil) {
            Some(Smil::AnimationElement(state)) => {
                if let Some((animation, _)) = &*state.animation.borrow() {
                    animation.for_each_host_cell(|cell| {
                        // SAFETY: The record of the animation names live cells.
                        unsafe { visitor.visit_foreign_cell(cell) };
                    });
                }
            }
            Some(Smil::Document(state)) => {
                for &element in state
                    .animate_motion_elements_to_update
                    .borrow()
                    .iter()
                    .chain(state.referencing_animations.borrow().iter())
                {
                    // SAFETY: The list keeps the element alive.
                    visitor.visit(unsafe { NodeRef::from_pointer(element) });
                }
            }
            Some(Smil::Svg(_)) | None => {}
        }
    }
}

fn smil<'a>(node: NodeRef) -> Option<&'a Smil> {
    svg_extras(node)?.smil.0.get().map(|smil| &**smil)
}

fn ensure_smil<'a>(main_thread: &mut MainThread<'_>, node: NodeRef, create: impl FnOnce() -> Smil) -> &'a Smil {
    ensure_svg_extras(main_thread, node)
        .smil
        .0
        .get_or_init(|| Box::new(create()))
}

fn element_state<'a>(element: NodeRef) -> Option<&'a AnimationElementState> {
    match smil(element)? {
        Smil::AnimationElement(state) => Some(state),
        _ => None,
    }
}

/// Takes the animation of `element` out of its time container, as the element is finalized.
pub(crate) fn finalize(element: NodeRef) {
    let Some(state) = element_state(element) else {
        return;
    };
    let animation = state.animation.borrow_mut().take();
    if let Some((animation, time_container)) = animation {
        time_container.remove_animation(&animation);
        animation.note_smil_holder(SmilHolder::AnimationElement, false);
    }
}

fn ensure_element_state<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a AnimationElementState {
    let Smil::AnimationElement(state) = ensure_smil(main_thread, element, || {
        Smil::AnimationElement(AnimationElementState::default())
    }) else {
        unreachable!("an animation element keeps the state of one");
    };
    state
}

fn ensure_document_state<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentState {
    let Smil::Document(state) = ensure_smil(main_thread, document, || Smil::Document(DocumentState::default())) else {
        unreachable!("a document keeps the state of one");
    };
    state
}

fn svg_time_container(svg: NodeRef) -> Option<Rc<TimeContainer>> {
    match smil(svg)? {
        Smil::Svg(time_container) => time_container.borrow().clone(),
        _ => None,
    }
}

fn host_document(node: NodeRef) -> NonNull<c_void> {
    NonNull::from(node.document().cell()).cast()
}

// https://svgwg.org/specs/animations/#SVGElementTimelinebeginAttribute
// The outermost svg element of an SVG document fragment defines a timeline. Absolute times used by animation elements
// in an SVG document fragment are relative to the document fragment's timeline.
// NB: The animations of the timeline play on the document timeline, with their current time kept equal to the
//     timeline's: while the timeline runs, they start at the time on the document timeline at which its current time
//     is zero, and while it is paused, they are held at the time it was paused at. Until the timeline begins, they
//     stay idle.
#[derive(Default, SnapshotInParts)]
struct TimeContainer {
    #[snapshot(made_again = "with the animation elements, which refuse the page")]
    animations: RefCell<Vec<AnimationHandle>>,
    #[snapshot(made_again = "the document of a page that is saved has loaded")]
    has_begun: Cell<bool>,
    #[snapshot(in_part = SavedTimeline::is_paused)]
    is_paused: Cell<bool>,
    #[snapshot(made_again = "the timeline has begun")]
    time_to_seek_to_once_begun: Cell<Option<f64>>,
    #[snapshot(in_part = SavedTimeline::paused_time)]
    paused_time: Cell<f64>,
    #[snapshot(in_part = SavedTimeline::zero_time)]
    zero_time: Cell<f64>,
}

impl TimeContainer {
    fn document_timeline_time(node: NodeRef) -> f64 {
        default_document_timeline(host_document(node))
            .current_time()
            .map_or(0.0, |time| time.value)
    }

    // https://svgwg.org/specs/animations/#SVGElementTimelinebeginAttribute
    /// The caller has the animations of the fragment synchronize to it.
    fn begin(&self, document: NodeRef) {
        // 'loadend'
        //     The document fragment's timeline starts the moment the load event for the outermost svg element is
        //     triggered.
        // NB: The caller decides when that moment is.
        assert!(!self.has_begun.replace(true), "a timeline begins once");

        // NB: Seek to the time that setCurrentTime() recorded before the timeline began, if any.
        let time = self.time_to_seek_to_once_begun.take().unwrap_or(0.0);
        if self.is_paused.get() {
            self.paused_time.set(time);
        } else {
            self.zero_time.set(Self::document_timeline_time(document) - time);
        }
    }

    // https://svgwg.org/specs/animations/#__svg__SVGSVGElement__pauseAnimations
    fn pause(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef) {
        // The pauseAnimations and unpauseAnimations methods are used to pause and unpause all of the animations within
        // the SVG document fragment.
        if self.is_paused.get() {
            return;
        }
        if self.has_begun.get() {
            self.paused_time.set(self.current_time_in_milliseconds(node));
        }
        self.is_paused.set(true);
        self.synchronize_animations(main_thread);
    }

    // https://svgwg.org/specs/animations/#__svg__SVGSVGElement__unpauseAnimations
    fn unpause(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef) {
        // The pauseAnimations and unpauseAnimations methods are used to pause and unpause all of the animations within
        // the SVG document fragment.
        if !self.is_paused.replace(false) {
            return;
        }
        if self.has_begun.get() {
            self.zero_time
                .set(Self::document_timeline_time(node) - self.paused_time.get());
        }
        self.synchronize_animations(main_thread);
    }

    // https://svgwg.org/specs/animations/#__svg__SVGSVGElement__getCurrentTime
    fn current_time_in_milliseconds(&self, node: NodeRef) -> f64 {
        // Return the current time in seconds relative to the start time of the timeline.
        // NB: This returns it in milliseconds, the unit of the document timeline.
        debug_assert!(self.has_begun.get());
        if self.is_paused.get() {
            return self.paused_time.get();
        }
        Self::document_timeline_time(node) - self.zero_time.get()
    }

    // https://svgwg.org/specs/animations/#__svg__SVGSVGElement__setCurrentTime
    fn seek_to_time_in_milliseconds(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef, time: f64) {
        // If the timeline for the current SVG document fragment has begun, then the timeline's current time (in seconds,
        // relative to the start time of the timeline) is set to seconds.
        // NB: Like other engines, clamp a negative time to the start of the timeline, as SVG Tiny 1.2 does.
        let time = time.max(0.0);
        if self.is_paused.get() {
            self.paused_time.set(time);
        } else {
            self.zero_time.set(Self::document_timeline_time(node) - time);
        }
        self.synchronize_animations(main_thread);
    }

    fn add_animation(&self, main_thread: &mut MayRunScript<'_>, animation: AnimationHandle) {
        self.animations.borrow_mut().push(animation.clone());
        self.synchronize_animation(main_thread, &animation);
    }

    fn remove_animation(&self, animation: &AnimationHandle) {
        let mut animations = self.animations.borrow_mut();
        if let Some(index) = animations.iter().position(|entry| entry.ptr_eq(animation)) {
            animations.remove(index);
        }
    }

    fn synchronize_animations(&self, main_thread: &mut MayRunScript<'_>) {
        let animations = self.animations.borrow().clone();
        for animation in &animations {
            self.synchronize_animation(main_thread, animation);
        }
    }

    fn synchronize_animation(&self, main_thread: &mut MayRunScript<'_>, animation: &AnimationHandle) {
        if !self.has_begun.get() {
            return;
        }
        run_procedure(main_thread, animation, |procedures| {
            procedures.synchronize_with_smil_time_container(
                self.zero_time.get(),
                self.is_paused.get().then_some(self.paused_time.get()),
            );
        });
        synchronize_animated_transform(animation);
    }
}

/// `time_container` is new, so it has no animation to synchronize yet.
fn begin_time_container_once_loaded(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    time_container: Rc<TimeContainer>,
) {
    // AD-HOC: The timeline of an SVG document fragment should begin when the load event for its outermost svg element
    //         is triggered. Begin it once the document has completely loaded instead, which comes after that event,
    //         or right away for a fragment that is inserted after that.
    if is_completely_loaded(document) {
        time_container.begin(document);
        return;
    }
    ensure_document_state(main_thread, document)
        .time_containers_to_begin
        .borrow_mut()
        .push(time_container);
}

fn create_time_container_if_outermost(main_thread: &mut MainThread<'_>, svg: NodeRef) {
    // The outermost svg element of an SVG document fragment defines its timeline, which it keeps when it is removed or
    // moved and inserted again. The animations inside it update after it, as it comes first in tree order.
    if svg_time_container(svg).is_some() || !svg.is_connected() || owner_svg_element(svg).is_some() {
        return;
    }
    let time_container = Rc::new(TimeContainer::default());
    let Smil::Svg(slot) = ensure_smil(main_thread, svg, || Smil::Svg(RefCell::default())) else {
        unreachable!("an svg element keeps the timeline of one");
    };
    *slot.borrow_mut() = Some(time_container.clone());
    begin_time_container_once_loaded(main_thread, svg.document(), time_container);
}

/// The insertion and moving steps of an svg element.
pub(crate) fn svg_insertion_steps(main_thread: &mut MayRunScript<'_>, svg: NodeRef) {
    create_time_container_if_outermost(main_thread, svg);
}

pub(crate) fn svg_moving_steps(tree: &mut TreeChange<'_, '_>, svg: NodeRef, _: IsSubtreeRoot, _: NodeRef) {
    create_time_container_if_outermost(tree, svg);
}

/// The adopting steps of an svg element.
pub(crate) fn svg_adopting_steps(_: &mut TreeChange<'_, '_>, svg: NodeRef, _: NodeRef) {
    // A time container follows the document timeline of the document it was created for, so an adopted svg element
    // creates a new one once it is inserted.
    if let Some(Smil::Svg(time_container)) = smil(svg) {
        time_container.take();
    }
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__pauseAnimations
pub fn pause_animations(cx: impl OnMainThread, svg: &NodeCell) {
    let main_thread = &mut MayRunScript::of(cx);
    let svg = node(cx, svg);
    // When pauseAnimations() is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    if owner_svg_element(svg).is_some() {
        return;
    }

    // 2. Pause the timeline that controls SVG animations for the SVG document fragment that the ‘svg’ element is in.
    // NB: An svg element that has never been connected has no timeline.
    if let Some(time_container) = svg_time_container(svg) {
        time_container.pause(main_thread, svg);
    }
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__unpauseAnimations
pub fn unpause_animations(cx: impl OnMainThread, svg: &NodeCell) {
    let main_thread = &mut MayRunScript::of(cx);
    let svg = node(cx, svg);
    // When unpauseAnimations() is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    if owner_svg_element(svg).is_some() {
        return;
    }

    // 2. Unpause the timeline that controls SVG animations for the SVG document fragment that the ‘svg’ element is in.
    if let Some(time_container) = svg_time_container(svg) {
        time_container.unpause(main_thread, svg);
    }
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__animationsPaused
pub fn animations_paused(cx: impl OnMainThread, svg: &NodeCell) -> bool {
    let svg = node(cx, svg);
    // When animationsPaused() is called, true is returned if the timeline that controls SVG animations for the SVG
    // document fragment that the ‘svg’ element in has been paused by pauseAnimations; otherwise, false is returned.
    time_container(svg).is_some_and(|time_container| time_container.is_paused.get())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__getCurrentTime
pub fn svg_current_time(cx: impl OnMainThread, svg: &NodeCell) -> f32 {
    let svg = node(cx, svg);
    // When getCurrentTime() is called, the following steps are run:
    // 1. If the timeline for the current SVG document fragment has not yet begun, then return 0.
    // 2. Otherwise, the timeline for the current SVG document fragment has begun. Return the current time in seconds
    //    relative to the start time of the timeline.
    seconds_since_begin(svg)
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__setCurrentTime
pub fn set_current_time(cx: impl OnMainThread, svg: &NodeCell, seconds: f32) {
    let (mut main_thread, svg) = bindings_main_thread_and_node(cx, svg);
    // When setCurrentTime(seconds) is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    let Some(time_container) = owner_svg_element(svg)
        .is_none()
        .then(|| svg_time_container(svg))
        .flatten()
    else {
        return;
    };

    // 2. If the timeline for the current SVG document fragment has begun, then the timeline's current time (in seconds,
    //    relative to the start time of the timeline) is set to seconds.
    let milliseconds = f64::from(seconds) * 1000.0;
    if time_container.has_begun.get() {
        update_animation_references(&mut main_thread, svg.document());
        time_container.seek_to_time_in_milliseconds(&mut main_thread, svg, milliseconds);
        return;
    }

    // 3. Otherwise, the timeline has not begun. seconds is recorded on the current SVG document fragment as the time to
    //    be seeked to once the timeline has begun. If multiple calls to setCurrentTime are made before the timeline has
    //    begun, the most recent call's time will be used to seek the timeline once it begins.
    time_container
        .time_to_seek_to_once_begun
        .set(Some(milliseconds.max(0.0)));
}

/// The time container of the timeline of the SVG document fragment that `element` is in, if it has one.
fn time_container(element: NodeRef) -> Option<Rc<TimeContainer>> {
    svg_time_container(outermost_svg_element(element)?)
}

/// The current time of the timeline of the SVG document fragment that `element` is in, in seconds, or 0 until it has
/// begun.
fn seconds_since_begin(element: NodeRef) -> f32 {
    (current_presentation_time(element) / 1000.0) as f32
}

fn current_presentation_time(element: NodeRef) -> f64 {
    // NB: Like SVGSVGElement.getCurrentTime(), the time is 0 until the timeline has begun.
    time_container(element)
        .filter(|time_container| time_container.has_begun.get())
        .map_or(0.0, |time_container| {
            time_container.current_time_in_milliseconds(element)
        })
}

fn attribute_value<'a>(main_thread: &'a MainThread<'_>, element: NodeRef, name: usize) -> Option<Utf16StringUnits<'a>> {
    attribute(as_element(main_thread, element), name).map(|value| value.units())
}

fn attribute_is(main_thread: &MainThread<'_>, element: NodeRef, name: usize, value: &str) -> bool {
    attribute_value(main_thread, element, name).is_some_and(|units| units_equal_ascii(units, value))
}

/// The insertion, removing and moving steps of an animation element.
pub(crate) fn animation_insertion_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    update_animation(main_thread, element);
}

pub(crate) fn animation_removing_steps(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    // NB: The list of the document does not keep the element alive, so the element leaves it right away.
    update_references_of_animation(tree, element);
    tree.owe(update_animation, element);
}

pub(crate) fn animation_moving_steps(tree: &mut TreeChange<'_, '_>, element: NodeRef, _: IsSubtreeRoot, _: NodeRef) {
    // NB: The list of the document does not keep the element alive, so the element leaves it right away.
    update_references_of_animation(tree, element);
    tree.owe(update_animation, element);
}

/// The attribute change steps of an animation element.
pub(crate) fn animation_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _: Option<BorrowedString>,
    _: bool,
) {
    if name.local_name().raw_identity() == ak::fly_string_raw!("href")
        && name
            .namespace()
            .is_none_or(|ns| ns.raw_identity() == crate::namespace::XLINK.raw_identity())
    {
        update_animation(main_thread, element);
        return;
    }
    if name.namespace().is_some() {
        return;
    }
    let class_names: &[usize] = match element.class_id() {
        NodeClassId::SVGAnimateElement | NodeClassId::SVGAnimateTransformElement => &[
            ak::fly_string_raw!("type"),
            ak::fly_string_raw!("accumulate"),
            ak::fly_string_raw!("additive"),
            ak::fly_string_raw!("by"),
            ak::fly_string_raw!("calcMode"),
            ak::fly_string_raw!("from"),
            ak::fly_string_raw!("keySplines"),
            ak::fly_string_raw!("keyTimes"),
            ak::fly_string_raw!("to"),
            ak::fly_string_raw!("values"),
        ],
        NodeClassId::SVGAnimateMotionElement => &[
            ak::fly_string_raw!("accumulate"),
            ak::fly_string_raw!("additive"),
            ak::fly_string_raw!("by"),
            ak::fly_string_raw!("calcMode"),
            ak::fly_string_raw!("from"),
            ak::fly_string_raw!("keyPoints"),
            ak::fly_string_raw!("keySplines"),
            ak::fly_string_raw!("keyTimes"),
            ak::fly_string_raw!("path"),
            ak::fly_string_raw!("rotate"),
            ak::fly_string_raw!("to"),
            ak::fly_string_raw!("values"),
        ],
        NodeClassId::SVGSetElement => &[ak::fly_string_raw!("to")],
        _ => &[],
    };
    let local_name = name.local_name().raw_identity();
    if [
        ak::fly_string_raw!("attributeName"),
        ak::fly_string_raw!("begin"),
        ak::fly_string_raw!("dur"),
        ak::fly_string_raw!("fill"),
        ak::fly_string_raw!("repeatCount"),
        ak::fly_string_raw!("repeatDur"),
    ]
    .iter()
    .chain(class_names)
    .any(|&name| local_name == name)
    {
        update_animation(main_thread, element);
    }
}

pub(crate) fn animation_target_ids_changed(document: NodeRef) {
    if let Some(Smil::Document(state)) = smil(document) {
        state.targets_dirty.set(true);
    }
}

fn animation_href<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<Utf16StringUnits<'a>> {
    let view = as_element(main_thread, element);
    attribute_in_no_namespace(view, ak::fly_string_raw!("href"))
        .or_else(|| xlink_href_value(view))
        .map(|href| href.units())
}

// https://svgwg.org/specs/animations/#HrefAttribute
fn target_element(main_thread: &MainThread<'_>, element: NodeRef) -> Option<NodeRef> {
    if let Some(href) = animation_href(main_thread, element) {
        // FIXME: Resolve non-fragment URLs to the target document.
        let href = code_units(href);
        let fragment = strip_leading_and_trailing_ascii_whitespace(&href).strip_prefix(&[u16::from(b'#')])?;
        return get_an_element_by_id(
            element.root(),
            Utf16StringUnits::Utf16(&decode_fragment_identifier(fragment)),
        )
        .filter(|target| target.class_id().is_a(NodeClassId::SVGElement));
    }
    // If the ‘href’ attribute or the deprecated ‘xlink:href’ attribute is not provided, then the target element will
    // be the immediate parent element of the current animation element.
    element
        .parent()
        .filter(|parent| parent.class_id().is_a(NodeClassId::SVGElement))
}

/// The targetElement attribute of an animation element.
pub fn animation_target_element(cx: impl OnMainThread, element: &NodeCell) -> Option<NodeRef> {
    let (main_thread, animation) = bindings_main_thread_and_node(cx, element);
    target_element(&main_thread, animation)
}

// https://svgwg.org/specs/animations/#AttributeNameAttribute
fn target_property(main_thread: &MainThread<'_>, element: NodeRef, target: NodeRef) -> Option<u16> {
    if element.class_id() == NodeClassId::SVGAnimateMotionElement {
        // https://svgwg.org/specs/animations/#AnimateMotionElementPathAttribute
        // The effect of a motion path animation is to add a supplemental transformation matrix onto the CTM for the
        // referenced object which causes a translation along the x- and y-axes of the current user coordinate system by
        // the computed X and Y values computed over time.
        // AD-HOC: Animate the translate property instead, which translates the target in the coordinate system of its
        //         parent, outside of its own transform, like the supplemental transformation matrix does. Unlike that
        //         matrix, it replaces any translate property of the target.
        return Some(property_id::TRANSLATE);
    }
    if element.class_id() == NodeClassId::SVGAnimateTransformElement {
        let (name, _) = transform_attribute_name(target);
        return attribute_is(main_thread, element, ak::fly_string_raw!("attributeName"), name)
            .then_some(property_id::TRANSFORM);
    }
    let attribute_name = code_units(attribute_value(
        main_thread,
        element,
        ak::fly_string_raw!("attributeName"),
    )?);

    // That is, when determining if ‘attributeName’ corresponds to an attribute name or a CSS property name, the
    // implementation must first search through the list of CSS properties for a matching property name.
    // AD-HOC: Use the target's presentation attributes, with the exceptions below.
    let attribute_name = Utf16FlyString::from_utf16(&attribute_name);
    let property_id = match (target.class_id(), attribute_name.raw_identity()) {
        // NB: On use, width and height are animated lengths even though they are not presentation attributes.
        (NodeClassId::SVGUseElement, ak::fly_string_raw!("width")) => property_id::WIDTH,
        (NodeClassId::SVGUseElement, ak::fly_string_raw!("height")) => property_id::HEIGHT,
        (class, name) => presentation_attribute_property(class, name)?,
    };
    // FIXME: If no matching property is found, the implementation must search for a matching attribute on the target
    //        element.
    (!matches!(
        property_id,
        property_id::TEXT_OVERFLOW | property_id::TRANSFORM | property_id::TRANSFORM_ORIGIN | property_id::WHITE_SPACE
    ) && is_animatable_property(property_id))
    .then_some(property_id)
}

// https://svgwg.org/specs/animations/#DurAttribute
fn simple_duration(main_thread: &MainThread<'_>, element: NodeRef) -> f64 {
    // If the animation does not have a ‘dur’ attribute, the simple duration is indefinite.
    // Clock-value
    //     Specifies the length of the simple duration in presentation time. Value must be greater than 0.
    // NB: An "indefinite" value specifies an indefinite simple duration, SVG ignores a "media" value, and SMIL
    //     Animation ignores a value with any error in its syntax. Each leaves the simple duration indefinite.
    attribute_value(main_thread, element, ak::fly_string_raw!("dur"))
        .and_then(parse_svg_clock_value_in_milliseconds)
        .filter(|duration| *duration > 0.0)
        .unwrap_or(f64::INFINITY)
}

// https://svgwg.org/specs/animations/#RepeatCountAttribute
fn repeat_count(main_thread: &MainThread<'_>, element: NodeRef) -> f64 {
    // NB: SMIL Animation ignores a value with any error in its syntax. Without a valid value, there is a single
    //     iteration, unless a repeatDur attribute repeats the animation function for as long as it says.
    attribute_value(main_thread, element, ak::fly_string_raw!("repeatCount"))
        .and_then(parse_repeat_count)
        .unwrap_or_else(|| {
            if repeat_duration(main_thread, element).is_some() {
                f64::INFINITY
            } else {
                1.0
            }
        })
}

// https://svgwg.org/specs/animations/#RepeatCountAttribute
fn parse_repeat_count(repeat_count: Utf16StringUnits<'_>) -> Option<f64> {
    // Specifies the number of iterations of the animation function. It can have the following attribute values:

    // <number>
    //     This is a (base 10) "floating point" numeric value that specifies the number of iterations. It can include
    //     partial iterations expressed as fraction values. A fractional value describes a portion of the simple
    //     duration. Values must be greater than 0.
    if let Some((count, false)) = parse_svg_number_percentage(repeat_count)
        && count > 0.0
        && count.is_finite()
    {
        return Some(f64::from(count));
    }

    // indefinite
    //     The animation is defined to repeat indefinitely (i.e. until the document ends).
    units_equal_ascii(repeat_count, "indefinite").then_some(f64::INFINITY)
}

// https://svgwg.org/specs/animations/#RepeatDurAttribute
fn repeat_duration(main_thread: &MainThread<'_>, element: NodeRef) -> Option<f64> {
    // Specifies the total duration for repeat. It can have the following attribute values:
    let repeat_duration = attribute_value(main_thread, element, ak::fly_string_raw!("repeatDur"))?;

    // "indefinite"
    //     The animation is defined to repeat indefinitely (i.e. until the document ends).
    if units_equal_ascii(repeat_duration, "indefinite") {
        return Some(f64::INFINITY);
    }

    // Clock-value
    //     Specifies the duration in presentation time to repeat the animation function f(t).
    parse_svg_clock_value_in_milliseconds(repeat_duration).filter(|duration| *duration > 0.0)
}

// https://svgwg.org/specs/animations/#FillAttribute
fn fill_mode(main_thread: &MainThread<'_>, element: NodeRef) -> FillMode {
    // freeze
    //     The animation effect F(t) is defined to freeze the effect value at the last value of the active duration.
    if attribute_is(main_thread, element, ak::fly_string_raw!("fill"), "freeze") {
        return FillMode::Forwards;
    }

    // remove
    //     The animation effect is removed (no longer applied) when the active duration of the animation is over.
    FillMode::None
}

#[derive(PartialEq)]
enum Restart {
    Always,
    WhenNotActive,
    Never,
}

// https://svgwg.org/specs/animations/#RestartAttribute
fn restart(main_thread: &MainThread<'_>, element: NodeRef) -> Restart {
    // NB: SMIL Animation ignores a value with any error in its syntax, which leaves the default value of always.
    if attribute_is(main_thread, element, ak::fly_string_raw!("restart"), "whenNotActive") {
        return Restart::WhenNotActive;
    }
    if attribute_is(main_thread, element, ak::fly_string_raw!("restart"), "never") {
        return Restart::Never;
    }
    Restart::Always
}

// https://svgwg.org/specs/animations/#BeginValueListSyntax
fn parse_offset_value_in_milliseconds(value: &[u16]) -> Option<f64> {
    // offset-value ::= ( S? "+" | "-" S? )? ( Clock-value )
    let (sign, clock_value) = match value.first() {
        Some(&sign) if sign == u16::from(b'-') => (-1.0, &value[1..]),
        Some(&sign) if sign == u16::from(b'+') => (1.0, &value[1..]),
        _ => (1.0, value),
    };
    parse_svg_clock_value_in_milliseconds(Utf16StringUnits::Utf16(clock_value)).map(|clock_value| sign * clock_value)
}

// https://svgwg.org/specs/animations/#BeginAttribute
fn begin_time_from_begin_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> Option<f64> {
    // NB: The initial value is 0s.
    let Some(begin) = attribute_value(main_thread, element, ak::fly_string_raw!("begin")) else {
        return Some(0.0);
    };

    // The attribute value is a semicolon separated list of values.
    // The interpretation of a list of begin times is detailed in SMIL Animation's section on "Evaluation of begin and
    // end time lists".
    // offset-value
    //     For SVG, the implicit syncbase begin is defined to be relative to the document begin.
    // "indefinite"
    //     The begin of the animation will be determined by a "beginElement()" method call or a hyperlink targeted to
    //     the element.
    // NB: The current interval begins at the earliest of the offset values, and without any, it has no begin time.
    // FIXME: Begin a new interval at each of the later offset values.
    // FIXME: Support the syncbase, event, repeat, accessKey and wallclock-sync values.
    code_units(begin)
        .split(|&unit| unit == u16::from(b';'))
        .filter_map(|item| parse_offset_value_in_milliseconds(strip_leading_and_trailing_ascii_whitespace(item)))
        .reduce(f64::min)
}

// https://www.w3.org/TR/smil-animation/#Timing-EvaluationOfBeginEndTimeLists
fn interval_begin_time(main_thread: &MainThread<'_>, element: NodeRef) -> Option<f64> {
    // NB: An instance time that a DOM method created replaces the begin times of the begin attribute, as it was only
    //     kept if it begins the current interval.
    element_state(element)
        .and_then(|state| state.begin_instance_time_from_dom.get())
        .or_else(|| begin_time_from_begin_attribute(main_thread, element))
}

// https://www.w3.org/TR/smil-animation/#Timing-EvaluationOfBeginEndTimeLists
fn interval_end_time(main_thread: &MainThread<'_>, element: NodeRef) -> Option<f64> {
    // NB: An end time before the begin time of the interval does not end it.
    // FIXME: Support the end attribute.
    let begin_time = interval_begin_time(main_thread, element)?;
    let end_time = element_state(element)?.end_instance_time_from_dom.get()?;
    (end_time >= begin_time).then_some(end_time)
}

fn is_active_at(main_thread: &MainThread<'_>, element: NodeRef, time: f64) -> bool {
    let Some(begin_time) = interval_begin_time(main_thread, element).filter(|begin_time| time >= *begin_time) else {
        return false;
    };
    let mut active_end = begin_time + simple_duration(main_thread, element) * repeat_count(main_thread, element);
    if let Some(end_time) = interval_end_time(main_thread, element) {
        active_end = active_end.min(end_time);
    }
    if let Some(repeat_duration) = repeat_duration(main_thread, element) {
        active_end = active_end.min(begin_time + repeat_duration);
    }
    time < active_end
}

fn keyframe(offset: f64, declarations: impl IntoIterator<Item = (u16, StyleValueArc)>) -> ProcessedKeyframe {
    ProcessedKeyframe {
        key: key_of_offset(offset),
        named_range_offset: None,
        composite: CompositeOperationOrAuto::Auto,
        easing: None,
        declarations: declarations
            .into_iter()
            .map(|(property_id, value)| {
                (
                    KeyframeProperty::Id(property_id),
                    RetainedStyleValueData::from_arc(value),
                )
            })
            .collect(),
    }
}

fn easing(text: &str) -> Easing {
    parse_easing_function(&ak::Utf16String::from_utf8(text))
        .expect("the easing function parses")
        .into_parts()
        .0
}

fn has_motion_path(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element.class_id() == NodeClassId::SVGAnimateMotionElement
        && (attribute_value(main_thread, element, ak::fly_string_raw!("path")).is_some()
            || element_state(element).is_some_and(|state| state.referenced_motion_path.borrow().is_some()))
}

/// The attribute that gives the size `property_id` of `target`, where that is an SVG length independent of CSS.
fn size_attribute(target: NodeRef, property_id: u16) -> Option<usize> {
    let class = target.class_id();
    let is_sized_by_attributes = matches!(class, NodeClassId::SVGUseElement | NodeClassId::SVGSymbolElement)
        || (class == NodeClassId::SVGSVGElement && owner_svg_element(target).is_some());
    match property_id {
        property_id::WIDTH if is_sized_by_attributes => Some(ak::fly_string_raw!("width")),
        property_id::HEIGHT if is_sized_by_attributes => Some(ak::fly_string_raw!("height")),
        _ => None,
    }
}

// https://www.w3.org/TR/smil-animation/#FromToByAndAdditive
fn is_additive(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    if element.class_id() == NodeClassId::SVGSetElement {
        return false;
    }
    let has = |name| attribute_value(main_thread, element, name).is_some();
    if !has_motion_path(main_thread, element)
        && !has(ak::fly_string_raw!("values"))
        && !has(ak::fly_string_raw!("from"))
    {
        return !has(ak::fly_string_raw!("to")) && has(ak::fly_string_raw!("by"));
    }
    attribute_is(main_thread, element, ak::fly_string_raw!("additive"), "sum")
}

/// Keeps `element` in the list of the animation elements of its document that reference their target, as long as it is
/// connected and does.
fn update_references_of_animation(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.is_connected() && animation_href(main_thread, element).is_some() {
        let document = ensure_document_state(main_thread, element.document());
        let mut references = document.referencing_animations.borrow_mut();
        if !references.contains(&element.pointer()) {
            references.push(element.pointer());
        }
    } else if let Some(Smil::Document(document)) = smil(element.document()) {
        document
            .referencing_animations
            .borrow_mut()
            .retain(|&pointer| pointer != element.pointer());
    }
}

fn update_animation(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let state = ensure_element_state(main_thread, element);
    update_references_of_animation(main_thread, element);
    let previous = state.animation.borrow_mut().take();
    if let Some((animation, time_container)) = previous {
        time_container.remove_animation(&animation);
        run_procedure(main_thread, &animation, |procedures| {
            procedures.cancel(Invalidate::Yes);
        });
        synchronize_animated_transform(&animation);
        animation.note_smil_holder(SmilHolder::AnimationElement, false);
    }

    if !element.is_connected() {
        return;
    }
    let Some(time_container) = time_container(element) else {
        return;
    };
    let Some(target) = target_element(main_thread, element) else {
        return;
    };
    let Some(property_id) = target_property(main_thread, element, target) else {
        return;
    };
    let mut transform = None;
    let mut keyframes = match element.class_id() {
        NodeClassId::SVGAnimateTransformElement => {
            if let Some((animation, frames)) = transform_keyframes(main_thread, element, target) {
                transform = Some(animation);
                frames
            } else {
                vec![keyframe(0.0, []), keyframe(1.0, [])]
            }
        }
        NodeClassId::SVGAnimateElement => animate_keyframes(main_thread, element, target, property_id),
        NodeClassId::SVGAnimateMotionElement => motion_keyframes(main_thread, element),
        NodeClassId::SVGSetElement => set_keyframes(main_thread, element, target, property_id),
        _ => Vec::new(),
    };
    if is_additive(main_thread, element) {
        for frame in &mut keyframes {
            frame.composite = CompositeOperationOrAuto::Add;
        }
    }
    if keyframes.is_empty() {
        return;
    }
    let Some(begin_time) = interval_begin_time(main_thread, element) else {
        return;
    };

    // NB: The animation's current time is kept equal to the time of the timeline of the SVG document fragment, so the
    //     interval begins after a delay of its begin time.
    // FIXME: Resolve the interval from the other timing attributes.
    // FIXME: A running animation requests a rendering update on every frame, even when its output cannot change, as
    //        with an indefinite one. This keeps the rendering loop running for as long as such an animation is active.
    let mut timing = SpecifiedEffectTiming {
        start_delay: begin_time,
        end_delay: 0.0,
        iteration_duration: SpecifiedIterationDuration {
            is_auto: false,
            milliseconds: simple_duration(main_thread, element),
        },
        iteration_start: 0.0,
        iteration_count: repeat_count(main_thread, element),
        fill_mode: fill_mode(main_thread, element),
        playback_direction: PlaybackDirection::Normal,
    };
    let mut timing_function = None;

    // NB: An end time or a repeat duration cuts the active duration short. With an indefinite simple duration, the
    //     animation holds the value at its start for the active duration that remains.
    let active_duration_limit = interval_end_time(main_thread, element)
        .map_or(f64::INFINITY, |end_time| end_time - begin_time)
        .min(repeat_duration(main_thread, element).unwrap_or(f64::INFINITY));
    if active_duration_limit.is_finite() {
        if timing.iteration_duration.milliseconds.is_infinite() {
            timing.iteration_duration.milliseconds = active_duration_limit;
            timing.iteration_count = 1.0;
            timing_function = parse_easing_function(&ak::Utf16String::from_utf8("linear(0, 0)"));
        } else {
            timing.iteration_count = timing
                .iteration_count
                .min(active_duration_limit / timing.iteration_duration.milliseconds);
        }
    }

    let effect = EffectHandle::new();
    {
        let mut record = effect.borrow_mut();
        record.set_specified_timing(timing);
        if let Some((easing, serialization)) = timing_function.map(|timing_function| timing_function.into_parts()) {
            record.set_timing_function(
                CompactEasing::of(easing),
                RetainedUtf16FlyString::from_utf16(&serialization.to_utf16()),
            );
        }
        record.normalize_specified_timing(None);
        let mut set = KeyframeSet::from_processed_keyframes(keyframes, None);
        let additive = match property_id {
            property_id::D => set.has_additive_keyframe(),
            property_id::STROKE_DASHARRAY => {
                set.has_additive_keyframe()
                    || (attribute_value(main_thread, element, ak::fly_string_raw!("by")).is_some()
                        && attribute_value(main_thread, element, ak::fly_string_raw!("to")).is_none()
                        && attribute_value(main_thread, element, ak::fly_string_raw!("values")).is_none())
            }
            _ => false,
        };
        // https://svgwg.org/specs/animations/#AccumulateAttribute
        // This attribute will be ignored if the animation function is specified with only the 'to' attribute.
        let accumulate = element.class_id() != NodeClassId::SVGSetElement
            && attribute_is(main_thread, element, ak::fly_string_raw!("accumulate"), "sum")
            && (has_motion_path(main_thread, element)
                || attribute_value(main_thread, element, ak::fly_string_raw!("values")).is_some()
                || attribute_value(main_thread, element, ak::fly_string_raw!("from")).is_some()
                || attribute_value(main_thread, element, ak::fly_string_raw!("to")).is_none());
        // NB: On use, symbol and a nested svg, width and height are SVG lengths independent of CSS. A to animation starts
        //     at the value below it in the effect stack, and a by animation adds to that value. Layout knows an animation
        //     of the size of a viewport by its base value.
        let is_viewport = target.class_id() != NodeClassId::SVGUseElement;
        let base_value = size_attribute(target, property_id)
            .filter(|_| is_viewport || set.has_additive_keyframe() || set.has_implicit_keyframe())
            .map(|name| {
                attribute_in_no_namespace(as_element(main_thread, target), name)
                    .and_then(|value| parse_for_target(main_thread, target, property_id, &code_units(value.units())))
                    .filter(|value| !matches!(**value, StyleValueData::Keyword { .. }))
                    .map(RetainedStyleValueData::from_arc)
                    .unwrap_or_else(|| {
                        RetainedStyleValueData::from_owned(if is_viewport {
                            StyleValueData::Percentage { value: 100.0 }
                        } else {
                            StyleValueData::Length {
                                value: 0.0,
                                unit: px_length_unit(),
                            }
                        })
                    })
            });
        set.set_smil_source(accumulate, additive, transform, base_value);
        record.set_keyframes(Some(Arc::new(set)));
    }
    set_effect_target_element(main_thread, &effect, Some(NonNull::from(target.cell()).cast()), true);
    let animation = AnimationHandle::new(AnimationKind::Smil {
        begin_time,
        animation_element: NonNull::from(element.cell()).cast(),
        holders: SmilHolder::AnimationElement as u8,
    });
    let timeline = default_document_timeline(host_document(element));
    run_procedure(main_thread, &animation, |procedures| {
        procedures.set_timeline(Some(timeline));
    });
    run_procedure(main_thread, &animation, |procedures| {
        procedures.set_the_associated_effect(Some(&effect), Invalidate::Yes);
    });
    *state.animation.borrow_mut() = Some((animation.clone(), time_container.clone()));
    time_container.add_animation(main_thread, animation);

    // NB: Time events are raised for intervals that begin from now on.
    if state.time_events_last_checked_time.get().is_none() {
        state
            .time_events_last_checked_time
            .set(Some(current_presentation_time(element)));
    }
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getStartTime
pub fn start_time(cx: impl OnMainThread, element: &NodeCell) -> Option<f32> {
    let (main_thread, element) = bindings_main_thread_and_node(cx, element);
    let main_thread = &main_thread;
    // Returns the begin time, in seconds, for this animation element's current interval, if it exists, regardless of
    // whether the interval has begun yet. If there is no current interval, then a DOMException with code
    // INVALID_STATE_ERR is thrown.
    if !element.is_connected() || time_container(element).is_none() {
        return None;
    }
    interval_begin_time(main_thread, element).map(|begin_time| (begin_time / 1000.0) as f32)
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getCurrentTime
pub fn current_time(cx: impl OnMainThread, element: &NodeCell) -> f32 {
    let element = node(cx, element);
    // Returns the current time in seconds relative to time zero for the given time container.
    // NB: Like SVGSVGElement.getCurrentTime(), return 0 until the timeline has begun, and for an animation element
    //     outside of an SVG document fragment.
    if !element.is_connected() {
        return 0.0;
    }
    seconds_since_begin(element)
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getSimpleDuration
pub fn simple_duration_in_seconds(cx: impl OnMainThread, element: &NodeCell) -> Option<f32> {
    let (main_thread, element) = bindings_main_thread_and_node(cx, element);
    let main_thread = &main_thread;
    // Returns the number of seconds for the simple duration for this animation. If the simple duration is undefined
    // (e.g., the end time is indefinite), then an exception is raised.
    // NB: The exception is a DOMException with code NOT_SUPPORTED_ERR.
    let duration = simple_duration(main_thread, element);
    (!duration.is_infinite()).then_some((duration / 1000.0) as f32)
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__beginElementAt
pub fn begin_element_at(cx: impl OnMainThread, element: &NodeCell, offset: f32) {
    let (mut main_thread, element) = bindings_main_thread_and_node(cx, element);
    let main_thread = &mut main_thread;
    // NB: An animation element outside of an SVG document fragment has no timeline to create an instance time on.
    if !element.is_connected() || time_container(element).is_none() {
        return;
    }

    // Creates a begin instance time for the current time plus the specified offset. The new instance time is added to
    // the begin instance times list.
    // The instance time associated with a beginElementAt() or endElementAt() call is the current presentation time at
    // the time of the DOM method call, plus or minus the specified offset.
    let current_time = current_presentation_time(element);
    let instance_time = current_time + f64::from(offset) * 1000.0;

    // Note that beginElement() is subject to the ‘restart’ attribute in the same manner that event-based begin timing
    // is.
    match restart(main_thread, element) {
        // The animation can be restarted at any time.
        Restart::Always => {}
        // The animation can only be restarted when it is not active (i.e. after the active end). Attempts to restart
        // the animation during its active duration are ignored.
        Restart::WhenNotActive if is_active_at(main_thread, element, current_time) => return,
        Restart::WhenNotActive => {}
        // The element cannot be restarted for the remainder of the current simple duration of the parent time
        // container.
        Restart::Never => {
            if interval_begin_time(main_thread, element).is_some_and(|begin_time| begin_time <= current_time) {
                return;
            }
        }
    }

    // NB: An instance time that is still to come does not replace the begin of a current interval that begins
    //     before it, and that has not ended.
    // FIXME: Begin a new interval at such an instance time once it is reached.
    if instance_time > current_time
        && interval_begin_time(main_thread, element).is_some_and(|begin_time| {
            begin_time <= instance_time
                && (current_time < begin_time || is_active_at(main_thread, element, current_time))
        })
    {
        return;
    }

    // NB: The new interval ends only at an end instance time after its begin, so that one created at the same time
    //     by an earlier endElement() call does not end it at once.
    let state = ensure_element_state(main_thread, element);
    state.begin_instance_time_from_dom.set(Some(instance_time));
    if state
        .end_instance_time_from_dom
        .get()
        .is_some_and(|end_time| end_time <= instance_time)
    {
        state.end_instance_time_from_dom.set(None);
    }
    update_animation(main_thread, element);
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__endElementAt
pub fn end_element_at(cx: impl OnMainThread, element: &NodeCell, offset: f32) {
    let (mut main_thread, element) = bindings_main_thread_and_node(cx, element);
    let main_thread = &mut main_thread;
    // NB: An animation element outside of an SVG document fragment has no timeline to create an instance time on.
    if !element.is_connected() || time_container(element).is_none() {
        return;
    }

    // Creates a end instance time for the current time plus the specified offset. The new instance time is added to
    // the end instance times list.
    // The instance time associated with a beginElementAt() or endElementAt() call is the current presentation time at
    // the time of the DOM method call, plus or minus the specified offset.
    let end_time = current_presentation_time(element) + f64::from(offset) * 1000.0;
    ensure_element_state(main_thread, element)
        .end_instance_time_from_dom
        .set(Some(end_time));
    update_animation(main_thread, element);
}

/// Calls `queue` with the type and the detail of each time event of the animation element `animation_element`, whose
/// animation the animation frame moved.
/// https://svgwg.org/specs/animations/#InterfaceTimeEvent
///
/// # Safety
///
/// The call must be made from an FFI entry point on the main thread, and the element must be live.
pub(crate) unsafe fn queue_time_events_if_necessary(
    animation_element: NonNull<c_void>,
    mut queue: impl FnMut(&AnimationHandle, TimeEventType, i32),
) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { main_thread_and_node(animation_element.cast().as_ref()) };
    let main_thread = &main_thread;
    // FIXME: Raise time events for an animation element without a target or animated property too.
    let Some(state) = element_state(element) else {
        return;
    };
    // NB: The events go with the element's current animation, which a restart replaced the visited one with.
    let Some(animation) = state
        .animation
        .borrow()
        .as_ref()
        .map(|(animation, _)| animation.clone())
    else {
        return;
    };
    synchronize_animated_transform(&animation);
    let mut queue = |time_event_type, detail| queue(&animation, time_event_type, detail);
    let Some(time_container) =
        time_container(element).filter(|time_container| element.is_connected() && time_container.has_begun.get())
    else {
        return;
    };

    let current_time = time_container.current_time_in_milliseconds(element);
    let last_checked_time = state.time_events_last_checked_time.replace(Some(current_time));
    let begin_time = interval_begin_time(main_thread, element);
    let is_active = is_active_at(main_thread, element, current_time);
    let simple_duration = simple_duration(main_thread, element);

    // endEvent
    //     This event is raised at the active end of the element. Note that this event is not raised at the simple end
    //     of each repeat.
    //     Note that if an element is restarted while it is currently playing, the element will raise an end event and
    //     another begin event, as the element restarts.
    if state.time_events_reported_active.get() && (!is_active || begin_time != state.time_events_begin_time.get()) {
        state.time_events_reported_active.set(false);
        queue(TimeEventType::End, 0);
    }

    // beginEvent
    //     This event is raised when the element local timeline begins to play. It will be raised each time the element
    //     begins the active duration (i.e. when it restarts, but not when it repeats).
    let iteration = |begin_time: f64| ((current_time - begin_time) / simple_duration).floor();
    if is_active && !state.time_events_reported_active.get() {
        state.time_events_reported_active.set(true);
        state.time_events_begin_time.set(begin_time);
        state.time_events_iteration.set(if simple_duration.is_infinite() {
            0.0
        } else {
            iteration(begin_time.unwrap_or_default())
        });
        queue(TimeEventType::Begin, 0);
        return;
    }

    // NB: An interval that began and ended since the time events were last checked raises both events.
    if !is_active
        && begin_time != state.time_events_begin_time.get()
        && let (Some(begin), Some(last_checked_time)) = (begin_time, last_checked_time)
        && begin >= last_checked_time
        && begin <= current_time
    {
        state.time_events_begin_time.set(begin_time);
        queue(TimeEventType::Begin, 0);
        queue(TimeEventType::End, 0);
        return;
    }

    // repeatEvent
    //     This event is raised when an element local timeline repeats. It will be raised each time the element
    //     repeats, after the first iteration. The event provides a numerical indication of which repeat iteration is
    //     beginning. The value is a 0-based integer, but the repeat event is not raised for the first iteration and
    //     so the observed values of the detail attribute will be >= 1.
    if is_active && !simple_duration.is_infinite() {
        let iteration = iteration(begin_time.unwrap_or_default());
        if iteration > state.time_events_iteration.replace(iteration) {
            queue(TimeEventType::Repeat, iteration.min(f64::from(i32::MAX)) as i32);
        }
    }
}

// https://svgwg.org/specs/animations/#SetElementToAttribute
fn set_keyframes(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: NodeRef,
    property_id: u16,
) -> Vec<ProcessedKeyframe> {
    // Specifies the value for the attribute during the duration of the ‘set’ element. The argument value must match the
    // attribute type.
    let Some(value) = attribute_value(main_thread, element, ak::fly_string_raw!("to"))
        .and_then(|to| parse_for_target(main_thread, target, property_id, &code_units(to)))
    else {
        return Vec::new();
    };

    // NB: The value holds for the entire duration, so the effect starts and ends on it.
    vec![
        keyframe(0.0, [(property_id, value.clone())]),
        keyframe(1.0, [(property_id, value)]),
    ]
}

fn parse_for_target(
    main_thread: &MainThread<'_>,
    target: NodeRef,
    property_id: u16,
    value: &[u16],
) -> Option<StyleValueArc> {
    let quirks = in_quirks_mode(as_element(main_thread, target));
    parse_presentation_attribute(quirks, property_id, value)
}

pub(super) fn matrix_value(matrix: libgfx_rust::AffineTransform) -> StyleValueArc {
    let parameters = matrix.values.map(|value| StyleValueData::Number {
        value: f64::from(value),
    });
    StyleValueArc::new(StyleValueData::ValueList {
        separator: 0,
        collapsible: false,
        values: RetainedStyleValueDataList::from_retained_values(vec![RetainedStyleValueData::from_arc(
            transformation(property_id::TRANSFORM, transform_function::MATRIX, parameters),
        )]),
    })
}

fn transformation(
    property: u16,
    transform_function: u8,
    values: impl IntoIterator<Item = StyleValueData>,
) -> StyleValueArc {
    StyleValueArc::new(StyleValueData::Transformation(StyleValueBox::new(
        TransformationPayload {
            property,
            transform_function,
            values: RetainedStyleValueDataList::from_retained_values(
                values.into_iter().map(RetainedStyleValueData::from_owned).collect(),
            ),
            matrix_values: RetainedStyleValueDataList::from_retained_values(Vec::new()),
        },
    )))
}

#[derive(Clone, Copy, PartialEq)]
enum CalcMode {
    Discrete,
    Linear,
    Paced,
    Spline,
}

// https://svgwg.org/specs/animations/#CalcModeAttribute
fn calc_mode(main_thread: &MainThread<'_>, element: NodeRef) -> CalcMode {
    // The default mode is 'linear', however if the attribute does not support linear interpolation (e.g. for strings),
    // the ‘calcMode’ attribute is ignored and discrete interpolation is used.
    // The default calculation mode (‘calcMode’) for ‘animateMotion’ is "paced".
    // NB: SMIL Animation ignores a value with any error in its syntax, which leaves the default mode.
    let default_mode = if element.class_id() == NodeClassId::SVGAnimateMotionElement {
        CalcMode::Paced
    } else {
        CalcMode::Linear
    };
    let Some(calc_mode) = attribute_value(main_thread, element, ak::fly_string_raw!("calcMode")) else {
        return default_mode;
    };
    [
        ("discrete", CalcMode::Discrete),
        ("linear", CalcMode::Linear),
        ("paced", CalcMode::Paced),
        ("spline", CalcMode::Spline),
    ]
    .into_iter()
    .find_map(|(name, mode)| units_equal_ascii(calc_mode, name).then_some(mode))
    .unwrap_or(default_mode)
}

// NB: The values, keyTimes and keySplines attributes are lists separated by semicolons, which may end in one.
fn split_semicolon_separated_list(list: &[u16]) -> Vec<&[u16]> {
    // Let values be a list of strings formed by splitting attribute at each U+003B SEMICOLON character.
    // Strip any leading and trailing white space characters from each value of values.
    let mut items: Vec<&[u16]> = list
        .split(|&unit| unit == u16::from(b';'))
        .map(strip_leading_and_trailing_ascii_whitespace)
        .collect();

    // Remove the final value in values if it is the empty string.
    if items.last().is_some_and(|item| item.is_empty()) {
        items.pop();
    }
    items
}

// https://svgwg.org/specs/animations/#KeyTimesAttribute
fn parse_key_times(attribute: &[u16], value_count: usize, calc_mode: CalcMode) -> Option<Vec<f64>> {
    // For animations specified with a ‘values’ list, the ‘keyTimes’ attribute if specified must have exactly as many
    // values as there are in the ‘values’ attribute. For from/to/by animations, the ‘keyTimes’ attribute if specified
    // must have two values.
    let items = split_semicolon_separated_list(attribute);
    if items.len() != value_count {
        return None;
    }

    let mut key_times: Vec<f64> = Vec::with_capacity(items.len());
    for item in items {
        // Each time value in the ‘keyTimes’ list is specified as a floating point value between 0 and 1 (inclusive),
        // representing a proportional offset into the simple duration of the animation element.
        let key_time = f64::from(
            parse_svg_number(Utf16StringUnits::Utf16(item)).filter(|key_time| (0.0..=1.0).contains(key_time))?,
        );

        // Each successive time value must be greater than or equal to the preceding time value.
        if key_times.last().is_some_and(|&last| key_time < last) {
            return None;
        }
        key_times.push(key_time);
    }

    // For linear and spline animation, the first time value in the list must be 0, and the last time value in the
    // list must be 1.
    // For discrete animation, the first time value in the list must be 0.
    if key_times.first() != Some(&0.0) || (calc_mode != CalcMode::Discrete && key_times.last() != Some(&1.0)) {
        return None;
    }
    Some(key_times)
}

// https://svgwg.org/specs/animations/#KeySplinesAttribute
fn parse_key_splines(attribute: &[u16], interval_count: usize) -> Option<Vec<Easing>> {
    // Thus, there must be one fewer sets of control points than there are ‘keyTimes’.
    let mut parser = Parser::new(Input::Utf16(attribute));
    parser.parse_whitespace();
    let mut splines = Vec::with_capacity(interval_count);
    for interval in 0..interval_count {
        // Each control point description is a set of four values: x1 y1 x2 y2, describing the Bézier control points
        // for one time segment.
        let mut control_points = [0.0; 4];
        for (index, coordinate) in control_points.iter_mut().enumerate() {
            if index != 0 {
                if !parser.matches_comma_whitespace() {
                    return None;
                }
                parser.parse_optional_comma_whitespace();
            }
            // The values must all be in the range 0 to 1.
            *coordinate = parser.parse_number().ok().filter(|value| (0.0..=1.0).contains(value))?;
        }

        parser.parse_whitespace();
        if parser.consume_specific(b";") {
            parser.parse_whitespace();
        } else if interval + 1 != interval_count {
            return None;
        }

        // NB: The keyTimes values are the anchor points of a segment, so its control points describe a
        //     cubic-bezier() easing function across it.
        let [x1, y1, x2, y2] = control_points;
        splines.push(easing(&format!("cubic-bezier({x1}, {y1}, {x2}, {y2})")));
    }
    parser.done().then_some(splines)
}

fn transform_attribute_name(target: NodeRef) -> (&'static str, usize) {
    match target.class_id() {
        NodeClassId::SVGPatternElement => ("patternTransform", ak::fly_string_raw!("patternTransform")),
        NodeClassId::SVGLinearGradientElement | NodeClassId::SVGRadialGradientElement => {
            ("gradientTransform", ak::fly_string_raw!("gradientTransform"))
        }
        _ => ("transform", ak::fly_string_raw!("transform")),
    }
}

pub(crate) fn animation_base_value_changed(
    main_thread: &mut MayRunScript<'_>,
    target: NodeRef,
    name: Utf16StringUnits<'_>,
) {
    let Some(animations) = target.element_animations() else {
        return;
    };
    let is_size = (units_equal_ascii(name, "width") || units_equal_ascii(name, "height"))
        && size_attribute(target, property_id::WIDTH).is_some();
    if !is_size && !units_equal_ascii(name, transform_attribute_name(target).0) {
        return;
    }
    with_rooted_nodes(main_thread, |main_thread, elements| {
        for animation in animations.associated() {
            let record = animation.borrow();
            let AnimationKind::Smil { animation_element, .. } = record.kind() else {
                continue;
            };
            // SAFETY: The SMIL animation keeps its animation element alive on the main thread.
            let element = unsafe { NodeRef::from_cell_unchecked(animation_element.cast()) };
            let uses_base_value = record.effect().is_some_and(|effect| {
                let effect = effect.borrow();
                let Some(set) = effect.keyframes() else { return false };
                if is_size {
                    set.smil_base_value().is_some()
                        && attribute_value(main_thread, element, ak::fly_string_raw!("attributeName"))
                            .is_some_and(|attribute| crate::dom::strings::units_equal(attribute, name))
                } else {
                    set.smil_transform().is_some_and(|transform| transform.to_only)
                }
            });
            if uses_base_value {
                elements.push(element);
            }
        }
        for index in 0..elements.len() {
            update_animation(main_thread, elements.get(index));
        }
    });
}

fn synchronize_animated_transform(animation: &AnimationHandle) {
    let target = {
        let record = animation.borrow();
        let Some(effect) = record.effect() else { return };
        let effect = effect.borrow();
        if !effect.keyframes().is_some_and(|set| set.smil_transform().is_some()) {
            return;
        }
        let Some(target) = effect.target_element() else { return };
        // SAFETY: The SMIL animation keeps its target alive on the main thread.
        unsafe { NodeRef::from_cell_unchecked(target.cast()) }
    };
    super::reflected_objects::attribute_changed(
        target,
        Utf16StringUnits::Ascii(transform_attribute_name(target).0.as_bytes()),
    );
}

pub(crate) struct TransformAnimation {
    values: Box<[Transform]>,
    to_only: bool,
}

impl TransformAnimation {
    pub(crate) fn heap_size(&self) -> usize {
        size_of_val(&*self.values)
    }

    pub(crate) fn sample(
        &self,
        set: &KeyframeSet,
        key: f64,
        iteration: f64,
        underlying: Option<Transform>,
    ) -> Transform {
        let frames = set.keyframes();
        let (start, end) = crate::css::animation::keyframe_interval(frames.len(), key, |i| frames[i].key);
        let mut progress = if start == end {
            0.0
        } else {
            (key - frames[start].key as f64) / (frames[end].key - frames[start].key) as f64
        };
        if let crate::animations::keyframes::KeyframeEasing::Easing(easing) = &frames[start].easing {
            progress = easing.evaluate_at(progress, false);
        }
        let mut value = self.values[start];
        if self.to_only
            && start == 0
            && let Some(base) = underlying
        {
            value.values = if value.kind == base.kind { base.values } else { [0.0; 6] };
        }
        let last = self.values.last().unwrap();
        for (i, component) in value.values.iter_mut().enumerate() {
            let from = f64::from(*component);
            let to = f64::from(self.values[end].values[i]);
            let mut result = from + (to - from) * progress;
            // https://svgwg.org/specs/animations/#AnimateTransformElement
            // When a transform animation has accumulate='sum', the accumulation that occurs for each completed
            // repetition of the animation is computed on the values specified in the 'animateTransform' element's
            // animation value attributes (i.e., 'values', 'from', 'to' and 'by') and not on the transformation
            // matrix that these values represent.
            if set.smil_accumulate() {
                result += iteration * f64::from(last.values[i]);
            }
            *component = result as f32;
        }
        value
    }
}

impl Transform {
    pub(crate) fn style_value(self) -> StyleValueArc {
        matrix_value(transform_matrix([self]))
    }
}

// https://svgwg.org/specs/animations/#complexDistances
fn paced_offsets(values: &[Transform]) -> Option<Vec<f64>> {
    paced_offsets_from_distances(values.windows(2).map(|pair| {
        let difference = |i: usize| f64::from(pair[1].values[i]) - f64::from(pair[0].values[i]);
        match pair[0].kind {
            TRANSFORM_TRANSLATE | TRANSFORM_SCALE => ak::math::hypot(difference(0), difference(1)),
            _ => difference(0).abs(),
        }
    }))
}

/// The offsets of values that are the given distances apart, for a change at an even pace.
fn paced_offsets_from_distances(distances_between_values: impl Iterator<Item = f64>) -> Option<Vec<f64>> {
    let mut distances = vec![0.0];
    let mut total = 0.0;
    for distance in distances_between_values {
        total += distance;
        distances.push(total);
    }
    if total == 0.0 {
        return None;
    }
    for distance in &mut distances {
        *distance /= total;
    }
    Some(distances)
}

// https://svgwg.org/specs/animations/#AnimateTransformElement
fn transform_keyframes(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: NodeRef,
) -> Option<(TransformAnimation, Vec<ProcessedKeyframe>)> {
    let get = |name| attribute_value(main_thread, element, name);
    let kind = match get(ak::fly_string_raw!("type")) {
        None => TRANSFORM_TRANSLATE,
        Some(name) => {
            [
                ("translate", TRANSFORM_TRANSLATE),
                ("scale", TRANSFORM_SCALE),
                ("rotate", TRANSFORM_ROTATE),
                ("skewX", TRANSFORM_SKEW_X),
                ("skewY", TRANSFORM_SKEW_Y),
            ]
            .into_iter()
            .find(|(keyword, _)| units_equal_ascii(name, keyword))?
            .1
        }
    };

    let mut to_only = false;
    let mut values: Vec<Transform> = if let Some(list) = get(ak::fly_string_raw!("values")) {
        split_semicolon_separated_list(&code_units(list))
            .into_iter()
            .map(|item| animation_transform(kind, item))
            .collect::<Option<_>>()?
    } else {
        let zero = Transform { kind, values: [0.0; 6] };
        let from = match get(ak::fly_string_raw!("from")) {
            Some(from) => animation_transform(kind, &code_units(from))?,
            None if get(ak::fly_string_raw!("to")).is_some() => {
                to_only = true;
                let (_, name) = transform_attribute_name(target);
                let base = attribute_value(main_thread, target, name).and_then(parse_svg_transform);
                match base.as_ref().and_then(|list| list.first()) {
                    Some(&(base_kind, values)) if base_kind == kind => Transform { kind, values },
                    _ => zero,
                }
            }
            None => zero,
        };
        let to = if let Some(to) = get(ak::fly_string_raw!("to")) {
            animation_transform(kind, &code_units(to))?
        } else {
            let mut to = animation_transform(kind, &code_units(get(ak::fly_string_raw!("by"))?))?;
            for (value, start) in to.values.iter_mut().zip(from.values) {
                *value += start;
            }
            to
        };
        vec![from, to]
    };

    let offsets = (calc_mode(main_thread, element) == CalcMode::Paced)
        .then(|| paced_offsets(&values))
        .flatten();
    let declarations = values
        .iter()
        .map(|&value| Some(matrix_value(transform_matrix([value]))))
        .collect();
    let frames = value_keyframes(main_thread, element, property_id::TRANSFORM, declarations, offsets);
    if frames.is_empty() {
        return None;
    }
    values.resize(frames.len(), *values.last()?);
    Some((
        TransformAnimation {
            values: values.into_boxed_slice(),
            to_only,
        },
        frames,
    ))
}

pub fn sample_transform_list(
    cx: impl OnMainThread,
    target: &NodeCell,
    base: Utf16StringUnits<'_>,
) -> Vec<(u8, [f32; 6])> {
    animated_transforms(node(cx, target), Some(base))
        .or_else(|| parse_svg_transform(base))
        .unwrap_or_default()
}

pub(crate) fn animated_transforms(target: NodeRef, base: Option<Utf16StringUnits<'_>>) -> Option<Vec<(u8, [f32; 6])>> {
    use crate::animations::composite_order::composite_order;
    use crate::animations::effect::resolve_effect_timing;
    use crate::animations::ffi::element_tree_order;
    use crate::animations::keyframes::scaled_offset;
    use crate::animations::timing;

    let mut animations: Vec<_> = target
        .element_animations()?
        .associated()
        .iter()
        .filter(|animation| matches!(animation.borrow().kind(), AnimationKind::Smil { .. }))
        .cloned()
        .collect();
    let mut order = element_tree_order();
    animations.sort_by(|a, b| composite_order(&a.borrow(), &b.borrow(), &mut order));
    let mut result = None;
    for animation in animations {
        let record = animation.borrow();
        let Some(effect) = record.effect() else { continue };
        let borrowed = effect.borrow();
        let Some(set) = borrowed.keyframes() else { continue };
        let Some(transform) = set.smil_transform() else {
            continue;
        };
        let time = timing::current_time_at(
            record.playback(),
            record.timeline().and_then(|timeline| timeline.current_time()),
        );
        let sample = resolve_effect_timing(
            effect,
            time,
            borrowed.specified_timing().fill_mode,
            Some(&animation),
            true,
        );
        let Some(progress) = sample.transformed_progress else {
            continue;
        };
        let list = result.get_or_insert_with(|| base.and_then(parse_svg_transform).unwrap_or_default());
        let underlying = list.first().map(|&(kind, values)| Transform { kind, values });
        let value = transform.sample(
            set,
            scaled_offset(progress),
            sample.current_iteration.unwrap_or(0.0),
            underlying,
        );
        if !set.has_additive_keyframe() {
            list.clear();
        }
        list.push((value.kind, value.values));
    }
    result
}

fn add_by_value(property_id: u16, from: Option<&StyleValueArc>, by: StyleValueArc) -> Option<StyleValueArc> {
    let Some(from) = from else {
        // https://www.w3.org/TR/smil-animation/#FromToByAndAdditive
        // This may only be used with attributes that support addition.
        return match *by {
            StyleValueData::Keyword { keyword } if !crate::css::style_compute::keyword_is_color(keyword) => None,
            StyleValueData::Display { .. } | StyleValueData::Url(_) => None,
            StyleValueData::ValueList { .. } if matches!(property_id, property_id::FILL | property_id::STROKE) => None,
            _ => Some(by),
        };
    };
    crate::css::animation::add_animation_values(from, &by)
}

// https://svgwg.org/specs/animations/#AnimateElement
fn animate_keyframes(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: NodeRef,
    property_id: u16,
) -> Vec<ProcessedKeyframe> {
    let parse = |value: &[u16]| parse_for_target(main_thread, target, property_id, value);

    // NB: A missing value stands for the underlying value of the attribute or property, which the keyframe effect
    //     takes as its missing start keyframe.
    // If a list of ‘values’ is specified, any ‘from’, ‘to’ and ‘by’ attribute values are ignored.
    let values: Vec<Option<StyleValueArc>> =
        if let Some(values) = attribute_value(main_thread, element, ak::fly_string_raw!("values")) {
            // Parse each value in values using the rules for parsing the attribute identified by the ‘href’, and
            // ‘attributeName’ attributes.
            // NB: If any values are not legal, the document fragment is in error, so the animation does not apply.
            let values = code_units(values);
            let Some(values) = split_semicolon_separated_list(&values)
                .into_iter()
                .map(|item| parse(item).map(Some))
                .collect()
            else {
                return Vec::new();
            };
            values
        } else {
            // NB: Without a from value, this is a to animation, which animates from the underlying value.
            let from_value = match attribute_value(main_thread, element, ak::fly_string_raw!("from")) {
                Some(from) => match parse(&code_units(from)) {
                    Some(from_value) => Some(from_value),
                    None => return Vec::new(),
                },
                None => None,
            };
            let to_value = if let Some(to) = attribute_value(main_thread, element, ak::fly_string_raw!("to")) {
                parse(&code_units(to))
            } else {
                let Some(by) = attribute_value(main_thread, element, ak::fly_string_raw!("by"))
                    .and_then(|by| parse(&code_units(by)))
                else {
                    return Vec::new();
                };
                if property_id == property_id::STROKE_DASHARRAY
                    && let Some(from) = &from_value
                    && crate::css::animation::dash_array_lengths_differ(from, &by)
                {
                    Some(by)
                } else {
                    add_by_value(property_id, from_value.as_ref(), by)
                }
            };
            vec![from_value, to_value]
        };
    value_keyframes(main_thread, element, property_id, values, None)
}

fn value_keyframes(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    property_id: u16,
    values: Vec<Option<StyleValueArc>>,
    paced_offsets: Option<Vec<f64>>,
) -> Vec<ProcessedKeyframe> {
    let Some(Some(last_value)) = values.last().cloned() else {
        return Vec::new();
    };

    let calc_mode = calc_mode(main_thread, element);

    // If the interpolation mode is 'paced', the ‘keyTimes’ attribute is ignored.
    // If the simple duration is indefinite, any ‘keyTimes’ specification will be ignored.
    // FIXME: Compute paced offsets for the other attribute types that define a distance.
    let mut key_times = paced_offsets;
    if let Some(key_times_attribute) = attribute_value(main_thread, element, ak::fly_string_raw!("keyTimes"))
        && calc_mode != CalcMode::Paced
        && !simple_duration(main_thread, element).is_infinite()
    {
        // If there are any errors in the ‘keyTimes’ specification (bad values, too many or too few values), the
        // document fragment is in error (see error processing).
        key_times = parse_key_times(&code_units(key_times_attribute), values.len(), calc_mode);
        if key_times.is_none() {
            return Vec::new();
        }
    }

    // spline
    //     Interpolates from one value in the ‘values’ list to the next according to a time function defined by a cubic
    //     Bézier spline. The points of the spline are defined in the ‘keyTimes’ attribute, and the control points for
    //     each interval are defined in the ‘keySplines’ attribute.
    let mut key_splines = None;
    if calc_mode == CalcMode::Spline {
        // If there are any errors in the ‘keySplines’ specification (bad values, too many or too few values), the
        // document fragment is in error (see error processing).
        // NB: A missing keySplines attribute is an error too, since there must be one set of control points for each
        //     interval.
        key_splines = attribute_value(main_thread, element, ak::fly_string_raw!("keySplines"))
            .and_then(|key_splines| parse_key_splines(&code_units(key_splines), values.len() - 1));
        // INTEROP: Chromium and WebKit require at least one spline even for a single value.
        if key_splines.as_ref().is_none_or(Vec::is_empty) {
            return Vec::new();
        }
    }

    // NB: A single value holds for the entire duration, as with a set element.
    if values.len() == 1 {
        return vec![
            keyframe(0.0, [(property_id, last_value.clone())]),
            keyframe(1.0, [(property_id, last_value)]),
        ];
    }

    // discrete
    //     This specifies that the animation function will jump from one value to the next without any interpolation.
    // NB: Without keyTimes, the values of a discrete animation divide the simple duration evenly, each holding for its
    //     part of it. Each keyframe steps to the next one only at its end, and a closing keyframe holds the last value
    //     until the end of the simple duration.
    let offset_of_value = |index: usize| match &key_times {
        Some(key_times) => key_times[index],
        None if calc_mode == CalcMode::Discrete => index as f64 / values.len() as f64,
        None => index as f64 / (values.len() - 1) as f64,
    };

    let mut keyframes: Vec<ProcessedKeyframe> = Vec::with_capacity(values.len() + 1);
    for (index, value) in values.iter().enumerate() {
        let declarations = value.iter().map(|value| (property_id, value.clone()));
        let mut value_keyframe = keyframe(offset_of_value(index), declarations);
        value_keyframe.easing = Some(match &key_splines {
            _ if calc_mode == CalcMode::Discrete => easing("step-end"),
            Some(key_splines) if index < key_splines.len() => key_splines[index].clone(),
            _ => Easing::default(),
        });
        keyframes.push(value_keyframe);
    }
    if calc_mode == CalcMode::Discrete && keyframes.last().is_some_and(|last| last.key != key_of_offset(1.0)) {
        keyframes.push(keyframe(1.0, [(property_id, last_value)]));
    }
    keyframes
}

// https://svgwg.org/specs/animations/#AnimateMotionElement
fn parse_coordinate_pair_as_translation(coordinate_pair: Utf16StringUnits<'_>) -> Option<StyleValueArc> {
    // Each coordinate represents a <length>.
    fn coordinate(parser: &mut Parser<'_>) -> Option<StyleValueData> {
        let value = parser.parse_number_as_f64().ok()?;
        if parser.consume_specific(b"%") {
            return Some(StyleValueData::Percentage { value });
        }
        let mut suffix = SmallVec::<[u8; 8]>::new();
        while let Some(letter) = parser.current_ascii().filter(u8::is_ascii_alphabetic) {
            suffix.push(letter);
            parser.consume();
        }
        let unit = if suffix.is_empty() {
            px_length_unit()
        } else {
            LENGTH_UNIT_NAMES
                .iter()
                .position(|name| name.as_bytes().eq_ignore_ascii_case(&suffix))? as u8
        };
        Some(StyleValueData::Length { value, unit })
    }

    let mut parser = Parser::new(units_input(coordinate_pair));
    parser.parse_whitespace();
    // For ‘animateMotion’, the specified values for ‘from’, ‘by’, ‘to’ and ‘values’ consists of x, y coordinate pairs,
    // with a single comma and/or white space separating the x coordinate from the y coordinate.
    let x = coordinate(&mut parser)?;
    if !parser.matches_comma_whitespace() {
        return None;
    }
    parser.parse_optional_comma_whitespace();
    let y = coordinate(&mut parser)?;
    parser.parse_whitespace();
    parser
        .done()
        .then(|| transformation(property_id::TRANSLATE, transform_function::TRANSLATE, [x, y]))
}

fn translation(x: f32, y: f32) -> StyleValueArc {
    let px = |value: f32| StyleValueData::Length {
        unit: px_length_unit(),
        value: f64::from(value),
    };
    transformation(property_id::TRANSLATE, transform_function::TRANSLATE, [px(x), px(y)])
}

fn translation_in_pixels(translation: &StyleValueArc) -> Option<(f32, f32)> {
    let StyleValueData::Transformation(translation) = &**translation else {
        return None;
    };
    let pixels = |value: &RetainedStyleValueData| match *value.data() {
        StyleValueData::Length { unit, value } => {
            let ratio = LENGTH_UNIT_CANONICAL_PX_RATIOS[usize::from(unit)];
            ratio.is_finite().then_some((ratio * value) as f32)
        }
        _ => None,
    };
    let [x, y] = translation.values.as_slice() else {
        return None;
    };
    Some((pixels(x)?, pixels(y)?))
}

#[derive(Clone, Copy, Default)]
struct MotionRotation {
    follows_direction: bool,
    degrees: f64,
}

impl MotionRotation {
    fn is_none(self) -> bool {
        !self.follows_direction && self.degrees == 0.0
    }
}

// Rotations along the motion path, each within half a turn of the previous one so that the target turns the short way
// between them.
struct MotionRotations {
    rotation: MotionRotation,
    previous_degrees: Option<f64>,
}

impl MotionRotations {
    fn rotation_for(&mut self, (x, y): (f32, f32)) -> StyleValueArc {
        let mut degrees = self.rotation.degrees;
        if self.rotation.follows_direction {
            degrees += ak::math::atan2(f64::from(y), f64::from(x)).to_degrees();
        }
        if let Some(previous_degrees) = self.previous_degrees {
            degrees -= 360.0 * ((degrees - previous_degrees) / 360.0).round();
        }
        self.previous_degrees = Some(degrees);
        let angle = StyleValueData::Angle {
            unit: ANGLE_UNIT_NAMES
                .iter()
                .position(|&unit| unit == "deg")
                .expect("deg is an angle unit") as u8,
            value: degrees,
        };
        transformation(property_id::ROTATE, transform_function::ROTATE, [angle])
    }
}

// https://svgwg.org/specs/animations/#RotateAttribute
fn motion_rotation(main_thread: &MainThread<'_>, element: NodeRef) -> MotionRotation {
    // The ‘rotate’ attribute post-multiplies a supplemental transformation matrix onto the CTM of the target element to
    // apply a rotation transformation about the origin of the current user coordinate system. The rotation
    // transformation is applied after the supplemental translation transformation that is computed due to the ‘path’
    // attribute.
    // AD-HOC: Animate the rotate property for this, which applies after the translate property. Unlike the supplemental
    //         transformation matrix, it rotates about the transform origin of the target, which is the origin of its
    //         user coordinate system unless the transform-origin property says otherwise, and it replaces any rotate
    //         property of the target.
    let Some(rotate) = attribute_value(main_thread, element, ak::fly_string_raw!("rotate")) else {
        return MotionRotation::default();
    };

    // auto
    //     Indicates that the object is rotated over time by the angle of the direction (i.e., directional tangent
    //     vector) of the motion path.
    if units_equal_ascii(rotate, "auto") {
        return MotionRotation {
            follows_direction: true,
            degrees: 0.0,
        };
    }

    // auto-reverse
    //     Indicates that the object is rotated over time by the angle of the direction (i.e., directional tangent
    //     vector) of the motion path plus 180 degrees.
    if units_equal_ascii(rotate, "auto-reverse") {
        return MotionRotation {
            follows_direction: true,
            degrees: 180.0,
        };
    }

    // <number>
    //     Indicates that the target element has a constant rotation transformation applied to it, where the rotation
    //     angle is the specified number of degrees.
    if let Some((degrees, false)) = parse_svg_number_percentage(rotate)
        && degrees.is_finite()
    {
        return MotionRotation {
            follows_direction: false,
            degrees: f64::from(degrees),
        };
    }

    // NB: SMIL Animation ignores a value with any error in its syntax, which leaves the initial value of 0.
    MotionRotation::default()
}

/// The path that the target of an animateMotion element moves along.
#[derive(Clone, Default)]
struct MotionPath {
    vertices: Vec<PathVertex>,
    /// Where each command of the path ends.
    points: Vec<FloatPoint>,
}

impl MotionPath {
    /// The motion path `path`, which is that of `commands` if those are given.
    fn new(path: &Path, commands: Option<&ParsedPath>) -> Self {
        // NB: LibGfx can split an arc command into several curves.
        let mut points: Vec<_> = commands.map_or_else(
            || path.end_points_of_elements().collect(),
            |commands| commands.vertices().iter().map(|vertex| vertex.point).collect(),
        );
        let vertices = path.vertices();
        // NB: A path that only moves has no elements, but still a point.
        if points.is_empty() {
            points.extend(vertices.first().map(|vertex| vertex.point));
        }
        Self { vertices, points }
    }

    fn length(&self) -> f32 {
        self.vertices.last().map_or(0.0, |last| last.distance)
    }

    /// The vertex at a distance along the path. Where the path turns or jumps there, it is the one before that or the
    /// one after it.
    fn vertex_at(&self, distance: f32, before_turn: bool) -> PathVertex {
        let next = if before_turn {
            self.vertices.partition_point(|vertex| vertex.distance < distance)
        } else {
            self.vertices.partition_point(|vertex| vertex.distance <= distance)
        };
        let Some(end) = self.vertices.get(next) else {
            return *self.vertices.last().expect("a motion path with a length has vertices");
        };
        let Some(start) = next.checked_sub(1).map(|index| self.vertices[index]) else {
            return *end;
        };
        let fraction = (distance - start.distance) / (end.distance - start.distance);
        let interpolate = |start: FloatPoint, end: FloatPoint| FloatPoint {
            x: start.x + (end.x - start.x) * fraction,
            y: start.y + (end.y - start.y) * fraction,
        };
        PathVertex {
            point: interpolate(start.point, end.point),
            distance,
            direction: interpolate(start.direction, end.direction),
        }
    }

    /// The vertices of the part of the path between two distances along it, from the first to the other.
    fn vertices_between(&self, from: f32, to: f32) -> Vec<PathVertex> {
        if from == to {
            let vertex = self.vertex_at(from, from == self.length());
            return vec![vertex, vertex];
        }
        let (start, end) = (from.min(to), from.max(to));
        let mut vertices = Vec::new();
        if start > 0.0 {
            vertices.push(self.vertex_at(start, false));
        }
        // NB: The part has all vertices at the ends of the path, which are more than one where the path starts or ends
        //     with subpaths without length.
        let first = match start {
            0.0 => 0,
            start => self.vertices.partition_point(|vertex| vertex.distance <= start),
        };
        let last = if end == self.length() {
            self.vertices.len()
        } else {
            self.vertices.partition_point(|vertex| vertex.distance < end)
        };
        vertices.extend_from_slice(&self.vertices[first..last]);
        if end < self.length() {
            vertices.push(self.vertex_at(end, true));
        }
        if from > to {
            vertices.reverse();
        }
        vertices
    }
}

// https://svgwg.org/specs/animations/#KeyPointsAttribute
fn parse_key_points(attribute: &[u16]) -> Option<Vec<f64>> {
    // ‘keyPoints’ takes a semicolon-separated list of floating point values between 0 and 1 and indicates how far along
    // the motion path the object shall move at the moment in time specified by corresponding ‘keyTimes’ value.
    split_semicolon_separated_list(attribute)
        .into_iter()
        .map(|item| {
            parse_svg_number(Utf16StringUnits::Utf16(item))
                .filter(|key_point| (0.0..=1.0).contains(key_point))
                .map(f64::from)
        })
        .collect()
}

// https://svgwg.org/specs/animations/#AnimateMotionElement
fn keyframes_along_motion_path(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    path: &MotionPath,
) -> Vec<ProcessedKeyframe> {
    // NB: Follow polylines through the motion path, with enough points along its curves to stay as close to them as the
    //     length of the motion path is measured.
    // FIXME: Animate a position along the motion path rather than points along it, so that the target follows its curves
    //        exactly, as other engines do.
    let Some(first) = path.vertices.first() else {
        return Vec::new();
    };

    let calc_mode = calc_mode(main_thread, element);
    let key_points = attribute_value(main_thread, element, ak::fly_string_raw!("keyPoints"));
    if key_points.is_none() && calc_mode == CalcMode::Discrete {
        // NB: The target jumps from the end of each command of the path to the next.
        let points = path.points.iter().map(|point| Some(translation(point.x, point.y)));
        return keyframes_between_translations(main_thread, element, points.collect());
    }

    // If a list of ‘keyPoints’ is specified, there must be exactly as many values in the ‘keyPoints’ list as in the
    // ‘keyTimes’ list.
    // NB: Without keyPoints, the target moves along the whole path at a constant velocity. The keyTimes are then only
    //     what the keySplines divide the duration by.
    let mut key_times = vec![0.0, 1.0];
    let divides_duration =
        key_points.is_some() || attribute_value(main_thread, element, ak::fly_string_raw!("keyTimes")).is_some();
    if key_points.is_some() || calc_mode == CalcMode::Spline {
        match attribute_value(main_thread, element, ak::fly_string_raw!("keyTimes")) {
            Some(attribute) => {
                let attribute = code_units(attribute);
                let count = split_semicolon_separated_list(&attribute).len();
                match parse_key_times(&attribute, count, calc_mode) {
                    // NB: A single key point is where discrete motion stays, but no other motion.
                    Some(parsed) if parsed.len() >= 2 || (calc_mode == CalcMode::Discrete && parsed.len() == 1) => {
                        key_times = parsed;
                    }
                    _ => return Vec::new(),
                }
            }
            None if key_points.is_some() => return Vec::new(),
            None => {}
        }
    }
    let key_points = match key_points {
        Some(key_points) => match parse_key_points(&code_units(key_points)) {
            Some(key_points) if key_points.len() == key_times.len() => key_points,
            _ => return Vec::new(),
        },
        None => key_times.clone(),
    };
    let mut key_splines = Vec::new();
    if calc_mode == CalcMode::Spline {
        let Some(attribute) = attribute_value(main_thread, element, ak::fly_string_raw!("keySplines")).map(code_units)
        else {
            return Vec::new();
        };
        match parse_key_splines(&attribute, key_times.len() - 1) {
            Some(parsed) => key_splines = parsed,
            // INTEROP: The spec has each point of the path take an even part of the duration here, with a spline between
            //          each two. Some other engines move at a constant velocity instead, for any number of splines.
            None if !divides_duration => {
                let spline_count = split_semicolon_separated_list(&attribute).len();
                if spline_count == 0 || parse_key_splines(&attribute, spline_count).is_none() {
                    return Vec::new();
                }
            }
            None => return Vec::new(),
        }
    }

    // At any time t within a motion path animation of duration dur, the computed coordinate (x,y) along the motion path
    // is determined by finding the point (x,y) which is t/dur distance along the motion path using the user agent's
    // distance along the path algorithm.
    // NB: Each vertex gets the time at which the target reaches it as its offset, between which the target moves in
    //     straight lines. A motion path without length keeps the target at its initial point.
    let rotation = motion_rotation(main_thread, element);
    let mut rotations = MotionRotations {
        rotation,
        previous_degrees: None,
    };
    let mut keyframe_at = |offset: f64, vertex: &PathVertex| {
        let mut declarations = vec![(property_id::TRANSLATE, translation(vertex.point.x, vertex.point.y))];
        if !rotation.is_none() {
            declarations.push((
                property_id::ROTATE,
                rotations.rotation_for((vertex.direction.x, vertex.direction.y)),
            ));
        }
        keyframe(offset, declarations)
    };
    let length = path.length();
    // NB: The length of a path with huge coordinates can overflow, which leaves no distances along it.
    if !length.is_finite() {
        return Vec::new();
    }
    if length == 0.0 {
        return vec![keyframe_at(0.0, first), keyframe_at(1.0, first)];
    }

    let mut keyframes = Vec::new();
    if calc_mode == CalcMode::Discrete {
        for (&time, &key_point) in key_times.iter().zip(&key_points) {
            let distance = key_point as f32 * length;
            let mut keyframe = keyframe_at(time, &path.vertex_at(distance, distance == length));
            keyframe.easing = Some(easing("step-end"));
            keyframes.push(keyframe);
        }
        if key_times.last() != Some(&1.0) {
            let mut last = keyframes.last().expect("there is at least one key time").clone();
            last.key = key_of_offset(1.0);
            keyframes.push(last);
        }
        return keyframes;
    }

    // When a path is combined with a "paced" ‘calcMode’ setting, all "move to" commands are considered to have 0 length
    // (i.e. they always happen instantaneously), and is not considered in computing the pacing.
    // NB: The vertices where a subpath ends and where the next one starts are at the same distance, so the target jumps
    //     between them.
    // NB: Where the motion path changes direction at once, its vertex appears twice, so the target turns at once.
    let mut add_motion = |times: (f64, f64), key_points: (f64, f64)| {
        let distances = (key_points.0 as f32 * length, key_points.1 as f32 * length);
        let vertices = path.vertices_between(distances.0, distances.1);
        let last_index = vertices.len() - 1;
        for (index, vertex) in vertices.iter().enumerate() {
            let progress = if distances.0 == distances.1 {
                index as f64 / last_index as f64
            } else {
                f64::from((vertex.distance - distances.0) / (distances.1 - distances.0))
            };
            keyframes.push(keyframe_at(times.0 + (times.1 - times.0) * progress, vertex));
        }
    };
    for (index, (times, key_points)) in key_times.windows(2).zip(key_points.windows(2)).enumerate() {
        let Some(key_spline) = key_splines.get(index) else {
            add_motion((times[0], times[1]), (key_points[0], key_points[1]));
            continue;
        };
        // NB: The spline eases the distance along the motion path, so follow it in short steps of an even pace.
        const STEPS: u32 = 64;
        let at = |step: u32| {
            let time = f64::from(step) / f64::from(STEPS);
            let progress = key_spline.evaluate_at(time, false).clamp(0.0, 1.0);
            (
                times[0] + (times[1] - times[0]) * time,
                key_points[0] + (key_points[1] - key_points[0]) * progress,
            )
        };
        for step in 0..STEPS {
            let ((start_time, start), (end_time, end)) = (at(step), at(step + 1));
            add_motion((start_time, end_time), (start, end));
        }
    }
    keyframes
}

// https://svgwg.org/specs/animations/#AnimateMotionElement
fn motion_keyframes(main_thread: &MainThread<'_>, element: NodeRef) -> Vec<ProcessedKeyframe> {
    // Regarding the definition of the motion path, the ‘mpath’ element overrides the ‘path’ attribute, which overrides
    // ‘values’, which overrides ‘from’, ‘by’ and ‘to’.
    if let Some(path) = element_state(element).and_then(|state| state.referenced_motion_path.borrow().clone()) {
        return keyframes_along_motion_path(main_thread, element, &path);
    }
    if let Some(path) = attribute_value(main_thread, element, ak::fly_string_raw!("path")) {
        let path = parse_utf16_path(&code_units(path), true)
            .map(|path| MotionPath::new(&path.to_gfx_path(), Some(&path)))
            .unwrap_or_default();
        return keyframes_along_motion_path(main_thread, element, &path);
    }
    // FIXME: Apply the keyPoints attribute to the coordinate pairs of the other attributes.
    if let Some(values) = attribute_value(main_thread, element, ak::fly_string_raw!("values")) {
        let values = code_units(values);
        let values: Option<Vec<_>> = split_semicolon_separated_list(&values)
            .into_iter()
            .map(|item| parse_coordinate_pair_as_translation(Utf16StringUnits::Utf16(item)).map(Some))
            .collect();
        return values.map_or_else(Vec::new, |values| {
            keyframes_between_translations(main_thread, element, values)
        });
    }

    let translation_of = |name| attribute_value(main_thread, element, name).map(parse_coordinate_pair_as_translation);
    let from_translation = match translation_of(ak::fly_string_raw!("from")) {
        Some(None) => return Vec::new(),
        from_translation => from_translation.flatten(),
    };

    let to_translation = match translation_of(ak::fly_string_raw!("to")) {
        Some(to) => to,
        None => translation_of(ak::fly_string_raw!("by")).flatten().and_then(|by| {
            let Some(from) = &from_translation else {
                return Some(by);
            };
            if let (Some((x, y)), Some((dx, dy))) = (translation_in_pixels(from), translation_in_pixels(&by)) {
                return Some(translation(x + dx, y + dy));
            }
            crate::css::animation::add_animation_values(from, &by)
        }),
    };
    if to_translation.is_none() {
        return Vec::new();
    }
    // NB: Without a from value, this is a to animation, which animates from the underlying value. The keyframe effect
    //     takes its missing start keyframe from that value.
    keyframes_between_translations(main_thread, element, vec![from_translation, to_translation])
}

/// The keyframes of a motion through a list of translations, where a missing one stands for the underlying value.
fn keyframes_between_translations(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    translations: Vec<Option<StyleValueArc>>,
) -> Vec<ProcessedKeyframe> {
    // NB: The underlying value of a motion is no translation at all, so a to animation moves from the origin. Only
    //     coordinates in absolute lengths give the motion a known direction and distance.
    let points: Vec<Option<(f32, f32)>> = translations
        .iter()
        .map(|translation| translation.as_ref().map_or(Some((0.0, 0.0)), translation_in_pixels))
        .collect();
    let directions: Vec<(f32, f32)> = points
        .windows(2)
        .map(|points| match (points[0], points[1]) {
            (Some(from), Some(to)) => (to.0 - from.0, to.1 - from.1),
            _ => (0.0, 0.0),
        })
        .collect();

    let calc_mode = calc_mode(main_thread, element);
    let offsets = (calc_mode == CalcMode::Paced && points.iter().all(Option::is_some))
        .then(|| {
            paced_offsets_from_distances(
                directions
                    .iter()
                    .map(|&(x, y)| ak::math::hypot(f64::from(x), f64::from(y))),
            )
        })
        .flatten();
    let keyframes = value_keyframes(main_thread, element, property_id::TRANSLATE, translations, offsets);

    let rotation = motion_rotation(main_thread, element);
    if rotation.is_none() {
        return keyframes;
    }
    let mut rotations = MotionRotations {
        rotation,
        previous_degrees: None,
    };
    let mut add_rotation = |keyframe: &mut ProcessedKeyframe, direction| {
        keyframe.declarations.push((
            KeyframeProperty::Id(property_id::ROTATE),
            RetainedStyleValueData::from_arc(rotations.rotation_for(direction)),
        ));
    };

    // NB: A target that jumps between the translations has no direction.
    let is_moving = calc_mode != CalcMode::Discrete && keyframes.len() == directions.len() + 1;
    let mut rotated_keyframes = Vec::with_capacity(2 * keyframes.len());
    for (index, mut keyframe) in keyframes.into_iter().enumerate() {
        if !is_moving {
            add_rotation(&mut keyframe, (0.0, 0.0));
            rotated_keyframes.push(keyframe);
            continue;
        }
        // NB: The target turns at once where it changes direction, so the keyframe there appears twice.
        let direction_before = index.checked_sub(1).map(|index| directions[index]);
        let direction_after = directions.get(index).copied();
        if let (Some(before), Some(after)) = (direction_before, direction_after)
            && before != after
        {
            let mut keyframe_before_turn = keyframe.clone();
            add_rotation(&mut keyframe_before_turn, before);
            rotated_keyframes.push(keyframe_before_turn);
        }
        add_rotation(
            &mut keyframe,
            direction_after.or(direction_before).unwrap_or((0.0, 0.0)),
        );
        rotated_keyframes.push(keyframe);
    }
    rotated_keyframes
}

fn schedule_referenced_motion_path_update(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // The motion path that an animateMotion element takes from the element its mpath child references is the geometry
    // of that element, which depends on its style. Instead of updating style and layout when the reference changes,
    // take the motion path the next time the animations are updated.
    let mut elements = ensure_document_state(main_thread, element.document())
        .animate_motion_elements_to_update
        .borrow_mut();
    if !elements.contains(&element.pointer()) {
        elements.push(element.pointer());
    }
}

// https://svgwg.org/specs/animations/#AnimateMotionElement
fn update_referenced_motion_path(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // If the ‘mpath’ sub-element refers to a shape element, the motion path is defined by the equivalent path of the
    // shape element.
    // NB: Only the first mpath child counts, as the content model allows one. Without a shape element that it refers to,
    //     the attributes of this element define the motion path.
    // FIXME: Follow changes to the geometry of the referenced element.
    let motion_path = element
        .children()
        .find(|child| element.is_connected() && child.class_id() == NodeClassId::SVGMPathElement)
        .and_then(|mpath| referenced_element(main_thread, mpath))
        .filter(|referenced| referenced.class_id().is_a(NodeClassId::SVGGeometryElement))
        .map(|referenced| equivalent_path(main_thread, referenced, MotionPath::new).unwrap_or_default());
    *ensure_element_state(main_thread, element)
        .referenced_motion_path
        .borrow_mut() = motion_path;
    update_animation(main_thread, element);
}

// https://svgwg.org/specs/animations/#MPathElementHrefAttribute
fn referenced_element(main_thread: &mut MainThread<'_>, mpath: NodeRef) -> Option<NodeRef> {
    // A URL reference to the ‘path’ element or shape element which defines the motion path.
    // Refer to the common handling defined for URL reference attributes and deprecated XLink attributes.
    // FIXME: Resolve references to elements in other documents.
    let view = as_element(main_thread, mpath);
    let href = attribute_in_no_namespace(view, ak::fly_string_raw!("href")).or_else(|| xlink_href_value(view))?;
    let url = mpath.document_object().encoding_parse_url(href.units())?;
    let fragment: Vec<u16> = url.fragment()?.encode_utf16().collect();
    get_an_element_by_id(
        mpath.root(),
        Utf16StringUnits::Utf16(&decode_fragment_identifier(&fragment)),
    )
}

fn motion_path_changed(main_thread: &mut MainThread<'_>, parent: Option<NodeRef>) {
    if let Some(parent) = parent.filter(|parent| parent.class_id() == NodeClassId::SVGAnimateMotionElement) {
        schedule_referenced_motion_path_update(main_thread, parent);
    }
}

/// The insertion, removing, moving and attribute change steps of an mpath element.
pub(crate) fn mpath_insertion_steps(main_thread: &mut MayRunScript<'_>, mpath: NodeRef) {
    motion_path_changed(main_thread, mpath.parent());
}

pub(crate) fn mpath_removing_steps(
    tree: &mut TreeChange<'_, '_>,
    _: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    _: NodeRef,
) {
    if is_subtree_root == IsSubtreeRoot::Yes {
        motion_path_changed(tree, Some(old_ancestor));
    }
}

pub(crate) fn mpath_moving_steps(
    tree: &mut TreeChange<'_, '_>,
    mpath: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    if is_subtree_root == IsSubtreeRoot::Yes {
        motion_path_changed(tree, Some(old_ancestor));
    }
    motion_path_changed(tree, mpath.parent());
}

pub(crate) fn mpath_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    mpath: NodeRef,
    name: &QualifiedNameImpl,
    _: Option<BorrowedString>,
    _: bool,
) {
    if name.local_name().raw_identity() == ak::fly_string_raw!("href")
        && name
            .namespace()
            .is_none_or(|namespace| namespace.raw_identity() == crate::namespace::XLINK.raw_identity())
    {
        motion_path_changed(main_thread, mpath.parent());
    }
}

/// Begins the timelines of the SVG document fragments of `document` that waited for it to completely load, as it has.
pub(crate) fn begin_timelines_once_loaded(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if let Some(Smil::Document(state)) = smil(document) {
        for time_container in state.time_containers_to_begin.take() {
            time_container.begin(document);
            time_container.synchronize_animations(main_thread);
        }
    }
}

/// Takes the motion paths of the animateMotion elements of `document` from the elements their mpath children refer to,
/// as their references changed since the animations were last updated.
pub(crate) fn update_animation_references(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some(Smil::Document(state)) = smil(document) else {
        return;
    };
    with_rooted_nodes(main_thread, |main_thread, elements| {
        if state.targets_dirty.replace(false) {
            for &element in state.referencing_animations.borrow().iter() {
                // SAFETY: The document traces each connected animation in the list.
                elements.push(unsafe { NodeRef::from_pointer(element) });
            }
        }
        let reference_count = elements.len();
        for element in state.animate_motion_elements_to_update.take() {
            // SAFETY: The list kept the element alive.
            elements.push(unsafe { NodeRef::from_pointer(element) });
        }
        for index in 0..reference_count {
            let element = elements.get(index);
            let old_target = element_state(element).and_then(|state| {
                let animation = state.animation.borrow();
                let animation = animation.as_ref()?.0.borrow();
                animation.effect()?.borrow().target_element()
            });
            let target = target_element(main_thread, element).map(|target| NonNull::from(target.cell()).cast());
            if old_target != target {
                update_animation(main_thread, element);
            }
        }
        for index in reference_count..elements.len() {
            update_referenced_motion_path(main_thread, elements.get(index));
        }
    });
}
