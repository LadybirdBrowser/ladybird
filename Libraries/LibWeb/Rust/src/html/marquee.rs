/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The marquee element, https://html.spec.whatwg.org/multipage/obsolete.html#the-marquee-element-2
//!
//! A marquee element keeps whether it's turned on, its loop index, and where its contents are in its payload, and takes
//! each frame of its animation here, where it also builds its internal shadow tree and moves its contents. Its document
//! keeps the frames that its next rendering update runs.

use crate::dom::shadow_root::create_user_agent_shadow_root;
use core::cell::{Cell, RefCell};

use libgc_api::Trace;

use crate::dom::attributes::set_an_attribute_value;
use crate::dom::cssom_view::{LayoutMetric, offset_size};
use crate::dom::document::request_rendering_update;
use crate::dom::element::as_element;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::append;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::strings::BorrowedString;
use crate::dom::weak_node::WeakNode;
use crate::html::html_element::remove_attribute;
use crate::html::html_element::set_attribute_value;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::parse_integer;
use crate::html::microsyntaxes::parse_non_negative_integer;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// The state of a marquee element.
#[derive(Trace)]
#[repr(C)]
pub struct MarqueeCore {
    /// Whether the element is turned on, rather than turned off.
    /// https://html.spec.whatwg.org/multipage/obsolete.html#concept-marquee-on
    #[gc(untraced = "a flag holds no cells")]
    turned_on: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/obsolete.html#concept-marquee-current-loop-index
    #[gc(untraced = "a number holds no cells")]
    current_loop_index: Cell<i32>,
    /// Where the contents are along the direction of the animation, in CSS pixels from the left or top edge of the
    /// content area, or none before the animation has put them anywhere.
    #[gc(untraced = "a number holds no cells")]
    position: Cell<Option<f64>>,
    /// When the contents last left a position, and that position, which the frames after it move them on from.
    #[gc(untraced = "a time holds no cells")]
    moved_from: Cell<Option<(f64, f64)>>,
    /// The sizes of the container and the mover along the direction of the animation, in CSS pixels, as the current
    /// run of the animation measured them when it started.
    #[gc(untraced = "a number holds no cells")]
    extents: Cell<Option<(f64, f64)>>,
    /// Whether an alternating animation runs in the direction of the direction attribute, rather than the opposite one.
    #[gc(untraced = "a flag holds no cells")]
    runs_forward: Cell<bool>,
    /// The generation of the frames of the timer, which a frame of an older generation, or one run while no frame is
    /// pending, takes no step for.
    #[gc(untraced = "a number holds no cells")]
    frame_generation: Cell<u64>,
    #[gc(untraced = "a flag holds no cells")]
    frame_pending: Cell<bool>,
}

impl RustPayload for MarqueeCore {
    const NAME: &'static str = "HTMLMarqueeElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            // When it is created, it is turned on.
            turned_on: Cell::new(true),
            // A marquee element also has a marquee current loop index, which is zero when the element is created.
            current_loop_index: Cell::new(0),
            position: Cell::new(None),
            moved_from: Cell::new(None),
            extents: Cell::new(None),
            runs_forward: Cell::new(true),
            frame_generation: Cell::new(0),
            frame_pending: Cell::new(false),
        }
    }
}

/// The class of the marquee elements, whose state is a MarqueeCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<MarqueeCore>();

#[inline(always)]
fn marquee_core(marquee: &NodeRef) -> &MarqueeCore {
    assert!(marquee.class_id() == NodeClassId::HTMLMarqueeElement);
    // SAFETY: The payload of a marquee element is a MarqueeCore.
    unsafe { marquee.payload::<MarqueeCore>() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Scroll,
    Slide,
    Alternate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }

    /// Whether the animation moves the contents toward the left or the top.
    fn moves_toward_start_of_axis(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

/// The state of an enumerated attribute of `marquee`, which matches one of `keywords` ASCII case-insensitively, or
/// the missing value default and invalid value default, `default`.
fn enumerated_attribute<T: Copy>(
    main_thread: &MainThread<'_>,
    marquee: NodeRef,
    name: usize,
    keywords: &[(&str, T)],
    default: T,
) -> T {
    let Some(value) = attribute(as_element(main_thread, marquee), name) else {
        return default;
    };
    let value = code_units(value.units());
    keywords
        .iter()
        .find(|(keyword, _)| {
            keyword.len() == value.len()
                && keyword
                    .bytes()
                    .zip(value.iter())
                    .all(|(keyword, &unit)| u16::from(keyword) == unit || u16::from(keyword) == (unit | 0x20))
        })
        .map_or(default, |&(_, state)| state)
}

// https://html.spec.whatwg.org/multipage/obsolete.html#attr-marquee-behavior
fn behavior(main_thread: &MainThread<'_>, marquee: NodeRef) -> Behavior {
    enumerated_attribute(
        main_thread,
        marquee,
        ak::fly_string_raw!("behavior"),
        &[
            ("scroll", Behavior::Scroll),
            ("slide", Behavior::Slide),
            ("alternate", Behavior::Alternate),
        ],
        Behavior::Scroll,
    )
}

// https://html.spec.whatwg.org/multipage/obsolete.html#attr-marquee-direction
fn direction(main_thread: &MainThread<'_>, marquee: NodeRef) -> Direction {
    enumerated_attribute(
        main_thread,
        marquee,
        ak::fly_string_raw!("direction"),
        &[
            ("left", Direction::Left),
            ("right", Direction::Right),
            ("up", Direction::Up),
            ("down", Direction::Down),
        ],
        Direction::Left,
    )
}

/// The value of the attribute `name` of `marquee` parsed with the rules for parsing non-negative integers, where it has
/// the attribute and parsing it doesn't return an error.
fn non_negative_integer_attribute(main_thread: &MainThread<'_>, marquee: NodeRef, name: usize) -> Option<u32> {
    attribute(as_element(main_thread, marquee), name)
        .and_then(|value| parse_non_negative_integer(&code_units(value.units())))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#marquee-scroll-interval
fn scroll_interval(main_thread: &MainThread<'_>, marquee: NodeRef) -> u32 {
    // 1. If the element has a scrolldelay attribute, and parsing its value using the rules for parsing non-negative
    //    integers does not return an error, then let delay be the parsed value. Otherwise, let delay be 85.
    let delay = non_negative_integer_attribute(main_thread, marquee, ak::fly_string_raw!("scrolldelay")).unwrap_or(85);

    // 2. If the element does not have a truespeed attribute, and the delay value is less than 60, then let delay be 60
    //    instead.
    if !has_attribute(as_element(main_thread, marquee), ak::fly_string_raw!("truespeed")) && delay < 60 {
        return 60;
    }

    // 3. The marquee scroll interval is delay, interpreted in milliseconds.
    delay
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#marquee-scroll-distance
fn scroll_distance(main_thread: &MainThread<'_>, marquee: NodeRef) -> u32 {
    non_negative_integer_attribute(main_thread, marquee, ak::fly_string_raw!("scrollamount")).unwrap_or(6)
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#marquee-loop-count
pub(crate) fn loop_count(main_thread: &MainThread<'_>, marquee: NodeRef) -> i32 {
    attribute(as_element(main_thread, marquee), ak::fly_string_raw!("loop"))
        .and_then(|value| parse_integer(&code_units(value.units())))
        .filter(|&count| count >= 1)
        .unwrap_or(-1)
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub(crate) fn set_loop(main_thread: &mut MayRunScript<'_>, marquee: NodeRef, value: i32) {
    // On setting, if the new value is different than the element's marquee loop count and either greater than zero or
    // equal to −1, must set the element's loop content attribute (adding it if necessary) to the valid integer that
    // represents the new value. (Other values are ignored.)
    if value == loop_count(main_thread, marquee) || (value <= 0 && value != -1) {
        return;
    }
    set_an_attribute_value(
        main_thread,
        marquee,
        const { BorrowedString::constant("loop") },
        ak::Utf16String::from_utf8(&value.to_string()),
        None,
        None,
    );
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-start
pub(crate) fn start(main_thread: &mut MainThread<'_>, marquee: NodeRef) {
    // When the start() method is called, the marquee element must be turned on.
    marquee_core(&marquee).turned_on.set(true);
    schedule_frame_if_needed(main_thread, marquee);
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-stop
pub(crate) fn stop(marquee: NodeRef) {
    // When the stop() method is called, the marquee element must be turned off.
    let core = marquee_core(&marquee);
    core.turned_on.set(false);
    core.moved_from.set(None);
    cancel_pending_frame(marquee);
}

/// The frames of marquees that the next rendering update of a document runs, each with its generation.
pub(crate) type PendingMarqueeFrames = RefCell<Vec<(WeakNode, u64)>>;

fn pending_frames<'a>(document: NodeRef) -> Option<&'a PendingMarqueeFrames> {
    Some(&rare_extras(document)?.rarer()?.pending_marquee_frames)
}

fn cancel_pending_frame(marquee: NodeRef) {
    let core = marquee_core(&marquee);
    core.frame_generation.set(core.frame_generation.get().wrapping_add(1));
    if core.frame_pending.replace(false)
        && let Some(frames) = pending_frames(marquee.document())
    {
        frames
            .borrow_mut()
            .retain(|(other, _)| other.get().is_some_and(|other| other != marquee));
    }
}

/// Has the next rendering update of the document of `marquee` run the next frame of its animation, unless the element
/// is turned off, isn't connected, or already has a frame pending.
fn schedule_frame_if_needed(main_thread: &mut MainThread<'_>, marquee: NodeRef) {
    let core = marquee_core(&marquee);
    if !core.turned_on.get() || !marquee.is_connected() || core.frame_pending.get() {
        return;
    }
    core.frame_pending.set(true);
    let generation = core.frame_generation.get();
    let document = marquee.document();
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .pending_marquee_frames
        .borrow_mut()
        .push((WeakNode::new(marquee), generation));
    request_rendering_update(document);
}

/// The style element of the internal shadow tree of a marquee element. The container fills the content area, and a mover
/// that runs horizontally is as wide as its contents laid out on one line.
const SHADOW_TREE_STYLE: &str = r#"
        :host > div {
            width: 100%;
            height: 100%;
        }
        :host(:not([direction="up" i], [direction="down" i])) > div {
            display: grid;
            grid-template-columns: minmax(0, 1fr);
        }
        :host(:not([direction="up" i], [direction="down" i])) > div > div {
            width: max-content;
        }
    "#;

/// Gives `marquee` its internal shadow tree, which it does not have yet: its style, then a container that fills its
/// content box, holding the mover, which holds a slot for its children.
fn create_shadow_tree(main_thread: &mut MayRunScript<'_>, marquee: NodeRef) {
    let document = marquee.document();
    let shadow_root = create_user_agent_shadow_root(main_thread, marquee, false);

    let style = element_factory::create_html_element(main_thread, document, CreatedElementName::Style);
    let style_text = create_text(
        main_thread,
        marquee,
        ak::Utf16String::from_ascii(SHADOW_TREE_STYLE.as_bytes()),
    );
    append(main_thread, style, style_text);
    append(main_thread, shadow_root, style);

    let container = element_factory::create_html_element(main_thread, document, CreatedElementName::Div);
    let mover = element_factory::create_html_element(main_thread, document, CreatedElementName::Div);
    let slot = element_factory::create_html_element(main_thread, document, CreatedElementName::Slot);
    append(main_thread, mover, slot);
    append(main_thread, container, mover);
    append(main_thread, shadow_root, container);
}

/// The mover of the internal shadow tree of `marquee`, which holds the slot for its children. The tree holds its style,
/// then the container, which holds the mover.
fn mover(marquee: NodeRef) -> NodeRef {
    marquee
        .shadow_root()
        .and_then(|shadow_root| shadow_root.first_child())
        .and_then(|style| style.next_sibling())
        .and_then(|container| container.first_child())
        .expect("the internal shadow tree of a marquee element holds the mover")
}

/// The insertion steps of marquee elements.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    // OPTIMIZATION: Only a connected element is rendered and runs its animation, so the internal shadow tree is made as
    //               the element connects, which runs these steps again.
    if inserted_node.shadow_root().is_none() && inserted_node.is_connected() {
        create_shadow_tree(main_thread, inserted_node);
    }
    schedule_frame_if_needed(main_thread, inserted_node);
}

/// The removing steps of marquee elements.
pub(crate) fn removing_steps(
    _: &mut TreeChange<'_, '_>,
    removed_node: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    marquee_core(&removed_node).moved_from.set(None);
    cancel_pending_frame(removed_node);
}

/// The attribute change steps of marquee elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if name.namespace().is_some() || !value_changed {
        return;
    }
    let local_name = name.local_name().raw_identity();
    // A new behavior or direction starts the animation over.
    if local_name == ak::fly_string_raw!("behavior") || local_name == ak::fly_string_raw!("direction") {
        let core = marquee_core(&element);
        core.position.set(None);
        core.moved_from.set(None);
        core.extents.set(None);
        core.runs_forward.set(true);
        // Puts the mover back where its contents lay it out.
        if element.shadow_root().is_some() {
            remove_attribute(main_thread, mover(element), &ak::fly_string!("style"));
        }
    }
    // A new speed moves the contents on from where they are.
    else if local_name == ak::fly_string_raw!("scrollamount")
        || local_name == ak::fly_string_raw!("scrolldelay")
        || local_name == ak::fly_string_raw!("truespeed")
    {
        marquee_core(&element).moved_from.set(None);
    }
}

/// Takes the frame of generation `generation` of the animation of `marquee`, in the rendering update at time `now`, in
/// milliseconds.
/// https://html.spec.whatwg.org/multipage/rendering.html#the-marquee-element-2
pub(crate) fn run_frame(main_thread: &mut MayRunScript<'_>, marquee: NodeRef, generation: u64, now: f64) {
    let core = marquee_core(&marquee);
    if generation != core.frame_generation.get() || !core.frame_pending.get() {
        return;
    }
    core.frame_pending.set(false);
    if !core.turned_on.get() || !marquee.is_connected() {
        return;
    }

    // AD-HOC: The spec would keep the contents at the start of the animation, but with a scroll distance of zero, they
    //         stay where they're laid out instead, as in other browsers.
    let distance = f64::from(scroll_distance(main_thread, marquee));
    if distance == 0.0 {
        return;
    }

    let behavior = behavior(main_thread, marquee);
    // AD-HOC: The spec would run the animation once more when a marquee that has used up its loops is turned on again,
    //         but like other browsers, it runs again only once its loop count allows another loop.
    let loop_count = loop_count_of_runs(main_thread, marquee, behavior);
    if loop_count != -1 && core.current_loop_index.get() >= loop_count {
        core.turned_on.set(false);
        return;
    }
    let direction = direction(main_thread, marquee);
    // Each run of the animation measures the marquee once, as it starts, rather than updating the layout every frame.
    let (container_extent, mover_extent) = match core.extents.get() {
        Some(extents) => extents,
        None => {
            // The internal shadow tree holds its style, then the container, which holds the mover. The sizes leave out
            // transforms, as the translation of the mover does.
            let container = || {
                marquee
                    .shadow_root()
                    .and_then(|shadow_root| shadow_root.first_child())
                    .and_then(|style| style.next_sibling())
                    .expect("a marquee that runs has its internal shadow tree")
            };
            let mover = || container().first_child().expect("the container holds the mover");
            let metric = if direction.is_vertical() {
                LayoutMetric::OffsetHeight
            } else {
                LayoutMetric::OffsetWidth
            };
            let container_extent = f64::from(offset_size(main_thread, container(), metric));
            let extents = (container_extent, f64::from(offset_size(main_thread, mover(), metric)));
            core.extents.set(Some(extents));
            extents
        }
    };

    // AD-HOC: The spec has scroll end flush with the end side and slide end off it, but every browser does the
    //         opposite: scroll runs the contents off the end side and starts them over, and slide stops them flush with
    //         it.
    let off_start = if direction.moves_toward_start_of_axis() {
        container_extent
    } else {
        -mover_extent
    };
    let flush_end = if direction.moves_toward_start_of_axis() {
        0.0
    } else {
        container_extent - mover_extent
    };
    let mut flush_start = container_extent - mover_extent - flush_end;
    let mut flush_end = flush_end;
    // Contents larger than the marquee alternate between the same two positions, but still set off in its direction.
    if behavior == Behavior::Alternate && (flush_end < flush_start) != direction.moves_toward_start_of_axis() {
        std::mem::swap(&mut flush_start, &mut flush_end);
    }
    let off_end = if direction.moves_toward_start_of_axis() {
        -mover_extent
    } else {
        container_extent
    };
    let (start, end) = match behavior {
        Behavior::Scroll => (off_start, off_end),
        Behavior::Slide => (off_start, flush_end),
        Behavior::Alternate if core.runs_forward.get() => (flush_start, flush_end),
        Behavior::Alternate => (flush_end, flush_start),
    };

    // AD-HOC: The spec moves the contents by the marquee scroll distance once every marquee scroll interval, but they
    //         move smoothly instead, at that same speed, with a frame every rendering update.
    // A truespeed marquee with a scroll interval of zero moves at the scroll distance per millisecond.
    let interval = scroll_interval(main_thread, marquee).max(1);
    let position = match (core.position.get(), core.moved_from.get()) {
        (None, _) => {
            core.moved_from.set(Some((now, start)));
            start
        }
        (Some(position), None) => {
            core.moved_from.set(Some((now, position)));
            position
        }
        (Some(_), Some((time, from))) => {
            let traveled = distance * (now - time).max(0.0) / f64::from(interval);
            if end < from {
                (from - traveled).max(end)
            } else {
                (from + traveled).min(end)
            }
        }
    };
    core.position.set(Some(position));
    let position_text = ak::float_format::format_f64(position);
    let style = if direction.is_vertical() {
        format!("translate: 0 {position_text}px")
    } else {
        format!("translate: {position_text}px")
    };
    set_attribute_value(
        main_thread,
        mover(marquee),
        const { BorrowedString::constant("style") },
        ak::Utf16String::from_ascii(style.as_bytes()),
    );

    if position == end {
        // Once the animation has ended, the user agent is expected to increment the marquee current loop index.
        increment_the_current_loop_index(main_thread, marquee, behavior);
        // If the element is still turned on after this, then the user agent is expected to restart (or, for alternate,
        // continue) the animation.
        // NB: A marquee this turns off is set up for its next run too, which start() begins once the loop count allows.
        match behavior {
            Behavior::Alternate => {
                core.runs_forward.set(!core.runs_forward.get());
                core.moved_from.set(Some((now, position)));
            }
            Behavior::Scroll | Behavior::Slide => core.position.set(None),
        }
        core.extents.set(None);
        if !core.turned_on.get() {
            core.moved_from.set(None);
            return;
        }
    }

    schedule_frame_if_needed(main_thread, marquee);
}

/// Takes the frames of the animations of the marquees in `document` that the rendering update at time `now`, in
/// milliseconds, runs. A frame schedules the next one, for the rendering update after this one.
pub(crate) fn run_marquee_frames(main_thread: &mut MayRunScript<'_>, document: NodeRef, now: f64) {
    let frames = pending_frames(document).map(RefCell::take).unwrap_or_default();
    for (marquee, generation) in frames {
        if let Some(marquee) = marquee.get() {
            run_frame(main_thread, marquee, generation, now);
        }
    }
}

/// The marquee loop count of `marquee`, but 1 for a slide without one.
/// AD-HOC: Like other browsers, a slide without a loop count runs once, rather than over and over.
fn loop_count_of_runs(main_thread: &MainThread<'_>, marquee: NodeRef, behavior: Behavior) -> i32 {
    match loop_count(main_thread, marquee) {
        -1 if behavior == Behavior::Slide => 1,
        count => count,
    }
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#concept-marquee-current-loop-index
fn increment_the_current_loop_index(main_thread: &MainThread<'_>, marquee: NodeRef, behavior: Behavior) {
    let core = marquee_core(&marquee);
    let loop_count = loop_count_of_runs(main_thread, marquee, behavior);

    // 1. If the marquee loop count is −1, then return.
    if loop_count == -1 {
        return;
    }

    // 2. Increment the marquee current loop index by one.
    let index = core.current_loop_index.get().saturating_add(1);
    core.current_loop_index.set(index);

    // 3. If the marquee current loop index is now greater than or equal to the element's marquee loop count, turn off
    //    the marquee element.
    if index >= loop_count {
        core.turned_on.set(false);
    }
}
