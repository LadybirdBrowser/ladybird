/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The core of an event, which C++ reads and writes in place.
//! https://dom.spec.whatwg.org/#interface-event

use core::alloc::Layout;
use core::cell::Cell;
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::mem::offset_of;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::visitor::EdgeStores;
use libsnapshot_rust::Snapshot;
use libsnapshot_rust::field::AtRest;

use super::direct_getters::{Field, FieldKind, member};
use super::event_target::EventTargetMember;
use super::event_target::EventTargetRef;
use super::node_ref::NodeRef;
use super::raw_buffer::{RawBuffer, reallocate};
use super::strings::FlyStringField;
use crate::stage::MainThread;
use crate::stage::OnMainThread;

/// Where the cell of an event holds its core, in bytes from its start, which the bindings assert.
pub const EVENT_CORE_OFFSET: usize = 24;
/// The values of the eventPhase attribute, which C++ names DOM::Event::Phase.
/// https://dom.spec.whatwg.org/#dom-event-eventphase
pub const EVENT_PHASE_NONE: u8 = 0;
pub const EVENT_PHASE_CAPTURING: u8 = 1;
pub const EVENT_PHASE_AT_TARGET: u8 = 2;
pub const EVENT_PHASE_BUBBLING: u8 = 3;

/// The cell of an event, which C++ sees as a DOM::Event.
#[repr(C)]
pub struct EventCell {
    // NB: The cell's state changes behind shared references to it, see NodeCell.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: The collector owns the cell, which stays on the main thread.
    _owned_by_heap: PhantomData<(*mut u8, PhantomPinned)>,
}

/// An item of an event's path, laid out as C++ reads it, which only Rust writes.
/// https://dom.spec.whatwg.org/#event-path-item
#[derive(Trace)]
#[repr(C)]
pub struct EventPathItem {
    /// https://dom.spec.whatwg.org/#event-path-item-invocation-target
    invocation_target: EventTargetMember,
    /// https://dom.spec.whatwg.org/#event-path-item-shadow-adjusted-target
    shadow_adjusted_target: EventTargetMember,
    /// https://dom.spec.whatwg.org/#event-path-item-relatedtarget
    related_target: EventTargetMember,
    /// https://dom.spec.whatwg.org/#event-path-item-invocation-target-in-shadow-tree
    invocation_target_in_shadow_tree: Cell<bool>,
    /// https://dom.spec.whatwg.org/#event-path-item-root-of-closed-tree
    root_of_closed_tree: Cell<bool>,
    /// https://dom.spec.whatwg.org/#event-path-item-slot-in-closed-tree
    slot_in_closed_tree: Cell<bool>,
}

impl EventPathItem {
    #[inline(always)]
    pub(super) fn new(
        invocation_target: EventTargetRef,
        shadow_adjusted_target: Option<EventTargetRef>,
        related_target: Option<EventTargetRef>,
        invocation_target_in_shadow_tree: bool,
        root_of_closed_tree: bool,
        slot_in_closed_tree: bool,
    ) -> Self {
        Self {
            invocation_target: EventTargetMember::new(Some(invocation_target)),
            shadow_adjusted_target: EventTargetMember::new(shadow_adjusted_target),
            related_target: EventTargetMember::new(related_target),
            invocation_target_in_shadow_tree: Cell::new(invocation_target_in_shadow_tree),
            root_of_closed_tree: Cell::new(root_of_closed_tree),
            slot_in_closed_tree: Cell::new(slot_in_closed_tree),
        }
    }

    /// # Safety
    ///
    /// The path that holds the item must keep the targets it names alive, which it does for as long as its event does.
    #[inline(always)]
    pub(super) unsafe fn invocation_target(&self) -> EventTargetRef {
        // SAFETY: Guaranteed by the caller, and an item always has an invocation target.
        unsafe { EventTargetRef::from_member(&self.invocation_target) }.expect("an event path item has a target")
    }

    /// # Safety
    ///
    /// See [`EventPathItem::invocation_target`].
    #[inline(always)]
    pub(super) unsafe fn shadow_adjusted_target(&self) -> Option<EventTargetRef> {
        // SAFETY: Guaranteed by the caller.
        unsafe { EventTargetRef::from_member(&self.shadow_adjusted_target) }
    }

    #[inline(always)]
    pub(super) fn has_shadow_adjusted_target(&self) -> bool {
        self.shadow_adjusted_target.is_some()
    }

    /// # Safety
    ///
    /// See [`EventPathItem::invocation_target`].
    #[inline(always)]
    pub(super) unsafe fn related_target(&self) -> Option<EventTargetRef> {
        // SAFETY: Guaranteed by the caller.
        unsafe { EventTargetRef::from_member(&self.related_target) }
    }

    #[inline(always)]
    pub(super) fn invocation_target_in_shadow_tree(&self) -> bool {
        self.invocation_target_in_shadow_tree.get()
    }

    #[inline(always)]
    pub(super) fn root_of_closed_tree(&self) -> bool {
        self.root_of_closed_tree.get()
    }

    #[inline(always)]
    pub(super) fn slot_in_closed_tree(&self) -> bool {
        self.slot_in_closed_tree.get()
    }
}

/// The path of an event, as its core holds it: its items, and the touch target list of each, in buffers that Rust
/// allocates as dispatch appends to the path and frees as it empties it, and that the event traces in place. Each item
/// has the same number of touch targets, as many as the event's touch target list had as dispatch began, and the touch
/// targets of item `i` are `touch_target_count` after one another, from `i * touch_target_count` on.
/// https://dom.spec.whatwg.org/#event-path
#[repr(C)]
pub struct EventPath {
    items: Cell<*mut EventPathItem>,
    size: Cell<u32>,
    capacity: Cell<u32>,
    touch_targets: Cell<*mut EventTargetMember>,
    touch_target_count: Cell<u32>,
    /// The kind of the event whose core holds the path, which is here and not in EventCore because it fits in the
    /// padding after the touch target count, which keeps every event 8 bytes smaller.
    event_kind: EventKind,
    /// Also in the padding. A synthetic click may carry an input time from before its own document existed.
    use_current_document_timing: Cell<bool>,
    /// Also in the padding. The event of a page that was saved has its timeStamp in place of the time of its creation,
    /// which was one of another clock.
    has_time_stamp_of_loaded_page: Cell<bool>,
}

// SAFETY: Visits the targets of every item of the path, and every touch target of it, in place.
unsafe impl Trace for EventPath {
    #[inline]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: The buffer holds `touch_target_count` touch targets for each item, which only Rust writes.
        let touch_targets = unsafe {
            ak::slice_from_raw_parts(
                self.touch_targets.get(),
                self.size.get() as usize * self.touch_target_count.get() as usize,
            )
        };
        // SAFETY: The event owns both buffers, which only dispatch writes, grows and frees, never a finalizer or sweep
        //         callback.
        unsafe {
            visitor.visit_owned_slots(self.items());
            visitor.visit_owned_slots(touch_targets);
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: append() is all that puts targets into the buffers, and records it.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl EventPath {
    fn new(event_kind: EventKind) -> Self {
        Self {
            items: Cell::new(core::ptr::null_mut()),
            size: Cell::new(0),
            capacity: Cell::new(0),
            touch_targets: Cell::new(core::ptr::null_mut()),
            touch_target_count: Cell::new(0),
            event_kind,
            use_current_document_timing: Cell::new(false),
            has_time_stamp_of_loaded_page: Cell::new(false),
        }
    }

    /// NB: The bindings know the interface of the event, and so its kind, see EventCore::set_kind().
    fn of_event_of_loaded_page() -> Self {
        Self {
            has_time_stamp_of_loaded_page: Cell::new(true),
            ..Self::new(EventKind::Other)
        }
    }

    /// The items, as they are when asked, for as long as the path is borrowed, during which nothing may call into C++.
    #[inline(always)]
    pub(super) fn items(&self) -> &[EventPathItem] {
        // SAFETY: The buffer holds `size` items, which only Rust writes, and frees only as it empties the path.
        unsafe { ak::slice_from_raw_parts(self.items.get(), self.size.get() as usize) }
    }

    /// The item at `index`, if the path still has that many, which an event dispatched again from one of its own
    /// listeners by C++ may not.
    #[inline(always)]
    pub(super) fn item(&self, index: usize) -> Option<&EventPathItem> {
        self.items().get(index)
    }

    #[inline(always)]
    pub(super) fn touch_target_count(&self) -> usize {
        self.touch_target_count.get() as usize
    }

    /// The touch target list of the item at `index`.
    pub(super) fn touch_targets(&self, index: usize) -> &[EventTargetMember] {
        let count = self.touch_target_count();
        if count == 0 || index >= self.items().len() {
            return &[];
        }
        // SAFETY: The buffer holds `count` touch targets for each of the `size` items.
        unsafe { ak::slice_from_raw_parts(self.touch_targets.get().add(index * count), count) }
    }

    /// Starts a path whose items each have `touch_target_count` touch targets.
    pub(super) fn begin(&self, touch_target_count: usize) {
        assert!(self.size.get() == 0, "an event's path is empty as its dispatch begins");
        self.touch_target_count
            .set(u32::try_from(touch_target_count).expect("a touch target list is never that long"));
    }

    /// Appends an item, and its touch target list, whose length is the path's touch target count.
    #[inline(always)]
    pub(super) fn append(
        &self,
        item: EventPathItem,
        touch_targets: impl ExactSizeIterator<Item = Option<EventTargetRef>>,
    ) {
        let size = self.size.get() as usize;
        if size == self.capacity.get() as usize {
            self.grow();
        }
        let count = self.touch_target_count();
        assert_eq!(touch_targets.len(), count);
        // SAFETY: The buffers have room for the item and its touch targets past the `size` items it holds.
        unsafe {
            self.items.get().add(size).write(item);
            for (index, touch_target) in touch_targets.enumerate() {
                self.touch_targets
                    .get()
                    .add(size * count + index)
                    .write(EventTargetMember::new(touch_target));
            }
        }
        // SAFETY: A path in the heap is in a live event of the heap of this thread, as it is borrowed.
        unsafe { libgc_api::member::remember(self) };
        // NB: The item counts, and so the event traces it, only once it is written.
        self.size.set(size as u32 + 1);
    }

    #[cold]
    fn grow(&self) {
        let capacity = self.capacity.get() as usize;
        let new_capacity = if capacity == 0 { 16 } else { capacity * 2 };
        let count = self.touch_target_count();
        // SAFETY: The buffers were allocated with the layouts of `capacity` items, and `capacity * count` touch targets,
        //         or are null where `capacity` is 0. Neither layout is zero-sized.
        unsafe {
            self.items.set(reallocate(self.items.get(), capacity, new_capacity));
            if count != 0 {
                self.touch_targets.set(reallocate(
                    self.touch_targets.get(),
                    capacity * count,
                    new_capacity * count,
                ));
            }
        }
        self.capacity
            .set(u32::try_from(new_capacity).expect("an event path is never that long"));
    }

    /// Empties the path, and frees its buffers.
    pub(super) fn clear(&self) {
        let capacity = self.capacity.get() as usize;
        let count = self.touch_target_count();
        self.size.set(0);
        self.capacity.set(0);
        self.touch_target_count.set(0);
        // SAFETY: The buffers were allocated with these layouts, and nothing reads them now that the path is empty.
        unsafe {
            if capacity != 0 {
                std::alloc::dealloc(
                    self.items.get().cast(),
                    Layout::array::<EventPathItem>(capacity).unwrap(),
                );
                if count != 0 {
                    std::alloc::dealloc(
                        self.touch_targets.get().cast(),
                        Layout::array::<EventTargetMember>(capacity * count).unwrap(),
                    );
                }
            }
        }
        self.items.set(core::ptr::null_mut());
        self.touch_targets.set(core::ptr::null_mut());
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// Neither MouseEvent nor PointerEvent.
    Other,
    /// MouseEvent, and not PointerEvent.
    MouseEvent,
    /// PointerEvent, which inherits from MouseEvent.
    PointerEvent,
}

/// https://dom.spec.whatwg.org/#event-touch-target-list
#[repr(transparent)]
pub struct TouchTargetList(RawBuffer<EventTargetMember>);

impl AtRest for TouchTargetList {
    fn is_at_rest(&self) -> bool {
        self.0.len() == 0
    }
}

// SAFETY: Visits every touch target in place.
unsafe impl Trace for TouchTargetList {
    #[inline]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: The event owns the buffer, which no finalizer or sweep callback of another cell touches.
        unsafe { visitor.visit_owned_slots(self.0.as_slice()) };
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: set() is all that puts targets into the buffer, and records it.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl TouchTargetList {
    #[inline(always)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// # Safety
    ///
    /// Nothing may set the list while the slice is borrowed.
    #[inline(always)]
    pub(super) unsafe fn as_slice(&self) -> &[EventTargetMember] {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.0.as_slice() }
    }

    pub(super) fn set(&self, touch_targets: impl ExactSizeIterator<Item = Option<EventTargetRef>>) {
        let count = touch_targets.len();
        // SAFETY: A list in the heap is in a live event of the heap of this thread, as it is borrowed.
        unsafe { libgc_api::member::remember(self) };
        self.0.clear();
        self.0.reserve(count, 0);
        for (index, touch_target) in touch_targets.enumerate() {
            // SAFETY: The buffer has room for `count` touch targets.
            unsafe { self.0.as_ptr().add(index).write(EventTargetMember::new(touch_target)) };
        }
        // SAFETY: The first `count` touch targets are written.
        unsafe { self.0.set_len(count) };
    }
}

/// https://dom.spec.whatwg.org/#concept-event
#[derive(Snapshot, Trace)]
#[repr(C)]
pub struct EventCore {
    /// https://dom.spec.whatwg.org/#event-target
    #[snapshot("target")]
    target: EventTargetMember,
    /// https://dom.spec.whatwg.org/#event-relatedtarget
    #[snapshot("relatedTarget")]
    related_target: EventTargetMember,
    /// https://dom.spec.whatwg.org/#dom-event-currenttarget
    #[snapshot(waits_for = "an event that is dispatched", init = EventTargetMember::null())]
    current_target: EventTargetMember,
    /// One of the EVENT_PHASE_* values.
    /// https://dom.spec.whatwg.org/#dom-event-eventphase
    #[snapshot(waits_for = "an event that is dispatched")]
    event_phase: Cell<u8>,
    /// https://dom.spec.whatwg.org/#dom-event-bubbles
    #[snapshot("bubbles")]
    bubbles: Cell<bool>,
    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    #[snapshot("cancelable")]
    cancelable: Cell<bool>,
    /// https://dom.spec.whatwg.org/#stop-propagation-flag
    #[snapshot("stop propagation flag")]
    stop_propagation: Cell<bool>,
    /// https://dom.spec.whatwg.org/#stop-immediate-propagation-flag
    #[snapshot("stop immediate propagation flag")]
    stop_immediate_propagation: Cell<bool>,
    /// https://dom.spec.whatwg.org/#canceled-flag
    #[snapshot("canceled flag")]
    canceled: Cell<bool>,
    /// https://dom.spec.whatwg.org/#in-passive-listener-flag
    #[snapshot(waits_for = "an event that is dispatched")]
    in_passive_listener: Cell<bool>,
    /// https://dom.spec.whatwg.org/#composed-flag
    #[snapshot("composed flag")]
    composed: Cell<bool>,
    /// https://dom.spec.whatwg.org/#initialized-flag
    #[snapshot("initialized flag")]
    initialized: Cell<bool>,
    /// https://dom.spec.whatwg.org/#dispatch-flag
    #[snapshot(waits_for = "an event that is dispatched")]
    dispatch: Cell<bool>,
    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    #[snapshot("isTrusted")]
    is_trusted: Cell<bool>,
    /// Whether only the listeners of one wrapper world see the event.
    #[snapshot(waits_for = "an event for one wrapper world")]
    is_for_one_world: Cell<bool>,
    /// https://dom.spec.whatwg.org/#event-path
    #[snapshot(made_again = "by a dispatch, during which no page is saved", init = EventPath::of_event_of_loaded_page())]
    path: EventPath,
    /// https://dom.spec.whatwg.org/#dom-event-type
    #[gc(untraced)]
    #[snapshot("type")]
    r#type: FlyStringField,
    /// https://dom.spec.whatwg.org/#event-touch-target-list
    #[snapshot(waits_for = "an event of touches", init = TouchTargetList(RawBuffer::new()))]
    touch_target_list: TouchTargetList,
}

impl Drop for EventCore {
    fn drop(&mut self) {
        self.path.clear();
        self.touch_target_list.0.free();
        // SAFETY: The field holds a live string, which nothing reads after this.
        drop(unsafe { self.r#type.take() });
    }
}

impl EventCore {
    pub const CURRENT_TARGET_GETTER: Field = member(offset_of!(EventCore, current_target));
    pub const EVENT_TARGET_GETTER: Field = member(offset_of!(EventCore, target));
    pub const EVENT_PHASE_GETTER: Field = Field::new(offset_of!(EventCore, event_phase), FieldKind::Uint8);
    pub const CANCEL_BUBBLE_GETTER: Field = Field::flag(offset_of!(EventCore, stop_propagation), 1);
    pub const BUBBLES_GETTER: Field = Field::flag(offset_of!(EventCore, bubbles), 1);
    pub const CANCELABLE_GETTER: Field = Field::flag(offset_of!(EventCore, cancelable), 1);
    pub const DEFAULT_PREVENTED_GETTER: Field = Field::flag(offset_of!(EventCore, canceled), 1);
    pub const COMPOSED_GETTER: Field = Field::flag(offset_of!(EventCore, composed), 1);
    pub const IS_TRUSTED_GETTER: Field = Field::flag(offset_of!(EventCore, is_trusted), 1);

    pub fn new(kind: EventKind, r#type: ak::Utf16FlyString, bubbles: bool, cancelable: bool, composed: bool) -> Self {
        Self {
            target: EventTargetMember::null(),
            related_target: EventTargetMember::null(),
            current_target: EventTargetMember::null(),
            event_phase: Cell::new(EVENT_PHASE_NONE),
            bubbles: Cell::new(bubbles),
            cancelable: Cell::new(cancelable),
            stop_propagation: Cell::new(false),
            stop_immediate_propagation: Cell::new(false),
            canceled: Cell::new(false),
            in_passive_listener: Cell::new(false),
            composed: Cell::new(composed),
            initialized: Cell::new(false),
            dispatch: Cell::new(false),
            is_trusted: Cell::new(false),
            is_for_one_world: Cell::new(false),
            path: EventPath::new(kind),
            r#type: FlyStringField::from_owned(r#type),
            touch_target_list: TouchTargetList(RawBuffer::new()),
        }
    }

    pub fn r#type(&self) -> ak::Utf16FlyString {
        self.r#type.to_fly_string()
    }

    /// The raw word of the interned string of the type attribute value.
    #[inline(always)]
    pub(super) fn type_raw(&self) -> usize {
        self.r#type.raw_identity()
    }

    pub fn set_type(&self, r#type: ak::Utf16FlyString) {
        // SAFETY: The field holds a live string, whose code units no caller of type_raw() borrows.
        drop(unsafe { self.r#type.replace(r#type) });
    }

    #[inline(always)]
    pub(super) fn touch_target_list(&self) -> &TouchTargetList {
        &self.touch_target_list
    }

    #[inline(always)]
    pub fn kind(&self) -> EventKind {
        self.path.event_kind
    }

    /// For the bindings, which make the event of a page that is loaded without a kind.
    pub fn set_kind(&mut self, kind: EventKind) {
        self.path.event_kind = kind;
    }

    pub fn has_time_stamp_of_loaded_page(&self) -> bool {
        self.path.has_time_stamp_of_loaded_page.get()
    }

    /// For an event that was made with the creation time of `original`.
    pub fn read_creation_time_as_that_of(&self, original: &EventCore) {
        let has_time_stamp = original.has_time_stamp_of_loaded_page();
        self.path.has_time_stamp_of_loaded_page.set(has_time_stamp);
    }

    pub fn use_current_document_timing(&self) {
        self.path.use_current_document_timing.set(true);
    }

    pub fn uses_current_document_timing(&self) -> bool {
        self.path.use_current_document_timing.get()
    }

    #[inline(always)]
    pub fn set_bubbles(&self, bubbles: bool) {
        self.bubbles.set(bubbles);
    }

    #[inline(always)]
    pub fn set_cancelable(&self, cancelable: bool) {
        self.cancelable.set(cancelable);
    }

    #[inline(always)]
    pub fn set_composed(&self, composed: bool) {
        self.composed.set(composed);
    }

    #[inline(always)]
    pub fn unset_canceled(&self) {
        self.canceled.set(false);
    }

    /// # Safety
    ///
    /// The event's cell must be alive, which keeps its targets alive.
    #[inline(always)]
    pub(super) unsafe fn target(&self) -> Option<EventTargetRef> {
        // SAFETY: Guaranteed by the caller.
        unsafe { EventTargetRef::from_member(&self.target) }
    }

    #[inline(always)]
    pub(super) fn set_target(&self, target: Option<EventTargetRef>) {
        self.target.set(target);
    }

    /// # Safety
    ///
    /// See [`EventCore::target`].
    #[inline(always)]
    pub(super) unsafe fn related_target(&self) -> Option<EventTargetRef> {
        // SAFETY: Guaranteed by the caller.
        unsafe { EventTargetRef::from_member(&self.related_target) }
    }

    #[inline(always)]
    pub(super) fn set_related_target(&self, related_target: Option<EventTargetRef>) {
        self.related_target.set(related_target);
    }

    /// # Safety
    ///
    /// See [`EventCore::target`].
    #[inline(always)]
    pub(super) unsafe fn current_target(&self) -> Option<EventTargetRef> {
        // SAFETY: Guaranteed by the caller.
        unsafe { EventTargetRef::from_member(&self.current_target) }
    }

    #[inline(always)]
    pub(super) fn set_current_target(&self, current_target: Option<EventTargetRef>) {
        self.current_target.set(current_target);
    }

    #[inline(always)]
    pub(super) fn set_event_phase(&self, event_phase: u8) {
        self.event_phase.set(event_phase);
    }

    #[inline(always)]
    pub fn event_phase(&self) -> u8 {
        self.event_phase.get()
    }

    #[inline(always)]
    pub fn bubbles(&self) -> bool {
        self.bubbles.get()
    }

    #[inline(always)]
    pub fn cancelable(&self) -> bool {
        self.cancelable.get()
    }

    #[inline(always)]
    pub fn stop_propagation(&self) -> bool {
        self.stop_propagation.get()
    }

    #[inline(always)]
    pub(super) fn stop_immediate_propagation(&self) -> bool {
        self.stop_immediate_propagation.get()
    }

    #[inline(always)]
    pub fn canceled(&self) -> bool {
        self.canceled.get()
    }

    #[inline(always)]
    pub fn composed(&self) -> bool {
        self.composed.get()
    }

    #[inline(always)]
    pub fn is_trusted(&self) -> bool {
        self.is_trusted.get()
    }

    #[inline(always)]
    pub(super) fn is_for_one_world(&self) -> bool {
        self.is_for_one_world.get()
    }

    #[inline(always)]
    pub fn set_is_trusted(&self, is_trusted: bool) {
        self.is_trusted.set(is_trusted);
    }

    #[inline(always)]
    pub fn initialized(&self) -> bool {
        self.initialized.get()
    }

    #[inline(always)]
    pub fn set_initialized(&self, initialized: bool) {
        self.initialized.set(initialized);
    }

    #[inline(always)]
    pub fn dispatch(&self) -> bool {
        self.dispatch.get()
    }

    #[inline(always)]
    pub(super) fn set_dispatch(&self, dispatch: bool) {
        self.dispatch.set(dispatch);
    }

    /// https://dom.spec.whatwg.org/#set-the-canceled-flag
    #[inline(always)]
    pub fn set_the_canceled_flag(&self) {
        // To set the canceled flag, given an event event, if event's cancelable attribute value is true and event's in
        // passive listener flag is unset, then set event's canceled flag, and do nothing otherwise.
        if self.cancelable.get() && !self.in_passive_listener.get() {
            self.canceled.set(true);
        }
    }

    #[inline(always)]
    pub fn set_canceled(&self) {
        self.canceled.set(true);
    }

    #[inline(always)]
    pub fn set_stop_propagation(&self) {
        self.stop_propagation.set(true);
    }

    #[inline(always)]
    pub fn set_stop_immediate_propagation(&self) {
        self.stop_immediate_propagation.set(true);
    }

    #[inline(always)]
    pub fn set_for_one_world(&self) {
        self.is_for_one_world.set(true);
    }

    /// https://dom.spec.whatwg.org/#in-passive-listener-flag
    #[inline(always)]
    pub fn set_in_passive_listener(&self, in_passive_listener: bool) {
        self.in_passive_listener.set(in_passive_listener);
    }

    #[inline(always)]
    pub fn unset_propagation_flags(&self) {
        self.stop_propagation.set(false);
        self.stop_immediate_propagation.set(false);
    }

    #[inline(always)]
    pub(super) fn path(&self) -> &EventPath {
        &self.path
    }
}

/// An event that is being dispatched, held by the code that dispatches it, which keeps it alive: the caller of the
/// dispatch entry point roots it for as long as the dispatch takes. Its core is read anew on every access, so a read
/// after a call that ran script sees what the script left.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct EventRef {
    // NB: NonNull makes the reference neither Send nor Sync.
    cell: NonNull<EventCell>,
}

impl EventRef {
    /// The event `cell` is, as an FFI entry point that holds a main thread token is handed it.
    /// The reference to the cell shows that it is live, and the stack that holds the result keeps it alive from there.
    #[inline(always)]
    pub(crate) fn from_cell(cell: &EventCell, _main_thread: &MainThread<'_>) -> Self {
        Self {
            cell: NonNull::from(cell),
        }
    }

    /// The event `cell` is, which the caller holds on the stack for as long as it holds the reference.
    #[inline(always)]
    pub fn of(_: impl OnMainThread, cell: &EventCell) -> Self {
        Self {
            cell: NonNull::from(cell),
        }
    }

    /// The start of the event's cell, as the bindings take it.
    #[inline(always)]
    pub(crate) fn cell(&self) -> &EventCell {
        // SAFETY: The event is alive for as long as the reference is held.
        unsafe { self.cell.as_ref() }
    }

    /// Whether the event's isTrusted attribute is initialized to true.
    #[inline(always)]
    pub(crate) fn is_trusted(self) -> bool {
        self.core().is_trusted()
    }

    #[inline(always)]
    pub(crate) fn is_mouse_event(self) -> bool {
        self.core().kind() != EventKind::Other
    }

    /// The event's target, where it is a node.
    #[inline(always)]
    pub(crate) fn target_node(self) -> Option<NodeRef> {
        // SAFETY: The event is alive, which keeps its target alive.
        unsafe { self.core().target() }.and_then(|target| target.as_node())
    }

    /// https://dom.spec.whatwg.org/#set-the-canceled-flag
    pub(crate) fn set_the_canceled_flag(self) {
        self.core().set_the_canceled_flag();
    }

    /// The event's currentTarget, where it is a node.
    pub(crate) fn current_target_node(self) -> Option<NodeRef> {
        // SAFETY: The event is alive, which keeps its current target alive.
        unsafe { self.core().current_target() }.and_then(|target| target.as_node())
    }

    /// The raw word of the interned string of the event's type attribute value, which the event holds a reference to
    /// until its type changes.
    #[inline(always)]
    pub(crate) fn type_raw(self) -> usize {
        self.core().type_raw()
    }

    /// The event's core, read for as long as the reference is borrowed, during which nothing may call into C++.
    #[inline(always)]
    pub(super) fn core(&self) -> &EventCore {
        let mut address = self.cell.as_ptr() as usize;
        // SAFETY: The assembly is empty: it keeps the start of the cell live, as NodeRef::core() does.
        unsafe {
            core::arch::asm!(
                "/* {address} */",
                address = inout(reg) address,
                options(nomem, nostack, preserves_flags),
            );
        }
        // SAFETY: Every event embeds its core EVENT_CORE_OFFSET bytes into its cell, which the bindings assert, and the
        //         event is alive for as long as the reference is held.
        unsafe {
            &*core::ptr::with_exposed_provenance::<u8>(address)
                .add(EVENT_CORE_OFFSET)
                .cast::<EventCore>()
        }
    }
}

// NB: Event.cpp asserts the same layout of the structs it includes.
const _: () = assert!(size_of::<EventPathItem>() == 16 && align_of::<EventPathItem>() == 4);
const _: () = assert!(offset_of!(EventPathItem, invocation_target) == 0);
const _: () = assert!(offset_of!(EventPathItem, shadow_adjusted_target) == 4);
const _: () = assert!(offset_of!(EventPathItem, related_target) == 8);
const _: () = assert!(offset_of!(EventPathItem, invocation_target_in_shadow_tree) == 12);
const _: () = assert!(offset_of!(EventPathItem, root_of_closed_tree) == 13);
const _: () = assert!(offset_of!(EventPathItem, slot_in_closed_tree) == 14);
const _: () = assert!(size_of::<EventPath>() == 32 && align_of::<EventPath>() == 8);
const _: () = assert!(offset_of!(EventPath, items) == 0);
const _: () = assert!(offset_of!(EventPath, size) == 8);
const _: () = assert!(offset_of!(EventPath, capacity) == 12);
const _: () = assert!(offset_of!(EventPath, touch_targets) == 16);
const _: () = assert!(offset_of!(EventPath, touch_target_count) == 24);
const _: () = assert!(offset_of!(EventPath, event_kind) == 28);
const _: () = assert!(offset_of!(EventPath, use_current_document_timing) == 29);
const _: () = assert!(offset_of!(EventPath, has_time_stamp_of_loaded_page) == 30);
const _: () = assert!(size_of::<EventCore>() == 80 && align_of::<EventCore>() == 8);
const _: () = assert!(offset_of!(EventCore, target) == 0);
const _: () = assert!(offset_of!(EventCore, related_target) == 4);
const _: () = assert!(offset_of!(EventCore, current_target) == 8);
const _: () = assert!(offset_of!(EventCore, event_phase) == 12);
const _: () = assert!(offset_of!(EventCore, bubbles) == 13);
const _: () = assert!(offset_of!(EventCore, cancelable) == 14);
const _: () = assert!(offset_of!(EventCore, stop_propagation) == 15);
const _: () = assert!(offset_of!(EventCore, stop_immediate_propagation) == 16);
const _: () = assert!(offset_of!(EventCore, canceled) == 17);
const _: () = assert!(offset_of!(EventCore, in_passive_listener) == 18);
const _: () = assert!(offset_of!(EventCore, composed) == 19);
const _: () = assert!(offset_of!(EventCore, initialized) == 20);
const _: () = assert!(offset_of!(EventCore, dispatch) == 21);
const _: () = assert!(offset_of!(EventCore, is_trusted) == 22);
const _: () = assert!(offset_of!(EventCore, is_for_one_world) == 23);
const _: () = assert!(offset_of!(EventCore, path) == 24);
const _: () = assert!(offset_of!(EventCore, r#type) == 56);
const _: () = assert!(offset_of!(EventCore, touch_target_list) == 64);
