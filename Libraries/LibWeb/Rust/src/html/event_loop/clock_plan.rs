/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the render clock may do for a document beside the tasks after a rendering update: which elements it may sample
//! the running animations of, and until when, and what it hovers under the pointer.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::animations::animated_style_updates::animations_of;
use crate::animations::animation::AnimationHandle;
use crate::animations::clock_plan::{ClockPlanAnimation, runs_on_compositor};
use crate::animations::effect::{AnimationEffectCell, EffectHandle};
use crate::animations::throttling::can_skip_per_frame_style_update;
use crate::animations::timeline::{ScrollTimelineSnapshot, TimelineCell, TimelineHandle};
use crate::animations::timeline_host::{default_document_timeline, document_timeline_time};
use crate::animations::timing::AnimationPlayState;
use crate::css::resolved_value::has_committed_box;
use crate::css::style::tree::StyleNodeID;
use crate::dom::cssom_view::{document_element, layout_node};
use crate::dom::document::{begin_layout_read, is_fully_active};
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::has_display_contents;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::html::body::body_element;
use crate::html::hover_link::hover_links_of_document;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::html::window_hooks;
use crate::layout::seal_clock_round;
use crate::render_state::{ClockPlan, DocumentHost, EffectTimings, FfiHoverPlanInputs, HoverPlan};
use crate::stage::MainThread;

#[expect(improper_ctypes, reason = "C++ hands the link of a page over by pointer")]
unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Writes what C++ knows of the page of `document` that a hover of the render clock reads. Answers whether anything
    /// may hover: nothing does under a locked pointer.
    fn web_page_hover_plan_inputs(document: RawNodeRef, inputs: &mut FfiHoverPlanInputs) -> bool;
}

/// Seals the plan of the clock lane of the frame that the rendering update with the serial number `update` presented of
/// `document`, in place of the last one: the plan of the document, or none unless `may_plan`. Answers whether there is
/// one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_seal_clock_plan(document: EntryNode<'_>, may_plan: bool, update: u64) -> bool {
    let (mut main_thread, document) = document.enter();
    // The plan reads the boxes of the elements it names and seals its round from the document's layout.
    let (host, read) = begin_layout_read(document);
    if !may_plan || !is_fully_active(document) || document.document_core().is_hidden() {
        host.seal_clock_plan(None, update);
        return false;
    }
    let Some(window) = document.window() else {
        host.seal_clock_plan(None, update);
        return false;
    };
    let animations = AnimationsToTick::of_document(&main_thread, host, document);
    let mut hover = hover_plan(&mut main_thread, host, document);
    if animations.elements.is_empty() && hover.is_none() {
        host.seal_clock_plan(None, update);
        return false;
    }
    let time_origin = (window_hooks::hooks(&mut main_thread).time_origin)(window.cell());
    let round = seal_clock_round(&main_thread, host, read);
    if animations.elements.is_empty()
        && round.is_some()
        && let Some(hover) = &mut hover
    {
        host.run(read, false, |state| hover.seal_read_only_frame(state));
    }
    let plan = round.map(|round| {
        ClockPlan::new(
            animations.elements,
            time_origin,
            animations.last_end,
            animations.scroll_timelines,
            round,
            hover,
        )
    });
    host.seal_clock_plan(plan, update);
    true
}

/// The running animations of a document that a tick samples.
struct AnimationsToTick {
    /// Their targets.
    elements: Vec<StyleNodeID>,
    /// The timestamp at which those of the document timeline have all ended, after which only a scroll moves anything.
    /// The ticks go on past the events of the animations, which the main thread sends as it gets to them.
    last_end: f64,
    /// The scroll timelines a tick samples where the compositor has scrolled to.
    scroll_timelines: Vec<ScrollTimelineSnapshot>,
}

impl AnimationsToTick {
    fn of_document(main_thread: &MainThread<'_>, host: &DocumentHost, document: NodeRef) -> Self {
        let mut to_tick = Self {
            elements: Vec::new(),
            last_end: f64::NEG_INFINITY,
            scroll_timelines: Vec::new(),
        };
        let document_timeline = default_document_timeline(document.as_host_pointer());
        let Some(now) = document_timeline_time(document.as_host_pointer()) else {
            return to_tick;
        };
        // The elements with an animation that the ticks don't sample, whose boxes go on showing what the host's frame
        // shows of them, while the ticks sample the others on.
        let mut held_elements = HashSet::new();
        for timeline in timelines_of(document) {
            // OPTIMIZATION: Every animation the plan runs is one an update of its timeline may change.
            let animations = timeline.associated_animations_needing_update();
            if animations.is_empty() {
                continue;
            }
            let on_scroll_timeline = timeline.borrow().scroll().is_some();
            // NB: The plan takes the scroll timelines a tick follows as they are when it is sealed.
            let scroll_snapshot = timeline.clock_snapshot().filter(|_| on_scroll_timeline);
            // A tick moves the document's timeline and the scroll timelines alone.
            let is_ticked = scroll_snapshot.is_some() || timeline.ptr_eq(&document_timeline);
            let timeline_time = timeline.current_time();
            let mut follows_timeline = false;
            for animation in animations {
                // NB: An animation of a scroll timeline that finished runs again as the scroll goes back.
                let play_state = animation.borrow().play_state();
                if play_state != AnimationPlayState::Running
                    && !(on_scroll_timeline && play_state == AnimationPlayState::Finished)
                {
                    continue;
                }
                let Some((effect, target)) = effect_and_target(&animation) else {
                    continue;
                };
                if target.document() != document || !target.is_connected() {
                    continue;
                }
                let Some(element) = target.style_node_id() else {
                    continue;
                };
                // What the compositor runs, what the main thread does not sample per frame either, or what no box
                // shows, a tick does not sample.
                let tick_samples = || {
                    !runs_on_compositor(&effect.borrow())
                        && !can_skip_per_frame_style_update(&effect)
                        && !no_box_shows(main_thread, host, &effect, target)
                };
                let plan = animation.borrow().clock_plan(timeline_time, on_scroll_timeline);
                match plan {
                    ClockPlanAnimation::Ticked { local_time, active_end } if is_ticked => {
                        if !tick_samples() {
                            follows_timeline = true;
                            continue;
                        }
                        if tick_can_sample(main_thread, host, document, &effect, target) {
                            follows_timeline = true;
                            to_tick.elements.push(element);
                            if !on_scroll_timeline {
                                let playback_rate = animation.borrow().playback().playback_rate;
                                let end = now + (active_end.value - local_time.value) / playback_rate;
                                to_tick.last_end = to_tick.last_end.max(end);
                            }
                            continue;
                        }
                    }
                    _ => {}
                }
                if !has_pseudo_element(&effect) {
                    held_elements.insert(element);
                }
            }
            if follows_timeline {
                to_tick.scroll_timelines.extend(scroll_snapshot);
            }
        }
        to_tick.elements.sort_unstable();
        to_tick.elements.dedup();
        to_tick.elements.retain(|element| !held_elements.contains(element));
        if to_tick.elements.is_empty() {
            to_tick.last_end = f64::NEG_INFINITY;
        }
        to_tick
    }
}

fn timelines_of(document: NodeRef) -> Vec<TimelineHandle> {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &*animations_of(document) }.timelines.clone()
}

fn effect_and_target(animation: &AnimationHandle) -> Option<(EffectHandle, NodeRef)> {
    let effect = animation.borrow().effect()?.clone();
    let target = effect.borrow().target_element()?;
    // SAFETY: The effect keeps its target alive.
    Some((effect, unsafe { NodeRef::from_cell_unchecked(target.cast()) }))
}

fn has_pseudo_element(effect: &AnimationEffectCell) -> bool {
    effect.borrow().pseudo_element().is_some()
}

/// Whether no box shows anything of the animation of `effect` on `target`: the target has no box, as under
/// `display: none`, or it is `display: contents`, and the effect animates neither one of its pseudo-elements nor what
/// its children inherit, or those have no boxes either.
fn no_box_shows(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    effect: &AnimationEffectCell,
    target: NodeRef,
) -> bool {
    if layout_node(main_thread, host, target).is_some() {
        return false;
    }
    let animates_an_inherited_property = || {
        effect
            .borrow()
            .keyframes()
            .is_some_and(|keyframes| keyframes.animates_an_inherited_property())
    };
    if !has_display_contents(main_thread, target) || (!has_pseudo_element(effect) && !animates_an_inherited_property())
    {
        return true;
    }
    // The pseudo-elements and children of a `display: contents` element are laid out where the nearest element above it
    // with a box lays out its own.
    core::iter::successors(flat_tree_parent_element(target), |&ancestor| {
        flat_tree_parent_element(ancestor)
    })
    .find_map(|ancestor| {
        if layout_node(main_thread, host, ancestor).is_some() {
            return Some(false);
        }
        (!has_display_contents(main_thread, ancestor)).then_some(true)
    })
    .unwrap_or(false)
}

/// Whether a tick can sample the animation of `effect` on `target`.
fn tick_can_sample(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    effect: &AnimationEffectCell,
    target: NodeRef,
) -> bool {
    // The root element and the body paint the background the canvas may take over, which only the host resolves.
    !has_pseudo_element(effect)
        && target.class_id().is_a(NodeClassId::HTMLElement)
        && document_element(document) != Some(target)
        && body_element(document) != Some(target)
        && layout_node(main_thread, host, target).is_some_and(|node| has_committed_box(host, node))
        && !effect
            .borrow()
            .keyframes()
            .is_some_and(|keyframes| keyframes.animates_what_a_tick_cannot())
}

/// Whether the render clock may hover what is under the pointer while a task runs. LIBWEB_HOVER_LANE=0 turns it off.
fn hover_lane_is_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LIBWEB_HOVER_LANE").is_none_or(|value| value != "0"))
}

/// What the ticks hover under the pointer, if they may.
fn hover_plan(main_thread: &mut MainThread<'_>, host: &DocumentHost, document: NodeRef) -> Option<HoverPlan> {
    if !hover_lane_is_enabled() {
        return None;
    }
    let mut inputs = FfiHoverPlanInputs::default();
    // SAFETY: The document is live.
    if !unsafe { web_page_hover_plan_inputs(document, &mut inputs) } {
        return None;
    }
    let scroll_offsets = host.scroll_state().device_offsets().to_vec();
    let document_links = hover_links_of_document(main_thread, &document);
    let timings = effect_timings(document);
    // SAFETY: C++ lends the live cursor and link of the page, and the document holds its links.
    let plan = unsafe { HoverPlan::new(&inputs, document_links, timings, scroll_offsets) };
    Some(plan.with_style_inputs(host.style_inputs()))
}

/// The timings of the animations that the host runs without sampling them, which leaves the timing the engine holds of
/// them behind. A hover decides over the transitions the host runs as they run.
fn effect_timings(document: NodeRef) -> EffectTimings {
    let timelines = timelines_of(document);
    // OPTIMIZATION: A hash set keeps the look at thousands of animations from scanning the timelines for each one.
    let associated_timelines: HashSet<*const TimelineCell> = timelines
        .iter()
        .map(|timeline| core::ptr::from_ref(&**timeline))
        .collect();
    let mut timings = EffectTimings::new();
    let mut add = |animation: &AnimationHandle| {
        let Some((effect, target)) = effect_and_target(animation) else {
            return;
        };
        let Some(element) = target.style_node_id() else {
            return;
        };
        if has_pseudo_element(&effect) || !can_skip_per_frame_style_update(&effect) {
            return;
        }
        let animation = animation.borrow();
        if let Some(timeline) = animation.timeline()
            && associated_timelines.contains(&core::ptr::from_ref::<TimelineCell>(timeline))
        {
            let timing = animation.hover_timing(timeline.sample(), true, timeline.clock());
            timings.push((element, effect.borrow().id(), timing));
        }
    };
    // OPTIMIZATION: An animation whose effect produces nothing leaves the animations associated with its target, and
    //               one an update of its timeline may change is among those its timeline keeps, so look only at those,
    //               not at every animation associated with a timeline.
    // SAFETY: The document is live, and the borrow ends here.
    let associated_with_elements = unsafe { &mut *animations_of(document) }.associated_animations();
    associated_with_elements.iter().for_each(&mut add);
    // NB: A transition started provisionally runs on its timeline before its target observes it.
    for timeline in &timelines {
        for animation in timeline.associated_animations_needing_update() {
            // SAFETY: As above.
            if !unsafe { &*animations_of(document) }.is_associated(&animation) {
                add(&animation);
            }
        }
    }
    timings
}
