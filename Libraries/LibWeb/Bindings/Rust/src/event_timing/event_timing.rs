/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bindings::interface::cell_from_abi;
use crate::bindings::world::on_main_thread;
use core::cell::{Cell, RefCell};
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};
use libweb_rust::dom::bindings::EventTimingEntry;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, RecordedCell, Trace, Vm};

use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventTargetCell};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::Ref;
use crate::dom::event::AnyEvent;
use crate::event_timing::event_counts::EventCounts;
use crate::event_timing::performance_event_timing::{
    DEFAULT_DURATION_THRESHOLD, PendingEventTiming, PerformanceEventTiming,
};
use crate::performance_timeline::performance_entry::AnyPerformanceEntry;
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::snapshot::PageLoader;
use crate::ui_events::input_event::InputEvent;
use crate::ui_events::keyboard_event::KeyboardEvent;
use crate::ui_events::mouse_event::MouseEvent;
use crate::ui_events::pointer_event::{MOUSE_POINTER_ID, NON_POINTER_ID, PointerEvent};

/// https://w3c.github.io/event-timing/#sec-modifications-HTML
#[derive(Snapshot, Trace)]
pub(crate) struct WindowEventTimingState {
    // entries to be queued, a list that stores PerformanceEventTiming objects, which will initially be empty.
    // NB: This and the pending key downs and pointer downs hold what the entries hold, see PendingEventTiming.
    #[snapshot("entries to be queued")]
    entries_to_be_queued: GcRefCell<Vec<PendingEventTiming>>,
    // has dispatched input event, a boolean which is initially set to false.
    #[snapshot("has dispatched input event")]
    has_dispatched_input_event: Cell<bool>,
    // user interaction value, an integer which is initially set to a random integer between 100 and 10000.
    #[snapshot("user interaction value")]
    user_interaction_value: Cell<u64>,
    // pending key downs, a map of integers to PerformanceEventTimings which is initially empty.
    #[snapshot("pending key downs")]
    pending_key_downs: GcRefCell<Vec<(u32, PendingEventTiming)>>,
    // pointer interaction value map, a map of integers which is initially empty.
    #[gc(untraced)]
    #[snapshot("pointer interaction value map")]
    pointer_interaction_value_map: RefCell<Vec<(i32, u64)>>,
    // pending pointer downs, a map of integers to PerformanceEventTimings which is initially empty.
    #[snapshot("pending pointer downs")]
    pending_pointer_downs: GcRefCell<Vec<(i32, PendingEventTiming)>>,
    // is contextmenu triggered, a boolean which is initially set to false.
    #[snapshot("is contextmenu triggered")]
    is_contextmenu_triggered: Cell<bool>,
    // AD-HOC: The interactionId of the last keydown, which its keypress and a click that it simulates share.
    //         Spec issue: https://github.com/w3c/event-timing/issues/149
    #[snapshot("last interaction value of a keydown")]
    last_key_down_interaction_value: Cell<Option<u64>>,
    // AD-HOC: The interactionId that the last click without a pointer took, which a keyup does not hand on again.
    #[snapshot("last interaction value of a click")]
    last_click_interaction_value: Cell<Option<u64>>,
    // eventCounts, a map with entries of the form type → numEvents.
    // NB: This is created when it is first asked for.
    #[snapshot("eventCounts")]
    event_counts: RecordedCell<Option<Ref<EventCounts>>>,
    // interactionCount, an integer which counts the total number of distinct user interactions, for which there was a
    // unique interactionId computed via computing interactionId.
    #[snapshot("interactionCount")]
    interaction_count: Cell<u64>,
    // OPTIMIZATION: The targetSelector of the last timed event, which the next entry shares if its selector is the
    //               same, as the events of a row mostly go to one target.
    #[gc(untraced)]
    #[snapshot(made_again = "a cache")]
    last_target_selector: RefCell<Utf16String>,
}

static WINDOW_EVENT_TIMING_STATE_CLASS: EmbedderClass<WindowEventTimingState> =
    EmbedderClass::new("WindowEventTimingState");

impl EmbedderValue for WindowEventTimingState {
    const CLASS: &'static EmbedderClass<Self> = &WINDOW_EVENT_TIMING_STATE_CLASS;
}

pub(crate) type WindowEventTimingStateRef = Gc<EmbedderCell<WindowEventTimingState>>;

/// The state as a part of the record of its window.
pub(crate) struct SavedEventTiming(pub(crate) WindowEventTimingStateRef);

impl SnapshotField for SavedEventTiming {
    fn wire() -> Wire {
        WindowEventTimingState::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        WindowEventTimingState::write(&self.0, writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let state = WindowEventTimingState::read(loader)?;
        let vm = PageLoader::of(loader).vm;
        Ok(Self(WINDOW_EVENT_TIMING_STATE_CLASS.allocate(vm, |_| state)))
    }
}

impl WindowEventTimingState {
    pub(crate) fn create(vm: &Vm) -> WindowEventTimingStateRef {
        // NB: The user interaction value is initially set to a random integer between 100 and 10000.
        let mut random_bytes = [0u8; 8];
        libcrypto_rust::fill_with_random(&mut random_bytes).expect("OpenSSL produces random bytes");
        let user_interaction_value = 100 + u64::from_ne_bytes(random_bytes) % 9901;

        WINDOW_EVENT_TIMING_STATE_CLASS.allocate(vm, |_| Self {
            entries_to_be_queued: GcRefCell::default(),
            has_dispatched_input_event: Cell::new(false),
            user_interaction_value: Cell::new(user_interaction_value),
            pending_key_downs: GcRefCell::default(),
            pointer_interaction_value_map: RefCell::default(),
            pending_pointer_downs: GcRefCell::default(),
            is_contextmenu_triggered: Cell::new(false),
            last_key_down_interaction_value: Cell::new(None),
            last_click_interaction_value: Cell::new(None),
            event_counts: RecordedCell::new(None),
            interaction_count: Cell::new(0),
            last_target_selector: RefCell::default(),
        })
    }

    pub(crate) fn event_counts(&self, vm: &Vm) -> Ref<EventCounts> {
        if let Some(event_counts) = self.event_counts.get() {
            return event_counts;
        }
        let event_counts = EventCounts::create(vm);
        self.event_counts.set(Some(event_counts));
        event_counts
    }

    pub(crate) fn interaction_count(&self) -> u64 {
        self.interaction_count.get()
    }

    pub(crate) fn has_dispatched_input_event(&self) -> bool {
        self.has_dispatched_input_event.get()
    }

    fn take_pending_key_down(&self, vm: &Vm, code: u32) -> Option<PendingEventTiming> {
        let mut pending_key_downs = self.pending_key_downs.borrow_mut(vm);
        let index = pending_key_downs.iter().position(|(key, _)| *key == code)?;
        Some(pending_key_downs.remove(index).1)
    }

    fn take_pending_pointer_down(&self, vm: &Vm, pointer_id: i32) -> Option<PendingEventTiming> {
        let mut pending_pointer_downs = self.pending_pointer_downs.borrow_mut(vm);
        let index = pending_pointer_downs.iter().position(|(key, _)| *key == pointer_id)?;
        Some(pending_pointer_downs.remove(index).1)
    }

    /// Sets pendingKeyDowns[code] to `entry`, and answers the entry that it replaces, if it existed.
    fn replace_pending_key_down(&self, vm: &Vm, code: u32, entry: PendingEventTiming) -> Option<PendingEventTiming> {
        let mut pending_key_downs = self.pending_key_downs.borrow_mut(vm);
        match pending_key_downs.iter_mut().find(|(key, _)| *key == code) {
            Some(pending_key_down) => Some(core::mem::replace(&mut pending_key_down.1, entry)),
            None => {
                pending_key_downs.push((code, entry));
                None
            }
        }
    }

    /// Sets pendingPointerDowns[pointerId] to `entry`, and answers the entry that it replaces, if it existed.
    fn replace_pending_pointer_down(
        &self,
        vm: &Vm,
        pointer_id: i32,
        entry: PendingEventTiming,
    ) -> Option<PendingEventTiming> {
        let mut pending_pointer_downs = self.pending_pointer_downs.borrow_mut(vm);
        match pending_pointer_downs.iter_mut().find(|(key, _)| *key == pointer_id) {
            Some(pending_pointer_down) => Some(core::mem::replace(&mut pending_pointer_down.1, entry)),
            None => {
                pending_pointer_downs.push((pointer_id, entry));
                None
            }
        }
    }

    /// `target_selector`, sharing the string of the last one if it is the same.
    fn share_target_selector(&self, target_selector: Utf16String) -> Utf16String {
        let mut last_target_selector = self.last_target_selector.borrow_mut();
        if *last_target_selector != target_selector {
            *last_target_selector = target_selector;
        }
        last_target_selector.clone()
    }

    fn pointer_interaction_value(&self, pointer_id: i32) -> Option<u64> {
        self.pointer_interaction_value_map
            .borrow()
            .iter()
            .find(|(key, _)| *key == pointer_id)
            .map(|(_, value)| *value)
    }

    fn set_pointer_interaction_value(&self, pointer_id: i32, value: u64) {
        let mut pointer_map = self.pointer_interaction_value_map.borrow_mut();
        match pointer_map.iter_mut().find(|(key, _)| *key == pointer_id) {
            Some(entry) => entry.1 = value,
            None => pointer_map.push((pointer_id, value)),
        }
    }

    fn remove_pointer_interaction_value(&self, pointer_id: i32) {
        self.pointer_interaction_value_map
            .borrow_mut()
            .retain(|(key, _)| *key != pointer_id);
    }
}

// https://w3c.github.io/event-timing/#increase-interaction-count
fn increase_interaction_count(state: &WindowEventTimingState) {
    // 1. Increase window's user interaction value value by a small number chosen by the user agent.
    state.user_interaction_value.set(state.user_interaction_value.get() + 7);

    // 2. Let interactionCount be window's interactionCount.
    // 3. Set interactionCount to interactionCount + 1.
    state.interaction_count.set(state.interaction_count.get() + 1);
}

// https://w3c.github.io/event-timing/#compute-interactionid
fn compute_interaction_id(vm: &Vm, event: AnyEvent, window: &CppWindow) -> u64 {
    // 1. If event's isTrusted attribute value is false, return 0.
    if !event.core().is_trusted() {
        return 0;
    }

    // 2. Let type be event's type attribute value.
    let r#type = Utf16String::from(event.core().r#type());
    // 3. If type is not one among keyup, compositionstart, input, pointercancel, pointerup, click, or contextmenu,
    //    return 0.
    // AD-HOC: keydown and keypress get an interactionId too, see below.
    if ![
        "keydown",
        "keypress",
        "keyup",
        "compositionstart",
        "input",
        "pointercancel",
        "pointerup",
        "click",
        "contextmenu",
    ]
    .iter()
    .any(|event_type| r#type == *event_type)
    {
        return 0;
    }

    // 4. Let window be event's relevant global object.
    // NB: The window is passed in by the caller.
    let state = window.event_timing_state(vm);

    // 5. Let pendingKeyDowns be window's pending key downs.
    // 6. Let pointerMap be window's pointer interaction value map.
    // 7. Let pendingPointerDowns be window's pending pointer downs.

    // AD-HOC: A keydown gets its interactionId as it is dispatched, not once its keyup is, so that the keypress and a
    //         click that the keydown simulates, which are dispatched before the keyup, can share it. The interaction
    //         is counted here instead of at the keyup. This matches other engines.
    //         Spec issue: https://github.com/w3c/event-timing/issues/153
    if r#type == "keydown" {
        let Some(keyboard_event) = event.downcast::<KeyboardEvent>() else {
            return 0;
        };
        if keyboard_event.is_composing_flag() {
            return 0;
        }
        increase_interaction_count(&state);
        let interaction_id = state.user_interaction_value.get();
        state.last_key_down_interaction_value.set(Some(interaction_id));
        return interaction_id;
    }

    // AD-HOC: A keypress shares the interactionId of the keydown before it.
    //         Spec issue: https://github.com/w3c/event-timing/issues/149
    if r#type == "keypress" {
        return state.last_key_down_interaction_value.get().unwrap_or(0);
    }

    // 8. If type is keyup:
    if r#type == "keyup" {
        let Some(keyboard_event) = event.downcast::<KeyboardEvent>() else {
            return 0;
        };

        // 1. If event's isComposing attribute value is true, return 0.
        if keyboard_event.is_composing_flag() {
            return 0;
        }

        // 2. Let code be event's keyCode attribute value.
        let code = keyboard_event.key_code_value();

        // 3. If pendingKeyDowns[code] does not exist, return 0.
        // 4. Let entry be pendingKeyDowns[code].
        // 9. Remove pendingKeyDowns[code].
        let Some(entry) = state.take_pending_key_down(vm, code) else {
            return 0;
        };

        // 5. Increase interaction count on window.
        // 6. Let interactionId be window's user interaction value value.
        // 7. Set entry's interactionId to interactionId.
        // AD-HOC: The keydown has its interactionId already, see above.
        let interaction_id = entry.interaction_id;

        // AD-HOC: A click that the release of a key simulates, such as that of the space key on a button, comes after
        //         its keyup, and shares the interactionId of that key, even if another key was pressed since. This does
        //         not hand it on once a click took it, such as one that the enter key simulates as it is pressed, but
        //         still does where a click took the interactionId of another key.
        if state.last_click_interaction_value.get() != Some(interaction_id) {
            state.last_key_down_interaction_value.set(Some(interaction_id));
        }

        // 8. Add entry to window's entries to be queued.
        state.entries_to_be_queued.borrow_mut(vm).push(entry);

        // 10. Return interactionId.
        return interaction_id;
    }

    // 9. If type is compositionstart:
    if r#type == "compositionstart" {
        // 1. For each entry in the values of pendingKeyDowns:
        // 2. Clear pendingKeyDowns.
        let mut pending_key_downs = state.pending_key_downs.borrow_mut(vm);
        for (_, entry) in pending_key_downs.drain(..) {
            // NB: The keydown keeps the interactionId it got as it was dispatched, which its keypress shares.

            // 1. Append entry to window's entries to be queued.
            state.entries_to_be_queued.borrow_mut(vm).push(entry);
        }

        // 3. Return 0.
        return 0;
    }

    // 10. If type is input:
    if r#type == "input" {
        // 1. If event is not an instance of InputEvent, return 0.
        // NOTE: This check is done to exclude Events for which the type is input but that are not about modified text
        //       content.
        let Some(input_event) = event.downcast::<InputEvent>() else {
            return 0;
        };

        // 2. If event's isComposing attribute value is false, return 0.
        if !input_event.is_composing_value() {
            return 0;
        }

        // 3. Increase interaction count on window.
        increase_interaction_count(&state);

        // 4. Return window's user interaction value.
        return state.user_interaction_value.get();
    }

    // 11. Otherwise (type is pointercancel, pointerup, click, or contextmenu):
    // 1. Let pointerId be event's pointerId attribute value.
    // AD-HOC: We dispatch click and contextmenu events as MouseEvents rather than PointerEvents, so they have no
    //         pointerId. They come from the mouse, so they use the pointerId of the mouse instead.
    let pointer_id = if let Some(pointer_event) = event.downcast::<PointerEvent>() {
        pointer_event.pointer_id_value()
    } else if MouseEvent::of_event(event).is_some() {
        MOUSE_POINTER_ID
    } else {
        return 0;
    };

    // 2. If type is click:
    if r#type == "click" {
        // AD-HOC: A click that a keydown simulates, which has no pointer, shares the interactionId of that keydown.
        //         This matches other engines.
        //         Spec issue: https://github.com/w3c/event-timing/issues/149
        if pointer_id == NON_POINTER_ID {
            let interaction_id = state.last_key_down_interaction_value.take();
            state.last_click_interaction_value.set(interaction_id);
            return interaction_id.unwrap_or(0);
        }

        // 1. If pointerMap[pointerId] does not exist, return 0.
        // 2. Let value be pointerMap[pointerId].
        let Some(value) = state.pointer_interaction_value(pointer_id) else {
            return 0;
        };

        // 3. Remove pointerMap[pointerId].
        state.remove_pointer_interaction_value(pointer_id);

        // 4. Return value.
        return value;
    }

    // 3. Assert that type is pointerup, pointercancel, or contextmenu.
    assert!(r#type == "pointerup" || r#type == "pointercancel" || r#type == "contextmenu");

    // 4. If pendingPointerDowns[pointerId] does not exist:
    // 5. Let pointerDownEntry be pendingPointerDowns[pointerId].
    // 6. Assert that pointerDownEntry is a PerformanceEventTiming entry.
    // 9. Remove pendingPointerDowns[pointerId].
    let Some(mut pointer_down_entry) = state.take_pending_pointer_down(vm, pointer_id) else {
        // AD-HOC: A keydown since can have moved the user interaction value on, see above, so this returns the
        //         interactionId of the pointer where there is one.
        let user_interaction_value = state
            .pointer_interaction_value(pointer_id)
            .unwrap_or(state.user_interaction_value.get());

        // 1. If type is contextmenu, return window's user interaction value.
        if r#type == "contextmenu" {
            return user_interaction_value;
        }

        // 2. If type is pointerup and window's is contextmenu triggered flag is true:
        if r#type == "pointerup" && state.is_contextmenu_triggered.get() {
            // 1. Set window's is contextmenu triggered flag to false.
            state.is_contextmenu_triggered.set(false);

            // 2. Return window's user interaction value.
            return user_interaction_value;
        }

        // 3. Otherwise, return 0.
        return 0;
    };

    // 7. If type is pointerup or contextmenu:
    if r#type == "pointerup" || r#type == "contextmenu" {
        // 1. Increase interaction count on window.
        increase_interaction_count(&state);

        // 2. Set pointerMap[pointerId] to window's user interaction value.
        state.set_pointer_interaction_value(pointer_id, state.user_interaction_value.get());

        // 3. Set pointerDownEntry's interactionId to pointerMap[pointerId].
        pointer_down_entry.interaction_id = state.user_interaction_value.get();
    }

    // 8. Append pointerDownEntry to window’s entries to be queued.
    state.entries_to_be_queued.borrow_mut(vm).push(pointer_down_entry);

    // 10. If type is contextmenu, set window's is contextmenu triggered to true.
    if r#type == "contextmenu" {
        state.is_contextmenu_triggered.set(true);
    }

    // 11. If type is pointercancel, return 0.
    if r#type == "pointercancel" {
        return 0;
    }

    // 12. Return pointerMap[pointerId].
    state.pointer_interaction_value(pointer_id).unwrap_or(0)
}

// https://w3c.github.io/event-timing/#initialize-event-timing
fn initialize_event_timing(
    vm: &Vm,
    event: AnyEvent,
    window: &CppWindow,
    processing_start: f64,
    interaction_id: u64,
) -> Ref<PerformanceEventTiming> {
    // 1. If the algorithm to determine if event should be considered for Event Timing returns false, then return null.
    // NB: The caller only initializes event timing for an event that is considered for Event Timing.

    // 2. Let timingEntry be a new PerformanceEventTiming object with event's relevant realm.
    // 3. Set timingEntry's name to event's type attribute value.
    // 4. Set timingEntry's entryType to "event".
    // 5. Set timingEntry's startTime to event's timeStamp attribute value.
    // 6. Set timingEntry's processingStart to processingStart.
    // 7. Set timingEntry's cancelable to event's cancelable attribute value.
    // 8. Set timingEntry's interactionId to interactionId.
    // 9. Return timingEntry.
    PerformanceEventTiming::create(
        vm,
        event.core().r#type().into(),
        event.time_stamp_for(&window.relevant_settings_object()),
        processing_start,
        event.core().cancelable(),
        interaction_id,
    )
}

// https://w3c.github.io/event-timing/#finalize-event-timing
fn finalize_event_timing(
    vm: &Vm,
    timing_entry: Ref<PerformanceEventTiming>,
    event: AnyEvent,
    relevant_global: &CppWindow,
    target_node: Option<CppCell>,
    target_selector: Utf16String,
    processing_end: f64,
) {
    // 1. If timingEntry is null, then return.
    // 2. Let relevantGlobal be target's relevant global object.
    // 3. If relevantGlobal does not implement Window, return.
    // NB: The caller has done these steps.
    let state = relevant_global.event_timing_state(vm);

    // 4. Set timingEntry's processingEnd to processingEnd.
    timing_entry.set_processing_end(processing_end);

    // 5. Assert that target implements Node.
    // NOTE: This assertion holds due to the types of events supported by the Event Timing API.
    // NB: Events of these types can also be dispatched at the Window or the Document, which have no element to time.

    // 6. Set timingEntry's eventTarget to target.
    // NOTE: This will set eventTarget to the last event target. So if retargeting occurs, the last target, closest to
    //       the root, will be used.
    timing_entry.set_event_target(vm, target_node);

    // 7. Set timingEntry's targetSelector to the result of running the algorithm to generate a CSS selector with
    //    target as input.
    timing_entry.set_target_selector(state.share_target_selector(target_selector));

    // 8. If event's type attribute value is pointerdown:
    let r#type = Utf16String::from(event.core().r#type());
    if r#type == "pointerdown" {
        // 1. Let pendingPointerDowns be relevantGlobal's pending pointer downs.
        // 2. Let pointerId be event's pointerId.
        let pointer_id = event
            .downcast::<PointerEvent>()
            .map_or(0, |pointer_event| pointer_event.pointer_id_value());

        // 3. If pendingPointerDowns[pointerId] exists:
        // 4. Set pendingPointerDowns[pointerId] to timingEntry.
        if let Some(previous_pointer_down_entry) =
            state.replace_pending_pointer_down(vm, pointer_id, timing_entry.to_pending())
        {
            // 1. Let previousPointerDownEntry be pendingPointerDowns[pointerId].
            // 2. Add previousPointerDownEntry to relevantGlobal's entries to be queued.
            state
                .entries_to_be_queued
                .borrow_mut(vm)
                .push(previous_pointer_down_entry);
        }

        // 5. Set relevantGlobal's is contextmenu triggered to false.
        state.is_contextmenu_triggered.set(false);
    }
    // 9. Otherwise, if event's type attribute value is keydown:
    else if r#type == "keydown"
        && let Some(keyboard_event) = event.downcast::<KeyboardEvent>()
    {
        // 1. If event's isComposing attribute value is true:
        if keyboard_event.is_composing_flag() {
            // 1. Append timingEntry to relevantGlobal's entries to be queued.
            state
                .entries_to_be_queued
                .borrow_mut(vm)
                .push(timing_entry.to_pending());

            // 2. Return.
            return;
        }

        // 2. Let pendingKeyDowns be relevantGlobal's pending key downs.
        // 3. Let code be event's keyCode attribute value.
        let code = keyboard_event.key_code_value();

        // 4. If pendingKeyDowns[code] exists:
        // 5. Set pendingKeyDowns[code] to timingEntry.
        if let Some(previous_key_down_entry) = state.replace_pending_key_down(vm, code, timing_entry.to_pending()) {
            // 1. Let previousKeyDownEntry be pendingKeyDowns[code].
            // 2. If code is not 229:
            //    1. Increase relevantGlobal's user interaction value value by a small number chosen by the user agent.
            //    2. Set previousKeyDownEntry's interactionId to relevantGlobal's user interaction value.
            // AD-HOC: Each keydown gets its own interactionId as it is dispatched, see compute interactionId.

            // 3. Add previousKeyDownEntry to relevantGlobal's entries to be queued.
            state.entries_to_be_queued.borrow_mut(vm).push(previous_key_down_entry);
        }
    }
    // 10. Otherwise:
    else {
        // 1. Append timingEntry to relevantGlobal's entries to be queued.
        state
            .entries_to_be_queued
            .borrow_mut(vm)
            .push(timing_entry.to_pending());
    }

    // AD-HOC: The duration of the entry is set by the next rendering update, which is asked for here in case nothing
    //         else asks for one.
    relevant_global.page_client().request_frame();
}

/// A list of pending entries, which window's entries to be queued, pending key downs and pending pointer downs are.
trait HoldsPendingEventTiming {
    fn timing_entry(&self) -> &PendingEventTiming;
    fn timing_entry_mut(&mut self) -> &mut PendingEventTiming;
}

impl HoldsPendingEventTiming for PendingEventTiming {
    fn timing_entry(&self) -> &PendingEventTiming {
        self
    }

    fn timing_entry_mut(&mut self) -> &mut PendingEventTiming {
        self
    }
}

impl<Key> HoldsPendingEventTiming for (Key, PendingEventTiming) {
    fn timing_entry(&self) -> &PendingEventTiming {
        &self.1
    }

    fn timing_entry_mut(&mut self) -> &mut PendingEventTiming {
        &mut self.1
    }
}

// https://w3c.github.io/event-timing/#set-event-timing-entry-duration
// NB: timingEntry is the entry at `index` of `entries`, where it stays, so that the event target it holds stays traced.
fn set_event_timing_entry_duration<E: HoldsPendingEventTiming>(
    vm: &Vm,
    window: &CppWindow,
    state: &WindowEventTimingStateRef,
    entries: &GcRefCell<Vec<E>>,
    index: usize,
    rendering_timestamp: f64,
    first_input_candidate: Option<u64>,
) {
    let (name, interaction_id, dispatch_order) = {
        let mut entries = entries.borrow_mut(vm);
        let timing_entry = entries[index].timing_entry_mut();

        // 1. If timingEntry's duration attribute value is nonzero, return.
        // AD-HOC: A duration that rounds to zero is a duration that has been set all the same. Otherwise, a pending
        //         pointerdown or keydown entry would be given a duration again by every later rendering update until
        //         its duration rounds to a nonzero value, and its event would be counted in eventCounts each time.
        if timing_entry.duration.is_some() {
            return;
        }

        // 2. Let start be timingEntry's startTime attribute value.
        let start = timing_entry.start_time;

        // 3. Set timingEntry's duration to a DOMHighResTimeStamp resulting from renderingTimestamp - start, with
        //    granularity of 8ms or less.
        timing_entry.duration = Some(((rendering_timestamp - start) / 8.0).round() * 8.0);

        // 4. Let name be timingEntry's name attribute value.
        (
            timing_entry.name.clone(),
            timing_entry.interaction_id,
            timing_entry.dispatch_order,
        )
    };

    // 5. Perform the following steps to update the event counts:
    // 1. Let eventCounts be window's eventCounts.
    // 2. Assert that eventCounts contains name.
    // 3. Set eventCounts[name] to eventCounts[name] + 1.
    state.event_counts(vm).increment(&name);

    // 6. If window's has dispatched input event is false, and timingEntry's interactionId is not 0, run the following
    //    steps:
    if !state.has_dispatched_input_event.get() && interaction_id != 0 && first_input_candidate == Some(dispatch_order) {
        // 1. Let firstInputEntry be a copy of timingEntry.
        // 2. Set firstInputEntry's entryType to "first-input".
        let first_input_entry =
            AnyPerformanceEntry::PerformanceEventTiming(PerformanceEventTiming::create_from_pending(
                vm,
                entries.borrow()[index].timing_entry(),
                Utf16String::from_utf8("first-input"),
            ));

        // 3. Queue firstInputEntry.
        let timeline = PerformanceTimeline::of(vm, window.realm());
        timeline.queue_performance_entry(vm, &first_input_entry);
        timeline.add_performance_entry(vm, &first_input_entry, true);

        // 4. Set window's has dispatched input event to true.
        state.has_dispatched_input_event.set(true);
    }
}

/// Whether dispatching the pending Event Timing entries would deliver anything to script: an entry it would queue, or
/// the duration and event count of a pending pointerdown or keydown it would set.
pub(crate) fn has_pending_event_timing_entries(vm: &Vm, window: &CppWindow) -> bool {
    let state = window.event_timing_state(vm);
    if !state.entries_to_be_queued.borrow().is_empty() {
        return true;
    }
    state
        .pending_pointer_downs
        .borrow()
        .iter()
        .any(|(_, entry)| entry.duration.is_none())
        || state
            .pending_key_downs
            .borrow()
            .iter()
            .any(|(_, entry)| entry.duration.is_none())
}

// https://w3c.github.io/event-timing/#dispatch-pending-event-timing-entries
pub(crate) fn dispatch_pending_event_timing_entries(vm: &Vm, window: &CppWindow) {
    // 1. Let window be doc's relevant global object.
    let state = window.event_timing_state(vm);

    // OPTIMIZATION: There is nothing to do while no event has been timed.
    if state.entries_to_be_queued.borrow().is_empty()
        && state.pending_pointer_downs.borrow().is_empty()
        && state.pending_key_downs.borrow().is_empty()
    {
        return;
    }

    // 2. Let renderingTimestamp be the current high resolution time.
    let rendering_timestamp = window.relevant_settings_object().current_high_resolution_time();

    // AD-HOC: A keydown shares its interactionId with the keypress that follows it, see compute interactionId, and a
    //         keydown is handled after the keypress here, both as a pending keydown and as an entry queued by its
    //         keyup. So the first-input entry is a copy of the earliest entry with an interactionId that gets its
    //         duration in this update, rather than of the first one handled.
    let first_input_candidate = if state.has_dispatched_input_event.get() {
        None
    } else {
        let entries_to_be_queued = state.entries_to_be_queued.borrow();
        let pending_key_downs = state.pending_key_downs.borrow();
        entries_to_be_queued
            .iter()
            .chain(pending_key_downs.iter().map(|(_, entry)| entry))
            .filter(|entry| entry.duration.is_none() && entry.interaction_id != 0)
            .min_by(|lhs, rhs| {
                // NB: Entries can have the same coarsened startTime, so those break ties by dispatch order.
                lhs.start_time
                    .total_cmp(&rhs.start_time)
                    .then_with(|| lhs.dispatch_order.cmp(&rhs.dispatch_order))
            })
            .map(|entry| entry.dispatch_order)
    };

    let timeline = PerformanceTimeline::of(vm, window.realm());
    let event_entry_type = Utf16String::from_utf8("event");
    // NB: No script runs while the entries are dispatched, so this does not change meanwhile.
    let event_entries_are_observed = timeline.has_registered_performance_observer_for(&event_entry_type);

    // 3. For each timingEntry in window's entries to be queued:
    // NB: Nothing adds to the entries to be queued while they are dispatched.
    let entries_to_be_queued_count = state.entries_to_be_queued.borrow().len();
    for index in 0..entries_to_be_queued_count {
        // 1. Set event timing entry duration passing timingEntry, window, and renderingTimestamp.
        set_event_timing_entry_duration(
            vm,
            window,
            &state,
            &state.entries_to_be_queued,
            index,
            rendering_timestamp,
            first_input_candidate,
        );

        // 2. If timingEntry's duration attribute value is greater than or equal to 16, then queue timingEntry.
        let duration = state.entries_to_be_queued.borrow()[index]
            .duration
            .expect("setting the event timing entry duration sets it");
        if duration < 16.0 {
            continue;
        }

        // OPTIMIZATION: Without an observer of "event" entries, queuing an entry only adds it to the performance entry
        //               buffer, which takes no entry shorter than the default duration threshold, and none once it is
        //               full. So such an entry is made only where the buffer takes it, and otherwise this only does
        //               what adding it does to the buffer: determining whether it is full.
        if !event_entries_are_observed
            && (timeline.determine_if_performance_entry_buffer_is_full(vm, &event_entry_type)
                || duration < DEFAULT_DURATION_THRESHOLD)
        {
            continue;
        }
        let entry = AnyPerformanceEntry::PerformanceEventTiming(PerformanceEventTiming::create_from_pending(
            vm,
            &state.entries_to_be_queued.borrow()[index],
            event_entry_type.clone(),
        ));
        timeline.queue_performance_entry(vm, &entry);
        timeline.add_performance_entry(vm, &entry, true);
    }

    // 4. Set window's entries to be queued to an empty list.
    state
        .entries_to_be_queued
        .borrow_mut(vm)
        .drain(..entries_to_be_queued_count)
        .for_each(drop);

    // 5. For each pendingPointerDownEntry in the values from window's pending pointer downs:
    let pending_pointer_down_count = state.pending_pointer_downs.borrow().len();
    for index in 0..pending_pointer_down_count {
        // 1. Set event timing entry duration passing pendingPointerDownEntry, window, and renderingTimestamp.
        set_event_timing_entry_duration(
            vm,
            window,
            &state,
            &state.pending_pointer_downs,
            index,
            rendering_timestamp,
            first_input_candidate,
        );
    }

    // 6. For each pendingKeyDownEntry in the values from window's pending key downs:
    let pending_key_down_count = state.pending_key_downs.borrow().len();
    for index in 0..pending_key_down_count {
        // 1. Set event timing entry duration passing pendingKeyDownEntry, window, and renderingTimestamp.
        set_event_timing_entry_duration(
            vm,
            window,
            &state,
            &state.pending_key_downs,
            index,
            rendering_timestamp,
            first_input_candidate,
        );
    }
}

/// Steps 1 and 2 of the event timing modifications of dispatch for `event`, whose target's relevant global object is
/// `window`, for the dispatch in libweb_rust: answers the timing entry, if any.
/// https://w3c.github.io/event-timing/#sec-modifications-DOM
pub(crate) fn initialize_event_timing_of_dispatch(
    event: &EventCell,
    window: &EventTargetCell,
) -> Option<EventTimingEntry> {
    let vm = Vm::of_this_thread();
    let event = AnyEvent::of_cell(event);
    let window = CppWindow::of_event_target(on_main_thread(vm), window)?;
    let processing_start = window.relevant_settings_object().current_high_resolution_time();

    // 1. Let interactionId be the result of computing interactionId given event.
    let interaction_id = compute_interaction_id(vm, event, &window);

    // 2. Let timingEntry be the result of initializing event timing given event, the current high resolution time, and
    //    interactionId.
    let timing_entry = initialize_event_timing(vm, event, &window, processing_start, interaction_id);
    // SAFETY: The entry is a live PerformanceEventTiming.
    Some(unsafe { EventTimingEntry::from_cell(timing_entry.as_non_null().cast()) })
}

/// Finalizes event timing for `timing_entry`, `event` and `target`, whose relevant global object is the Window
/// `relevant_global`, at the current high resolution time of the Window `clock_window`, for the dispatch in libweb_rust.
/// https://w3c.github.io/event-timing/#finalize-event-timing
pub(crate) fn finalize_event_timing_of_dispatch(
    timing_entry: EventTimingEntry,
    event: &EventCell,
    relevant_global: &EventTargetCell,
    target: &EventTargetCell,
    clock_window: &EventTargetCell,
) {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let (Some(relevant_global), Some(clock_window)) = (
        CppWindow::of_event_target(cx, relevant_global),
        CppWindow::of_event_target(cx, clock_window),
    ) else {
        return;
    };
    let processing_end = clock_window.relevant_settings_object().current_high_resolution_time();
    let target_node = dom_bindings::event_target_is_node(cx, target).then(|| {
        // SAFETY: The target is a live cell of LibWeb's C++ code.
        unsafe { CppCell::from_raw(core::ptr::from_ref(target).cast_mut().cast()) }
    });
    // SAFETY: The entry is a live PerformanceEventTiming, see EventTimingEntry::from_cell().
    let timing_entry: Ref<PerformanceEventTiming> = unsafe { cell_from_abi(timing_entry.cell().as_ptr()) };
    finalize_event_timing(
        vm,
        timing_entry,
        AnyEvent::of_cell(event),
        &relevant_global,
        target_node,
        dom_bindings::generate_a_css_selector(cx, target),
        processing_end,
    );
}
