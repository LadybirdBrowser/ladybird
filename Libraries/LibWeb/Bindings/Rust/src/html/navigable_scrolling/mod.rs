/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls of the boxes of a navigable: the scrolls in flight and the promises they owe, the scrolls the navigable
//! asks the compositor for, and the sequence of scrolls of each box, which ends with the box's scrollend event.
//!
//! A cell of this holds the state of a HTML::LocalNavigable, which C++ creates it for and traces. The navigable keeps
//! its viewport's scroll offset, which much else reads; everything else about its scrolls lives here.

mod adopt;
mod auto_scrolls;
mod exports;
pub(crate) mod for_pointers;
mod gestures;
mod perform;
mod requests;
pub(crate) mod scroll_into_view;
mod user_input;
pub(crate) mod window_scroll;

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{BTreeMap, HashMap};

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels, FfiCssPixelPoint, FfiCssPixelRect};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libcompositing_rust::scrolling::AsyncScrollNodeKind as NodeKind;
use libcompositing_rust::scrolling::SnapDestination;
use libcompositing_rust::scrolling::scroll_snap_selection::{SnapSelectionStrategy, SnapSelectionStrategyType};
use libcompositing_rust::scrolling::smooth_scroll_animation::SmoothScrollAnimation;
use libcompositing_rust::scrolling::{ScrollAnimationKind, ScrollRequest};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::box_description::FfiAsyncScrollNodeStableId as StableId;
use libweb_rust::dom::cssom_view::{self, ScrollBox, ScrollBoxLookup, ScrollLayoutUpdate};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::promise::PromiseRef;
pub(crate) use libweb_rust::dom::scroll_hooks::ScrollBehavior;
use libweb_rust::dom::scroll_hooks::{ScrollHooks, register_scroll_hooks};
use libweb_rust::dom::visual_viewport::DocumentVisualViewport;

use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::promise::queue_a_microtask;
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::StoredPromise;
use crate::css::visual_viewport::VisualViewport;
use crate::dom::document::CppDocument;
use crate::platform::timer::CppTimer;
use libjs_rust::api::{Realm, Value};
use smallvec::SmallVec;

/// What a scroll is for, as LocalNavigable's ScrollTrigger was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollTrigger {
    Programmatic,
    UserInput,
    /// The scroll to the snap position a user's gesture ends at, which goes on with the gesture as the user's own.
    GestureEndSnap,
}

/// Laid out as Painting::ScrollKind. https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollKind {
    Relative,
    Absolute,
}

/// Laid out as Painting::CompositorScrollRequest.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompositorScrollRequest {
    None,
    /// The compositor reports where it keeps the box, without moving it.
    OffsetReport,
    ProgrammaticJump,
    UserInputJump,
    /// A programmatic jump that the compositor is asked for even if the box was already where it is stored to.
    ProgrammaticJumpEvenIfUnmoved,
}

impl From<crate::css::css::ScrollBehavior> for ScrollBehavior {
    fn from(behavior: crate::css::css::ScrollBehavior) -> Self {
        match behavior {
            crate::css::css::ScrollBehavior::Auto => Self::Auto,
            crate::css::css::ScrollBehavior::Instant => Self::Instant,
            crate::css::css::ScrollBehavior::Smooth => Self::Smooth,
        }
    }
}

/// Registers the scrolls that libweb_rust asks for, which each agent does as it starts.
pub(crate) fn register() {
    register_scroll_hooks(ScrollHooks {
        scroll_into_view: |target, block, inline, scroll_mode| {
            scroll_into_view::scroll_into_view(target, ScrollBehavior::Auto, block, inline, scroll_mode);
        },
        perform_a_scroll: perform_a_scroll_of_element,
        scroll_window: |window, x, y, relative_displacement, promise| {
            window_scroll::scroll(
                core::ptr::from_ref(window).cast_mut().cast(),
                Some(x),
                Some(y),
                ScrollBehavior::Auto,
                promise.map(StoredPromise::from),
                relative_displacement,
            );
        },
    });
}

/// Performs a scroll of `element` to `position` with `behavior` where its document has a navigable, as for the
/// displacement of a scrollBy() call if there is one, and resolves `promise` with the promise that returns, or else
/// with undefined.
fn perform_a_scroll_of_element(
    element: &NodeCell,
    position: CssPixelPoint,
    behavior: ScrollBehavior,
    relative_displacement: Option<CssPixelPoint>,
    promise: Option<PromiseRef>,
) {
    let document = cssom_view::node_document(on_main_thread(), element);
    // SAFETY: The node document of a live element is live.
    let scroll_promise = scrolling_of_document(unsafe { document.as_ref() }).map(|scrolling| {
        let element = (
            CppCell::of_node(element),
            cssom_view::unique_id_of(on_main_thread(), element),
        );
        scrolling.perform_a_scroll(Some(element), position, behavior, relative_displacement)
    });
    if let Some(promise) = promise.map(StoredPromise::from) {
        let vm = Vm::of_this_thread();
        match scroll_promise {
            Some(scroll_promise) => promise.resolve(vm, scroll_promise),
            None => promise.resolve(vm, Value::UNDEFINED),
        }
    }
}

/// The facts of the navigable that its scrolls read, as C++ writes them.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NavigableFacts {
    has_compositor_context: bool,
    device_pixels_per_css_pixel: f64,
    viewport_rect: FfiCssPixelRect,
}

/// What the navigable's scrolls have to do, which C++ reads without calling in. Laid out as HTML::ScrollingWork.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ScrollingWork {
    flags: u16,
    held_scroll_key: u32,
    compositor_user_input_scroll_count: u64,
    has_wheel_latched_scroller: bool,
    wheel_latched_scroller: StableId,
    middle_button_scroll_origin: FfiCssPixelPoint,
}

impl ScrollingWork {
    const RUNS_SCROLLS_FOR_RENDERING_UPDATE: u16 = 1 << 0;
    const ADOPTS_EVERY_UPDATE: u16 = 1 << 1;
    const SNAPS_GESTURES_AFTER_LAYOUT: u16 = 1 << 2;
    const HAS_UNSENT_SCROLL_REQUESTS: u16 = 1 << 3;
    const HAS_USER_SCROLL_GESTURE: u16 = 1 << 4;
    const HAS_USER_SCROLL_IN_FLIGHT: u16 = 1 << 5;
    const HAS_WHEEL_USER_SCROLL_GESTURE_HOLD: u16 = 1 << 6;
    const HAS_HELD_SCROLL_KEY: u16 = 1 << 7;
    const HAS_AUTO_SCROLL: u16 = 1 << 8;
    const HAS_MIDDLE_BUTTON_SCROLL: u16 = 1 << 9;
    const MIDDLE_BUTTON_SCROLL_LEFT_DEAD_ZONE: u16 = 1 << 10;
}

/// The user input being handled.
#[derive(Clone, Copy, Default)]
pub(crate) struct UserScrollInput {
    /// The hold that the input holds the boxes it scrolls with, which is lent for as long as it is set.
    hold: Option<NonNull<UserScrollGestureHold>>,
    intent: SnapSelectionStrategyType,
}

unsafe extern "C" {
    fn web_navigable_scrolling_facts(navigable: *mut c_void, facts: &mut NavigableFacts);
    /// Asks for a frame of the navigable, and for a repaint of the document if it is not null, which marks the box of
    /// the document for one with `marks_document_box`.
    fn web_navigable_scrolling_request_frame(
        navigable: *mut c_void,
        document_needing_repaint: *mut c_void,
        wants_frame: bool,
        marks_document_box: bool,
    );
    /// The viewport's part of storing a scroll offset, which answers whether it moved the viewport.
    fn web_navigable_scrolling_store_viewport_scroll_offset(
        navigable: *mut c_void,
        document: *mut c_void,
        offset: FfiCssPixelPoint,
    ) -> bool;
    /// The cell of the scrolls of the navigable of `document`, which this makes if it has none, or null if the
    /// document has no navigable.
    fn web_navigable_scrolling_of_document(document: *mut c_void) -> *mut c_void;
    fn web_navigable_scrolling_update_hover(navigable: *mut c_void);
    /// Reads what the synthetic pseudo-element scroll node `id` has scrolled to into `offset`, or with `store`, stores
    /// `offset` as that and answers whether that moved it. False if the pseudo-element does not exist.
    fn web_navigable_scrolling_pseudo_element_scroll_offset(
        document: *mut c_void,
        id: StableId,
        offset: &mut FfiCssPixelPoint,
        store: bool,
    ) -> bool;
}

/// The cell of the scrolls of the navigable of `document`, if it has a navigable.
fn scrolling_of_document(document: &NodeCell) -> Option<ScrollingRef> {
    // SAFETY: The document is live.
    let scrolling =
        NonNull::new(unsafe { web_navigable_scrolling_of_document((&raw const *document).cast_mut().cast()) })?;
    // SAFETY: LibWeb answers the live cell of the scrolls of the navigable.
    Some(unsafe { Gc::from_non_null(scrolling.cast()) })
}

/// Adds a promise to each wheel scroll in flight of the navigable of `document`, which it resolves as it ends, and hands
/// it to `wait`.
pub(crate) fn wait_for_wheel_scrolls(document: &CppDocument, wait: &mut dyn FnMut(StoredPromise)) {
    if let Some(scrolling) = scrolling_of_document(document.cell()) {
        let _call_in = scrolling.call_in();
        scrolling.wait_for_wheel_scrolls(wait);
    }
}

/// Resolves the promise as the scroll with the ID that the compositor makes in `scrolling` ends, or at once if that has
/// ended or none of the documents is in the navigable that scrolls, which is gone then.
pub(crate) fn wait_for_async_scroll_operation(
    vm: &Vm,
    documents: &[CppDocument],
    scrolling: NonNull<c_void>,
    operation_id: u64,
    promise: StoredPromise,
) {
    let scrolling = documents
        .iter()
        .filter_map(|document| scrolling_of_document(document.cell()))
        .find(|candidate| candidate.as_ptr().cast() == scrolling.as_ptr());
    let Some(scrolling) = scrolling else {
        return queue_resolution_of(vm, promise);
    };
    let _call_in = scrolling.call_in();
    let ended = scrolling
        .state
        .borrow_mut()
        .async_scroll_operations_with_expected_wait
        .remove(&operation_id);
    if ended == Some(true) {
        return queue_resolution_of(vm, promise);
    }

    // The compositor may have reported the scroll it started for this operation already, which registered it here.
    scrolling.ensure_pending_async_scroll_operation(operation_id, |pending| pending.promises.push(promise));
}

/// Has `document` painted again, with a frame that shows it, if it has a navigable.
pub(crate) fn request_repaint(document: &CppDocument) {
    if let Some(navigable) = document.navigable() {
        // SAFETY: The navigable and the document are live.
        unsafe { web_navigable_scrolling_request_frame(navigable.as_ptr(), document.as_ptr(), true, true) };
    }
}

fn on_main_thread() -> OnMainThreadByContract {
    // SAFETY: The scrolls of a navigable run on the main thread.
    unsafe { OnMainThreadByContract::new() }
}
fn point(x: CssPixels, y: CssPixels) -> CssPixelPoint {
    CssPixelPoint::new(x, y)
}

fn add(a: CssPixelPoint, b: CssPixelPoint) -> CssPixelPoint {
    point(a.x + b.x, a.y + b.y)
}

fn subtract(a: CssPixelPoint, b: CssPixelPoint) -> CssPixelPoint {
    point(a.x - b.x, a.y - b.y)
}

/// The part user input plays in a scroll sequence, which the box snaps at the end of.
#[derive(Clone, Copy, Default)]
struct UserScrollGesture {
    scroll_offset_at_gesture_start: Option<CssPixelPoint>,
    unsnapped_scroll_destination: Option<CssPixelPoint>,
    intent: SnapSelectionStrategyType,
    travels_under_momentum: bool,
    snap_position_selection: SnapPositionSelection,
    /// A programmatic scroll of the box decides where the box comes to rest instead.
    abandoned_snapping: bool,
    awaits_layout_for_snapping: bool,
    waited_for_layout_for_snapping: bool,
    /// The input goes on until then, unless the release of a hold on the box ends it first.
    input_deadline: Option<MonotonicTime>,
}

/// Whether the snap position a gesture ends at is selected as each of its scrolls runs, or once from the offsets the
/// gesture went between.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SnapPositionSelection {
    #[default]
    AtGestureEnd,
    PerScroll,
}

/// https://drafts.csswg.org/cssom-view-1/#scroll-completed
/// Scroll is completed when the scroll position has no more pending updates or translations and the user has
/// completed their gesture.
/// NB: The scrolls of a box run from the first of them until none is left in progress, and the box's scrollend event
///     is fired once at the end, if any of them moved it.
#[derive(Trace)]
struct ScrollSequence {
    target: ScrollEventTarget,
    #[gc(untraced)]
    stable_node_id: StableId,
    moved: bool,
    /// Which of the boxes' moves was the last of this one, which the sequences end in the order of.
    last_moved_ordinal: u64,
    #[gc(untraced)]
    user_gesture: Option<UserScrollGesture>,
}

/// A scroll the compositor runs, which ends when it reports the operation done.
#[derive(Trace)]
struct PendingAsyncScrollOperation {
    operation_id: u64,
    /// A request toward the position a scroll is already headed for joins that scroll rather than restarting it, so
    /// one scroll can owe more than one promise.
    promises: Vec<StoredPromise>,
    #[gc(untraced)]
    stable_node_id: Option<StableId>,
    #[gc(untraced)]
    destination_scroll_offset: Option<CssPixelPoint>,
    #[gc(untraced)]
    trigger: ScrollTrigger,
    #[gc(untraced)]
    animation_kind: ScrollAnimationKind,
    /// A layout clamped the box while the scroll ran, which the box's offset learns from the compositor once it ends.
    box_clamped_by_layout: bool,
}

/// A script's instant scroll, which ends once the compositor answers its request with where the box went.
#[derive(Trace)]
struct InstantScrollAwaitingAnswer {
    #[gc(untraced)]
    stable_node_id: StableId,
    request_id: u64,
    promise: StoredPromise,
}

/// A smooth scroll this thread animates, as the compositor has no scroll node for the visual viewport.
#[derive(Trace)]
struct MainThreadSmoothScroll {
    #[gc(untraced)]
    stable_node_id: StableId,
    #[gc(untraced)]
    animation: SmoothScrollAnimation,
    #[gc(untraced)]
    last_tick: MonotonicTime,
    #[gc(untraced)]
    elapsed: Duration,
    #[gc(untraced)]
    destination_scroll_offset: CssPixelPoint,
    promises: Vec<StoredPromise>,
    #[gc(untraced)]
    trigger: ScrollTrigger,
}

/// The scroll a new input to a scrolling box would interact with; a scroll driven by user input is reported over any
/// programmatic scroll also in flight.
#[derive(Clone, Copy)]
struct InFlightScroll {
    trigger: ScrollTrigger,
    destination_scroll_offset: Option<CssPixelPoint>,
    animation_kind: ScrollAnimationKind,
}

/// The scrolls this navigable asks the compositor for, per scrolling box: the request still to go with the next
/// frame, and the id of the last request made, which the compositor's reports of the box are older than until it
/// applies it.
#[derive(Default)]
struct ScrollRequestState {
    last_request_id: u64,
    unsent_request: Option<ScrollRequest>,
    /// Whether the answer to the last request is to say where the compositor keeps the box, since a layout clamped it
    /// here and no jump moved it after that.
    awaits_offset_report: bool,
}

/// Held user input, such as a pressed key or a scrollbar thumb the compositor drags, keeps the gesture of each box it
/// holds going until it is released.
pub(crate) struct UserScrollGestureHold {
    scrolling: GcWeak<EmbedderCell<NavigableScrolling>>,
    /// Whether the held input ends the momentum scrolling a box it scrolls, as a key does.
    takes_over_momentum: bool,
    held_boxes: RefCell<SmallVec<[StableId; 1]>>,
}

impl UserScrollGestureHold {
    fn new(scrolling: ScrollingRef, takes_over_momentum: bool) -> Box<Self> {
        // SAFETY: The cell is live.
        let vm = unsafe { vm_of_cell(scrolling.as_ptr().cast()) };
        Box::new(Self {
            scrolling: GcWeak::new(vm.heap(), scrolling),
            takes_over_momentum,
            held_boxes: RefCell::new(SmallVec::new()),
        })
    }

    fn hold(&self, scroll_box: StableId) {
        if self.held_boxes.borrow().contains(&scroll_box) {
            return;
        }
        self.held_boxes.borrow_mut().push(scroll_box);
        if let Some(scrolling) = self.scrolling.get() {
            *scrolling
                .state
                .borrow_mut()
                .user_scroll_gesture_hold_counts
                .entry(scroll_box)
                .or_insert(0) += 1;
        }
    }

    fn release(&self, scroll_box: StableId) {
        let mut held_boxes = self.held_boxes.borrow_mut();
        let Some(index) = held_boxes.iter().position(|held_box| *held_box == scroll_box) else {
            return;
        };
        held_boxes.remove(index);
        drop(held_boxes);
        if let Some(scrolling) = self.scrolling.get() {
            scrolling.end_user_scroll_gesture_hold(scroll_box);
        }
    }

    fn held_box(&self, index: usize) -> Option<StableId> {
        self.held_boxes.borrow().get(index).copied()
    }
}

impl Drop for UserScrollGestureHold {
    fn drop(&mut self) {
        let Some(scrolling) = self.scrolling.get() else {
            return;
        };
        let _call_in = scrolling.call_in();
        // NB: Ending the hold of a box can end the gesture of every box that is not held, this one's included, so each
        //     box is let go of before it is reported.
        while let Some(scroll_box) = self.held_boxes.get_mut().pop() {
            scrolling.end_user_scroll_gesture_hold(scroll_box);
        }
    }
}

/// What the timer of the navigable's scrolls runs once its deadline passes.
#[derive(Clone, Copy)]
pub(crate) enum Deadline {
    UserScrollGestureInput,
    WheelUserScrollGestureHoldExpiry,
    HoverUpdateAfterAsyncScroll,
}

/// What the navigable keeps of its scrolls that holds no GC cells.
#[derive(Default)]
struct State {
    has_been_destroyed: bool,
    /// The facts of the navigable as of the last time they were read, which stand until the C++ call into the cell
    /// returns or something that can change them runs.
    facts: Option<NavigableFacts>,
    calls_in: u32,
    wants_frame: bool,
    repaints_active_document: bool,
    /// NB: One timer serves every deadline. It goes off at the earliest it was set for, and is set again from there
    ///     for any later deadline, so that moving a deadline later never needs it set.
    deadlines: [Option<MonotonicTime>; 3],
    timer_deadline: Option<MonotonicTime>,
    /// OPTIMIZATION: The buffer the requests of each frame are encoded into, kept from one frame to the next.
    encoded_scroll_requests: Vec<u8>,
    last_scroll_move_ordinal: u64,
    compositor_user_scroll_gesture_hold: Option<Box<UserScrollGestureHold>>,
    wheel_user_scroll_gesture_hold: Option<Box<UserScrollGestureHold>>,
    /// The key that scrolled last while it is held, which holds the boxes it scrolls.
    held_scroll_key: Option<u32>,
    scroll_key_gesture_hold: Option<Box<UserScrollGestureHold>>,
    auto_scroll_gesture_hold: Option<Box<UserScrollGestureHold>>,
    /// One hold for each axis's scroller, since the two can be in different documents.
    middle_button_scroll_gesture_holds: [Option<Box<UserScrollGestureHold>>; 2],
    user_scroll_gesture_hold_counts: HashMap<StableId, usize>,
    compositor_wheel_latched_scroller: Option<StableId>,
    scroll_sequences_may_have_completed: bool,
    user_scroll_gesture_travels_under_momentum: bool,
    /// The operations whose wait is expected to begin, and whether each has ended already.
    async_scroll_operations_with_expected_wait: HashMap<u64, bool>,
    /// NB: Ordered, so that the requests of a frame go to the compositor in the same order each time.
    scroll_request_states: BTreeMap<StableId, ScrollRequestState>,
    last_scroll_request_id: u64,
    /// The last request that a wheel step the page let through came after.
    last_scroll_request_id_before_wheel_step: u64,
    last_requested_operation_id: u64,
    /// How many times the compositor reported having scrolled each box for its own user input.
    compositor_user_input_scroll_counts: HashMap<StableId, u64>,
    compositor_context_user_input_scroll_count: u64,
}

/// The main thread allocates the ids of the scrolls it requests from here up, so that they never meet the ids the
/// compositor allocates for scrolls of its own.
const FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS: u64 = 1 << 63;

#[derive(Trace)]
pub(crate) struct NavigableScrolling {
    navigable: CppCell,
    sequences: GcRefCell<Vec<ScrollSequence>>,
    pending_async_scroll_operations: GcRefCell<Vec<PendingAsyncScrollOperation>>,
    instant_scrolls_awaiting_answers: GcRefCell<Vec<InstantScrollAwaitingAnswer>>,
    main_thread_smooth_scrolls: GcRefCell<Vec<MainThreadSmoothScroll>>,
    timer: GcRefCell<Option<CppTimer>>,
    active_document: GcRefCell<Option<Document>>,
    auto_scroll: GcRefCell<Option<auto_scrolls::AutoScroll>>,
    middle_button_scroll: GcRefCell<Option<auto_scrolls::MiddleButtonScroll>>,
    #[gc(untraced = "C++ reads it")]
    work: core::cell::Cell<ScrollingWork>,
    #[gc(untraced = "it holds no GC cells")]
    input: core::cell::Cell<UserScrollInput>,
    #[gc(untraced = "the bookkeeping holds no GC cells")]
    state: RefCell<State>,
}

static NAVIGABLE_SCROLLING_CLASS: EmbedderClass<NavigableScrolling> = EmbedderClass::new("NavigableScrolling");

impl EmbedderValue for NavigableScrolling {
    const CLASS: &'static EmbedderClass<Self> = &NAVIGABLE_SCROLLING_CLASS;
}

pub(crate) type ScrollingRef = Gc<EmbedderCell<NavigableScrolling>>;

/// A call into the cell from C++, which asks for the frame the call wants and publishes the work left as it returns.
pub(crate) struct CallIn<'a>(&'a NavigableScrolling);

impl Drop for CallIn<'_> {
    fn drop(&mut self) {
        let scrolling = self.0;
        let (wants_frame, repaints_active_document) = {
            let mut state = scrolling.state.borrow_mut();
            state.calls_in -= 1;
            if state.calls_in > 0 {
                (false, false)
            } else {
                state.facts = None;
                (
                    core::mem::take(&mut state.wants_frame),
                    core::mem::take(&mut state.repaints_active_document),
                )
            }
        };
        let document_needing_repaint = repaints_active_document
            .then(|| scrolling.active_document())
            .flatten()
            .map_or(core::ptr::null_mut(), |document| document.ptr());
        if wants_frame || !document_needing_repaint.is_null() {
            // SAFETY: The navigable is live, and so is its active document.
            unsafe {
                web_navigable_scrolling_request_frame(
                    scrolling.navigable(),
                    document_needing_repaint,
                    wants_frame,
                    false,
                );
            }
        }
        scrolling.publish_work();
    }
}

fn create(vm: &Vm, navigable: CppCell, active_document: Option<Document>) -> ScrollingRef {
    NAVIGABLE_SCROLLING_CLASS.allocate(vm, |_| NavigableScrolling {
        navigable,
        sequences: GcRefCell::new(Vec::new()),
        pending_async_scroll_operations: GcRefCell::new(Vec::new()),
        instant_scrolls_awaiting_answers: GcRefCell::new(Vec::new()),
        main_thread_smooth_scrolls: GcRefCell::new(Vec::new()),
        timer: GcRefCell::new(None),
        active_document: GcRefCell::new(active_document),
        auto_scroll: GcRefCell::new(None),
        middle_button_scroll: GcRefCell::new(None),
        work: core::cell::Cell::new(ScrollingWork {
            flags: 0,
            held_scroll_key: 0,
            compositor_user_input_scroll_count: 0,
            has_wheel_latched_scroller: false,
            wheel_latched_scroller: StableId::of(0, NodeKind::Viewport),
            middle_button_scroll_origin: FfiCssPixelPoint::default(),
        }),
        input: core::cell::Cell::default(),
        state: RefCell::new(State {
            last_requested_operation_id: FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS,
            ..State::default()
        }),
    })
}

/// A document of the navigable, which this keeps alive.
#[derive(Clone, Trace)]
struct Document {
    cell: CppCell,
}

impl Document {
    fn ptr(&self) -> *mut c_void {
        self.cell.as_ptr()
    }

    fn node(&self) -> &NodeCell {
        // SAFETY: The document is live.
        unsafe { &*self.ptr().cast::<NodeCell>() }
    }

    fn id(&self) -> i64 {
        cssom_view::unique_id_of(on_main_thread(), self.node())
    }

    fn viewport_id(&self) -> StableId {
        StableId::of(self.id(), NodeKind::Viewport)
    }

    fn visual_viewport_id(&self) -> StableId {
        StableId::of(self.id(), NodeKind::VisualViewport)
    }

    fn visual_viewport(&self) -> DocumentVisualViewport {
        DocumentVisualViewport::of(on_main_thread(), self.node())
    }

    /// The target of the scroll events of the visual viewport, or none where script never asked for its VisualViewport.
    fn visual_viewport_event_target(&self) -> Option<CppCell> {
        let object = self.visual_viewport().object()?;
        // SAFETY: The document holds a VisualViewport only, which it keeps alive along with its event target.
        unsafe {
            let object: Ref<VisualViewport> = cell_from_abi(object.as_ptr());
            Some(CppCell::from_raw(object.event_target().as_ptr()))
        }
    }

    fn document_element(&self) -> Option<CppCell> {
        let element = libweb_rust::dom::bindings::document_element(on_main_thread(), self.node())?;
        // SAFETY: The element is live.
        Some(unsafe { CppCell::from_raw(core::ptr::from_ref(element.cell()).cast_mut().cast()) })
    }

    /// The relevant realm of the document, which names its main world.
    fn realm(&self) -> Gc<Realm> {
        // SAFETY: The document is live, and so is its relevant settings object.
        unsafe {
            CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(self.ptr()))
        }
        .realm()
    }

    fn layout_is_usable(&self) -> bool {
        cssom_view::layout_is_usable(on_main_thread(), self.node())
    }

    fn record_relative_scroll(&self, id: StableId, delta: CssPixelPoint) {
        cssom_view::record_relative_scroll(on_main_thread(), self.node(), id, delta);
    }

    /// Whether `target`, the target of the scroll events of a box, is in the document.
    fn target_is_in_document(&self, target: &ScrollEventTarget) -> bool {
        match target {
            ScrollEventTarget::VisualViewportOf(document) => document.as_ptr() == self.ptr(),
            ScrollEventTarget::Node(node) => {
                node.as_ptr() == self.ptr()
                    || NonNull::new(node.as_ptr())
                        // SAFETY: The target is live.
                        .is_some_and(|node| unsafe {
                            cssom_view::is_element_in_document(on_main_thread(), self.node(), node)
                        })
            }
        }
    }

    /// Appends (`target`, "scrollend") to the pending scroll events of the document, and answers whether it did.
    fn append_scrollend_event(&self, target: &ScrollEventTarget) -> bool {
        let target = match target {
            ScrollEventTarget::Node(node) => node.clone(),
            // NB: Nothing listens for the events of a visual viewport whose object does not exist.
            ScrollEventTarget::VisualViewportOf(_) => match self.visual_viewport_event_target() {
                Some(target) => target,
                None => return false,
            },
        };
        // SAFETY: The target is live.
        let target = unsafe {
            &*target
                .as_ptr()
                .cast::<libweb_rust::dom::event_target::EventTargetCell>()
        };
        cssom_view::append_pending_scroll_event(
            on_main_thread(),
            self.node(),
            target,
            cssom_view::PendingScrollEventType::ScrollEnd,
        )
    }

    fn record_snapped_areas(&self, id: StableId, destination: &SnapDestination) {
        cssom_view::record_snapped_areas(on_main_thread(), self.node(), &id, destination);
    }

    fn scroll_box(&self, id: StableId, lookup: ScrollBoxLookup) -> Option<ScrollBox<'_>> {
        ScrollBox::of(on_main_thread(), self.node(), id, lookup)
    }

    /// Selects the snap position of the box of `id` that `lookup` finds, and records the snap areas it is snapped to
    /// then. None if there is no such box.
    fn select_snap_destination(
        &self,
        id: StableId,
        lookup: ScrollBoxLookup,
        destination: CssPixelPoint,
        strategy: &SnapSelectionStrategy,
    ) -> Option<SnapDestination> {
        let selected = self
            .scroll_box(id, lookup)?
            .select_snap_destination(destination, strategy);
        self.record_snapped_areas(id, &selected);
        Some(selected)
    }

    fn scroll_range(&self, id: StableId, lookup: ScrollBoxLookup) -> Option<(CssPixelPoint, CssPixelPoint)> {
        Some(self.scroll_box(id, lookup)?.scroll_range())
    }

    fn scroll_event_target(&self, id: StableId) -> Option<ScrollEventTarget> {
        match id.kind {
            _ if id.is_of_a_viewport() && id.node_id != self.id() => None,
            NodeKind::Viewport => Some(ScrollEventTarget::Node(self.cell.clone())),
            NodeKind::VisualViewport => Some(ScrollEventTarget::VisualViewportOf(self.cell.clone())),
            NodeKind::Element | NodeKind::PseudoElement => {
                let target = cssom_view::scroll_event_target_of_element(on_main_thread(), self.node(), id.node_id)?;
                // SAFETY: The target is live.
                Some(ScrollEventTarget::Node(unsafe { CppCell::from_raw(target.as_ptr()) }))
            }
        }
    }
}

/// The target of the scroll events of a box.
#[derive(Clone, Trace)]
enum ScrollEventTarget {
    /// The document, for its viewport, or an element.
    Node(CppCell),
    /// The VisualViewport of the document, which exists only once script asks for it, and is looked up once an event is
    /// due.
    VisualViewportOf(CppCell),
}

fn queue_resolution_of(vm: &Vm, promise: StoredPromise) {
    // NB: The microtask belongs to no document, and resolves the promise with an execution context of its realm.
    queue_a_microtask(vm, promise.realm(), promise, |vm, promise| {
        crate::bindings::interface::with_temporary_execution_context_and_callbacks(promise.realm(), || {
            promise.resolve(vm, Value::UNDEFINED);
        });
    });
}

impl NavigableScrolling {
    fn this(&self) -> ScrollingRef {
        // SAFETY: Only a cell of the class holds this.
        unsafe {
            Gc::from_non_null(
                NonNull::from(self)
                    .cast::<u8>()
                    .sub(EmbedderCell::<Self>::VALUE_OFFSET)
                    .cast(),
            )
        }
    }

    fn vm(&self) -> &Vm {
        // SAFETY: The navigable is live for as long as this is.
        unsafe { vm_of_cell(self.navigable.as_ptr()) }
    }

    fn navigable(&self) -> *mut c_void {
        self.navigable.as_ptr()
    }

    /// Notes a call into the cell from C++.
    pub(crate) fn call_in(&self) -> CallIn<'_> {
        self.state.borrow_mut().calls_in += 1;
        CallIn(self)
    }

    /// Holds the box with the hold of the state that `hold` picks, if there is one.
    fn hold_with(&self, hold: impl FnOnce(&State) -> &Option<Box<UserScrollGestureHold>>, id: StableId) {
        let hold = hold(&self.state.borrow()).as_deref().map(NonNull::from);
        if let Some(hold) = hold {
            // SAFETY: The state owns the hold, which holding a box neither drops nor replaces.
            unsafe { hold.as_ref() }.hold(id);
        }
    }

    fn facts(&self) -> NavigableFacts {
        if let Some(facts) = self.state.borrow().facts {
            return facts;
        }
        let mut facts = NavigableFacts::default();
        // SAFETY: The navigable is live.
        unsafe { web_navigable_scrolling_facts(self.navigable(), &mut facts) };
        let mut state = self.state.borrow_mut();
        if state.calls_in > 0 {
            state.facts = Some(facts);
        }
        facts
    }

    fn forget_facts(&self) {
        self.state.borrow_mut().facts = None;
    }

    fn active_document(&self) -> Option<Document> {
        self.active_document.borrow().clone()
    }

    fn has_been_destroyed(&self) -> bool {
        self.state.borrow().has_been_destroyed
    }

    fn has_compositor_context(&self) -> bool {
        self.facts().has_compositor_context
    }

    /// Asks for a frame, or with a document, for a repaint of it.
    /// OPTIMIZATION: A frame or a repaint of the active document asked for while C++ calls in is asked for once, as
    ///               the call returns.
    fn request_frame(&self, document_needing_repaint: Option<&Document>) {
        let mut state = self.state.borrow_mut();
        if state.calls_in > 0 {
            match document_needing_repaint {
                Some(_) => state.repaints_active_document = true,
                None => state.wants_frame = true,
            }
            return;
        }
        drop(state);
        let document = document_needing_repaint.map_or(core::ptr::null_mut(), Document::ptr);
        // SAFETY: The navigable is live, and so is the document.
        unsafe {
            web_navigable_scrolling_request_frame(
                self.navigable(),
                document,
                document_needing_repaint.is_none(),
                false,
            );
        }
    }

    fn device_scroll_offset(&self, offset: CssPixelPoint) -> libgfx_rust::FloatPoint {
        let device_pixels_per_css_pixel = self.facts().device_pixels_per_css_pixel;
        libgfx_rust::FloatPoint {
            x: (offset.x.to_double() * device_pixels_per_css_pixel) as f32,
            y: (offset.y.to_double() * device_pixels_per_css_pixel) as f32,
        }
    }

    fn viewport_scroll_offset(&self) -> CssPixelPoint {
        let rect = self.facts().viewport_rect;
        point(rect.x, rect.y)
    }

    fn update_layout_for_scroll(&self, document: &Document, update: ScrollLayoutUpdate) {
        cssom_view::update_layout_for_scroll(on_main_thread(), document.node(), update);
        self.forget_facts();
    }

    fn set_deadline(&self, deadline: Deadline, at: Option<MonotonicTime>) {
        let sets_timer = {
            let mut state = self.state.borrow_mut();
            state.deadlines[deadline as usize] = at;
            at.filter(|at| state.timer_deadline.is_none_or(|timer_deadline| *at < timer_deadline))
        };
        if let Some(at) = sets_timer {
            self.set_timer(at);
        }
    }

    fn set_timer(&self, at: MonotonicTime) {
        self.state.borrow_mut().timer_deadline = Some(at);
        let existing = self.timer.borrow().clone();
        let timer = existing.unwrap_or_else(|| {
            let created =
                CppTimer::create_restartable(self.this(), |_, scrolling| scrolling.run_deadlines_that_passed());
            *self.timer.borrow_mut(self.vm()) = Some(created.clone());
            created
        });
        timer.restart(core::cmp::max(at - MonotonicTime::now(), Duration::zero()));
    }

    fn run_deadlines_that_passed(&self) {
        let _call_in = self.call_in();
        let now = MonotonicTime::now();
        let passed = {
            let mut state = self.state.borrow_mut();
            state.timer_deadline = None;
            state.deadlines.map(|at| at.is_some_and(|at| at <= now))
        };
        for deadline in [
            Deadline::UserScrollGestureInput,
            Deadline::WheelUserScrollGestureHoldExpiry,
            Deadline::HoverUpdateAfterAsyncScroll,
        ] {
            if !passed[deadline as usize] {
                continue;
            }
            self.state.borrow_mut().deadlines[deadline as usize] = None;
            match deadline {
                Deadline::UserScrollGestureInput => self.note_scroll_sequences_may_have_completed(),
                Deadline::WheelUserScrollGestureHoldExpiry => {
                    let hold = self.state.borrow_mut().wheel_user_scroll_gesture_hold.take();
                    drop(hold);
                }
                Deadline::HoverUpdateAfterAsyncScroll => self.update_hover_after_async_scroll_stops(),
            }
        }
        let next = {
            let state = self.state.borrow();
            let next = state.deadlines.iter().flatten().min().copied();
            next.filter(|at| state.timer_deadline.is_none_or(|timer_deadline| *at < timer_deadline))
        };
        if let Some(at) = next {
            self.set_timer(at);
        }
    }

    fn publish_work(&self) {
        let state = self.state.borrow();
        let sequences = self.sequences.borrow();
        let mut flags = 0;
        let mut note = |condition: bool, flag: u16| {
            if condition {
                flags |= flag;
            }
        };
        note(
            !self.main_thread_smooth_scrolls.borrow().is_empty() || state.scroll_sequences_may_have_completed,
            ScrollingWork::RUNS_SCROLLS_FOR_RENDERING_UPDATE,
        );
        note(
            state
                .compositor_user_scroll_gesture_hold
                .as_ref()
                .is_some_and(|hold| hold.held_box(0).is_some()),
            ScrollingWork::ADOPTS_EVERY_UPDATE,
        );
        note(
            sequences.iter().any(|sequence| {
                sequence
                    .user_gesture
                    .is_some_and(|gesture| gesture.awaits_layout_for_snapping)
            }),
            ScrollingWork::SNAPS_GESTURES_AFTER_LAYOUT,
        );
        note(
            state
                .scroll_request_states
                .values()
                .any(|request_state| request_state.unsent_request.is_some()),
            ScrollingWork::HAS_UNSENT_SCROLL_REQUESTS,
        );
        note(
            sequences.iter().any(|sequence| sequence.user_gesture.is_some()),
            ScrollingWork::HAS_USER_SCROLL_GESTURE,
        );
        note(
            self.pending_async_scroll_operations
                .borrow()
                .iter()
                .any(|pending| pending.trigger == ScrollTrigger::UserInput),
            ScrollingWork::HAS_USER_SCROLL_IN_FLIGHT,
        );
        note(
            state.wheel_user_scroll_gesture_hold.is_some(),
            ScrollingWork::HAS_WHEEL_USER_SCROLL_GESTURE_HOLD,
        );
        note(state.held_scroll_key.is_some(), ScrollingWork::HAS_HELD_SCROLL_KEY);
        note(self.auto_scroll.borrow().is_some(), ScrollingWork::HAS_AUTO_SCROLL);
        let middle_button_scroll = self.middle_button_scroll.borrow();
        note(middle_button_scroll.is_some(), ScrollingWork::HAS_MIDDLE_BUTTON_SCROLL);
        note(
            middle_button_scroll
                .as_ref()
                .is_some_and(|scroll| scroll.mouse_has_moved_beyond_dead_zone),
            ScrollingWork::MIDDLE_BUTTON_SCROLL_LEFT_DEAD_ZONE,
        );
        let latched_scroller = state.compositor_wheel_latched_scroller;
        self.work.set(ScrollingWork {
            flags,
            held_scroll_key: state.held_scroll_key.unwrap_or(0),
            compositor_user_input_scroll_count: state.compositor_context_user_input_scroll_count,
            has_wheel_latched_scroller: latched_scroller.is_some(),
            wheel_latched_scroller: latched_scroller.unwrap_or(self.work.get().wheel_latched_scroller),
            middle_button_scroll_origin: middle_button_scroll
                .as_ref()
                .map_or_else(FfiCssPixelPoint::default, |scroll| scroll.origin.into()),
        });
    }

    fn resolve_promises_of_finished_scroll(&self, promises: &MarkedVec<'_, StoredPromise>) {
        for index in 0..promises.len() {
            if let Some(promise) = promises.get(index) {
                queue_resolution_of(self.vm(), promise);
            }
        }
    }

    fn scroll_offset_for(&self, id: StableId) -> Option<CssPixelPoint> {
        let document = self.active_document()?;
        match id.kind {
            NodeKind::Viewport => (id.node_id == document.id()).then(|| self.viewport_scroll_offset()),
            NodeKind::VisualViewport => (id.node_id == document.id()).then(|| document.visual_viewport().offset()),
            NodeKind::Element => cssom_view::element_scroll_offset_of(on_main_thread(), document.node(), id.node_id),
            NodeKind::PseudoElement => {
                let mut offset = FfiCssPixelPoint::default();
                // SAFETY: The document is live.
                unsafe { web_navigable_scrolling_pseudo_element_scroll_offset(document.ptr(), id, &mut offset, false) }
                    .then(|| offset.into())
            }
        }
    }

    pub(crate) fn store_scroll_offset(
        &self,
        id: StableId,
        offset: CssPixelPoint,
        request: CompositorScrollRequest,
    ) -> bool {
        if request == CompositorScrollRequest::ProgrammaticJumpEvenIfUnmoved {
            let stored = self.store_scroll_offset(id, offset, CompositorScrollRequest::ProgrammaticJump);
            if !stored && self.has_compositor_context() {
                self.request_scroll_jump(id, ScrollTrigger::Programmatic);
            }
            return stored;
        }
        let Some(document) = self.active_document() else {
            return false;
        };
        let stored = match id.kind {
            _ if id.is_of_a_viewport() && id.node_id != document.id() => false,
            NodeKind::Viewport => {
                // SAFETY: The navigable and the document are live.
                let stored = unsafe {
                    web_navigable_scrolling_store_viewport_scroll_offset(
                        self.navigable(),
                        document.ptr(),
                        offset.into(),
                    )
                };
                self.forget_facts();
                stored
            }
            NodeKind::VisualViewport => {
                let mut visual_viewport = document.visual_viewport();
                let delta = subtract(offset, visual_viewport.offset());
                // The visual viewport appends its "scroll" event and asks for the repaint itself.
                !delta.is_zero() && {
                    visual_viewport.scroll_by(delta);
                    true
                }
            }
            NodeKind::Element => {
                cssom_view::store_element_scroll_offset_of(on_main_thread(), document.node(), id.node_id, offset)
            }
            NodeKind::PseudoElement => {
                let mut offset = FfiCssPixelPoint::from(offset);
                // SAFETY: The document is live.
                let stored = unsafe {
                    web_navigable_scrolling_pseudo_element_scroll_offset(document.ptr(), id, &mut offset, true)
                };
                if stored {
                    cssom_view::note_pseudo_element_scrolled(on_main_thread(), document.node(), id.node_id);
                }
                stored
            }
        };
        if !stored {
            return false;
        }
        if matches!(id.kind, NodeKind::Element | NodeKind::PseudoElement) {
            self.request_frame(Some(&document));
        }
        self.did_store_scroll_offset(id, request);
        true
    }

    fn store_scroll_offset_in_scroll_range(
        &self,
        id: StableId,
        offset: CssPixelPoint,
        request: CompositorScrollRequest,
    ) -> bool {
        if id.is_of_a_viewport() {
            return self.store_scroll_offset(id, offset, request);
        }
        let Some(document) = self.active_document() else {
            return false;
        };
        if !document.scroll_event_target(id).is_some() {
            return false;
        }
        self.update_layout_for_scroll(&document, ScrollLayoutUpdate::ElementScroll);
        document
            .scroll_box(id, ScrollBoxLookup::Layout)
            .is_some_and(|scrolling_box| self.set_scroll_offset(scrolling_box, offset, request))
    }

    /// Scrolls the box to `offset`, clamped to its scroll range, as Painting::set_scroll_offset() does.
    fn set_scroll_offset(
        &self,
        scrolling_box: ScrollBox<'_>,
        offset: CssPixelPoint,
        request: CompositorScrollRequest,
    ) -> bool {
        if !scrolling_box.has_scrollable_overflow() {
            return false;
        }
        let facts = scrolling_box.facts();
        let offset = scrolling_box.clamp_scroll_offset(offset);
        let Some(id) = facts.stable_id else {
            return false;
        };
        offset != facts.scroll_offset && self.store_scroll_offset(id, offset, request)
    }

    fn did_store_scroll_offset(&self, id: StableId, request: CompositorScrollRequest) {
        self.note_scroll_sequence_moved(id);
        if request == CompositorScrollRequest::None || !self.has_compositor_context() {
            return;
        }
        if request == CompositorScrollRequest::OffsetReport {
            self.request_offset_report(id);
            return;
        }
        let trigger = if request == CompositorScrollRequest::UserInputJump {
            ScrollTrigger::UserInput
        } else {
            ScrollTrigger::Programmatic
        };
        self.request_scroll_jump(id, trigger);
    }
}
