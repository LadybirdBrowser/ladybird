/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event listener list of an event target, and what adding, removing and invoking event listeners does with it.
//! https://dom.spec.whatwg.org/#eventtarget-event-listener-list
//!
//! An event listener is a cell the bindings allocate and fill, whose fields this crate reads in place through
//! [`EventListenerFields`], which mirrors their layout. The listener list lives in the target's
//! [`EventTargetData`](super::event_target::EventTargetData). Rust visits every listener of the list as the
//! target's edges are visited, see EventTargetDataField.
//!
//! The listeners a dispatch runs for a target are a clone of the list, taken before any of them runs. The clone lives
//! on the stack, in chunks of up to CLONED_LISTENERS_CHUNK references to the start of each listener's cell, which the
//! conservative stack scan recognizes, so the listeners it holds stay alive and in place while their callbacks run
//! script, also where script removes them from the list.

use crate::dom::entry_node::EntryEventTarget;
use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::mem::offset_of;
use core::num::NonZeroU32;
use core::ops::ControlFlow;
use core::ptr::NonNull;

use ak::fly_string_raw;
use libgc_api::member::store_member;
use smallvec::SmallVec;

use super::blocking_wheel_handlers;
use super::dispatch;
use super::event_target::EVENT_TARGET_IS_WINDOW;
use super::event_target::EventTargetRef;
use super::event_target::RawEventTargetRef;
use super::event_target::RustEventTargetCore;
use super::hooks;
use super::layout_invalidation::set_needs_repaint_and_hit_test;
use super::layout_invalidation::set_needs_to_record_display_list_and_hit_test;
use super::node::NodeCell;
use super::node::compress;
use super::node::decompress;
use super::node::heap_region_base;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use crate::html::window::WindowCore;
use crate::stage::MainThread;

/// The offset of the JavaScript object in a WebIDL::CallbackType, which the bindings check against the cell that they
/// allocate.
pub const CALLBACK_TYPE_CALLBACK_OFFSET: usize = 16;

/// The cell of an event listener, whose fields are [`EventListenerFields`].
#[repr(C)]
pub struct EventListenerCell {
    // NB: The cell's state changes behind shared references to it, see NodeCell.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: The bindings own the cell, which never moves, and which stays on the main thread.
    _owned_by_bindings: PhantomData<(*mut u8, PhantomPinned)>,
}

/// The callback data of a listener, a CallbackTypeData of the bindings, which check its layout.
#[repr(C)]
struct InlineCallback {
    context: Cell<u32>,
    object: Cell<u32>,
}

/// The fields of an event listener, laid out as the bindings declare them after the cell's header, which they assert.
/// This crate reads them, and sets only the removed flag.
/// https://dom.spec.whatwg.org/#concept-event-listener
#[repr(C)]
pub struct EventListenerFields {
    _cell_header: [u8; 16],
    /// The EVENT_LISTENER_* flags.
    flags: Cell<u8>,
    _callback_cell: Cell<u32>,
    /// The raw word of the interned string of the listener's type.
    /// https://dom.spec.whatwg.org/#event-listener-type
    type_: UnsafeCell<usize>,
    /// https://dom.spec.whatwg.org/#event-listener-callback
    callback: InlineCallback,
}

/// https://dom.spec.whatwg.org/#event-listener-capture
const EVENT_LISTENER_CAPTURE: u8 = 1 << 0;
/// https://dom.spec.whatwg.org/#event-listener-once
const EVENT_LISTENER_ONCE: u8 = 1 << 1;
/// https://dom.spec.whatwg.org/#event-listener-removed
const EVENT_LISTENER_REMOVED: u8 = 1 << 2;
/// Whether the listener's passive is a boolean rather than null, which EVENT_LISTENER_PASSIVE then is.
/// https://dom.spec.whatwg.org/#event-listener-passive
const EVENT_LISTENER_PASSIVE_IS_SET: u8 = 1 << 3;
const EVENT_LISTENER_PASSIVE: u8 = 1 << 4;

const _: () = assert!(size_of::<EventListenerFields>() == 40 && align_of::<EventListenerFields>() == 8);
pub const EVENT_LISTENER_FLAGS_OFFSET: usize = offset_of!(EventListenerFields, flags);
pub const EVENT_LISTENER_TYPE_OFFSET: usize = offset_of!(EventListenerFields, type_);
pub const EVENT_LISTENER_CALLBACK_OFFSET: usize = offset_of!(EventListenerFields, callback);
const _: () = assert!(size_of::<InlineCallback>() == 8 && align_of::<InlineCallback>() == 4);

/// The flags of an event listener whose capture, passive and once are these.
/// https://dom.spec.whatwg.org/#concept-event-listener
pub fn event_listener_flags(capture: bool, passive: Option<bool>, once: bool) -> u8 {
    let mut flags = 0;
    if capture {
        flags |= EVENT_LISTENER_CAPTURE;
    }
    if once {
        flags |= EVENT_LISTENER_ONCE;
    }
    if let Some(passive) = passive {
        flags |= EVENT_LISTENER_PASSIVE_IS_SET;
        if passive {
            flags |= EVENT_LISTENER_PASSIVE;
        }
    }
    flags
}

impl EventListenerFields {
    #[inline(always)]
    pub(super) fn capture(&self) -> bool {
        self.flags.get() & EVENT_LISTENER_CAPTURE != 0
    }

    #[inline(always)]
    pub(super) fn once(&self) -> bool {
        self.flags.get() & EVENT_LISTENER_ONCE != 0
    }

    #[inline(always)]
    pub(super) fn removed(&self) -> bool {
        self.flags.get() & EVENT_LISTENER_REMOVED != 0
    }

    /// https://dom.spec.whatwg.org/#event-listener-passive
    #[inline(always)]
    pub(super) fn passive(&self) -> Option<bool> {
        let flags = self.flags.get();
        (flags & EVENT_LISTENER_PASSIVE_IS_SET != 0).then_some(flags & EVENT_LISTENER_PASSIVE != 0)
    }

    /// https://dom.spec.whatwg.org/#event-listener-removed
    #[inline(always)]
    fn set_removed(&self) {
        self.flags.set(self.flags.get() | EVENT_LISTENER_REMOVED);
    }

    /// The raw word of the interned string of the listener's type.
    #[inline(always)]
    pub(super) fn type_raw(&self) -> usize {
        // SAFETY: The bindings create the listener with its type, which never changes after that.
        unsafe { *self.type_.get() }
    }

    /// The identity of the listener's callback: the compressed pointer of the JS object of its callback, as callbacks
    /// are compared.
    #[inline(always)]
    fn callback_identity(&self) -> NonZeroU32 {
        NonZeroU32::new(self.callback.object.get()).expect("a listener has a callback")
    }

    /// https://dom.spec.whatwg.org/#event-listener-callback
    #[inline(always)]
    pub(super) fn callback(&self) -> ListenerCallback<'_> {
        ListenerCallback {
            data: core::ptr::from_ref(&self.callback).cast(),
            listener: PhantomData,
        }
    }
}

/// The callback of a listener, which the listener keeps alive: a CallbackTypeData of the bindings in the listener.
#[derive(Clone, Copy)]
pub struct ListenerCallback<'a> {
    data: *const c_void,
    listener: PhantomData<&'a EventListenerFields>,
}

impl ListenerCallback<'_> {
    /// The start of the live CallbackTypeData.
    #[inline(always)]
    pub fn as_ptr(self) -> *const c_void {
        self.data
    }
}

/// The compressed pointer of the JS object of `callback`.
///
/// # Safety
///
/// `callback` must be a live WebIDL::CallbackType.
#[inline(always)]
unsafe fn callback_identity(callback: NonNull<c_void>) -> NonZeroU32 {
    // SAFETY: The callback keeps its object alive at the offset the bindings assert.
    let object = unsafe { *callback.as_ptr().byte_add(CALLBACK_TYPE_CALLBACK_OFFSET).cast::<u32>() };
    NonZeroU32::new(object).expect("a callback has an object")
}

/// A listener held by the code that adds, removes or invokes it, valid for as long as something keeps it alive: the
/// list it is read from while nothing calls into C++, or a clone of the list on the stack.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct EventListenerRef {
    // NB: NonNull makes the reference neither Send nor Sync.
    cell: NonNull<EventListenerCell>,
}

impl EventListenerRef {
    /// The listener `compressed` names.
    #[inline(always)]
    fn from_compressed(compressed: NonZeroU32) -> Self {
        Self {
            cell: decompress(NodePointer::from_compressed(compressed.get())).cast(),
        }
    }

    /// # Safety
    ///
    /// `cell` must be the start of the cell of a live event listener of the bindings.
    #[inline(always)]
    pub unsafe fn from_raw(cell: NonNull<c_void>) -> Self {
        Self { cell: cell.cast() }
    }

    /// https://dom.spec.whatwg.org/#event-listener-callback
    #[inline(always)]
    pub fn callback(&self) -> ListenerCallback<'_> {
        self.fields().callback()
    }

    /// The compressed pointer that names the listener, as GC::Member fields hold it.
    #[inline(always)]
    fn compressed(self) -> NonZeroU32 {
        // SAFETY: The listener is alive for as long as the reference is held.
        let pointer = compress(unsafe { self.cell.cast::<NodeCell>().as_ref() });
        NonZeroU32::new(pointer.compressed()).expect("a cell pointer is never null")
    }

    /// The listener's fields, read anew on every access.
    #[inline(always)]
    pub(super) fn fields(&self) -> &EventListenerFields {
        // SAFETY: The listener is alive for as long as the reference is held, and starts with the fields' layout.
        unsafe { self.cell.cast::<EventListenerFields>().as_ref() }
    }
}

/// Keep the first four listeners in the target's data. Each takes one compressed pointer.
#[derive(Default)]
pub(super) struct EventListenerList(UnsafeCell<SmallVec<[EventListenerMember; 4]>>);

/// A field that holds a listener.
#[repr(transparent)]
pub struct EventListenerMember(Cell<u32>);

const _: () = assert!(size_of::<EventListenerMember>() == 4 && align_of::<EventListenerMember>() == 4);

super::trace::member_fields!(EventListenerMember);

impl EventListenerMember {
    /// A field that holds null.
    #[inline(always)]
    pub(super) const fn null() -> Self {
        Self(Cell::new(0))
    }

    /// The listener the field holds, if any, which the cell that holds the field keeps alive.
    #[inline(always)]
    pub(super) fn get(&self) -> Option<EventListenerRef> {
        NonZeroU32::new(self.0.get()).map(EventListenerRef::from_compressed)
    }

    /// Stores `listener`, or null, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(super) fn set(&self, listener: Option<EventListenerRef>) {
        let compressed = listener.map_or(0, |listener| listener.compressed().get());
        store_member(&self.0, compressed);
    }
}

// SAFETY: Visits every listener of the list in place.
unsafe impl libgc_api::Trace for EventListenerList {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // NB: The listeners are not visited as owned slots, which no finalizer may write: the finalizer of a
        //     media element removes the listeners of its controls from the lists of their targets, which may be live. A
        //     slot outside the heap that is not owned keeps its listener where it is, as listeners never move.
        libgc_api::Trace::trace(self.pointers(), visitor);
    }
}

impl EventListenerList {
    pub(super) fn external_memory_size(&self) -> usize {
        // SAFETY: See pointers().
        crate::heap_size::small_vec_bytes(unsafe { &*self.0.get() })
    }

    #[inline(always)]
    fn len(&self) -> usize {
        self.pointers().len()
    }

    /// The compressed pointers of the listeners. No call into C++ or script
    /// may occur while the slice is borrowed.
    #[inline(always)]
    fn pointers(&self) -> &[EventListenerMember] {
        // SAFETY: Only push() and remove() change the list. Neither runs during a borrow.
        unsafe { &*self.0.get() }
    }

    #[inline(always)]
    fn get(&self, index: usize) -> EventListenerRef {
        let compressed = NonZeroU32::new(self.pointers()[index].0.get()).expect("a listener list holds no null");
        EventListenerRef::from_compressed(compressed)
    }

    /// The index of the listener whose type is `type_raw`, callback is `callback` and capture is `capture`, if any.
    fn position_of_match(&self, type_raw: usize, callback: NonZeroU32, capture: bool) -> Option<usize> {
        (0..self.len()).find(|&index| {
            let entry = self.get(index);
            let entry = entry.fields();
            entry.type_raw() == type_raw && entry.capture() == capture && entry.callback_identity() == callback
        })
    }

    fn position(&self, listener: EventListenerRef) -> Option<usize> {
        let compressed = listener.compressed().get();
        self.pointers().iter().position(|member| member.0.get() == compressed)
    }

    fn push(&self, listener: EventListenerRef) {
        // SAFETY: See pointers(). Neither growing the vector nor setting
        // the member runs script or visits the target's edges.
        let listeners = unsafe { &mut *self.0.get() };
        let index = listeners.len();
        listeners.push(EventListenerMember::null());
        listeners[index].set(Some(listener));
    }

    fn remove(&self, index: usize) {
        // SAFETY: See pointers().
        unsafe { (*self.0.get()).remove(index) };
    }
}

/// The bit of an event type, whose interned string's raw word is `type_raw`, in the listener type summaries of an
/// event target's core, which DOM::event_type_summary_bit() picks the same way.
#[inline(always)]
pub(crate) fn event_type_summary_bit(type_raw: usize) -> u16 {
    1 << ((type_raw as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60)
}

/// The event listener list of `target`, if it ever needed one.
#[inline(always)]
fn listener_list(target: &EventTargetRef) -> Option<&EventListenerList> {
    // SAFETY: The target is alive for as long as the reference is held, and keeps its data until it dies.
    unsafe { target.prefix().data.listener_list() }
}

/// The event listener list of `target`, which this makes if the target never needed one before.
#[inline(always)]
fn ensure_listener_list(target: &EventTargetRef) -> &EventListenerList {
    // SAFETY: The target is alive for as long as the reference is held, and keeps its data until it dies.
    unsafe { &target.prefix().data.ensure().listener_list }
}

/// Works the listener type summaries of `target`'s core out again from its listeners.
fn update_listener_type_summaries(target: EventTargetRef, list: &EventListenerList) {
    let mut capture_listener_types = 0;
    let mut bubble_listener_types = 0;
    for index in 0..list.len() {
        let listener = list.get(index);
        let fields = listener.fields();
        let bit = event_type_summary_bit(fields.type_raw());
        match fields.capture() {
            true => capture_listener_types |= bit,
            false => bubble_listener_types |= bit,
        }
    }
    target
        .core()
        .set_listener_types(capture_listener_types, bubble_listener_types);
}

/// The first child of `parent` for which `predicate` holds.
fn first_child_where(parent: NodeRef, predicate: impl Fn(NodeRef) -> bool) -> Option<NodeRef> {
    let mut child = parent.first_child();
    while let Some(node) = child {
        if predicate(node) {
            return Some(node);
        }
        child = node.next_sibling();
    }
    None
}

/// The type of `fields`, borrowed for as long as the listener lives.
/// The body element of `document`: the first of the html element's children that is either a body element or a
/// frameset element, or null if there is no such element.
/// https://html.spec.whatwg.org/multipage/dom.html#the-body-element-2
fn body_element(document: NodeRef) -> Option<NodeRef> {
    // NB: The html element is the document element where that is an html element.
    let html = first_child_where(document, NodeRef::is_element)
        .filter(|element| element.class_id() == NodeClassId::HTMLHtmlElement)?;
    first_child_where(html, |child| {
        matches!(
            child.class_id(),
            NodeClassId::HTMLBodyElement | NodeClassId::HTMLFrameSetElement
        )
    })
}

/// https://dom.spec.whatwg.org/#default-passive-value
pub(super) fn default_passive_value_of_type(event_type: usize, event_target: EventTargetRef) -> bool {
    // 1. Return true if all of the following are true:
    //    - type is one of "touchstart", "touchmove", "wheel", or "mousewheel".
    //    - eventTarget is a Window object, or is a node whose node document is eventTarget, or is a node whose node
    //      document’s document element is eventTarget, or is a node whose node document’s body element is eventTarget.
    if matches!(
        event_type,
        fly_string_raw!("touchstart")
            | fly_string_raw!("touchmove")
            | fly_string_raw!("wheel")
            | fly_string_raw!("mousewheel")
    ) {
        if event_target.core().flags() & EVENT_TARGET_IS_WINDOW != 0 {
            return true;
        }
        if let Some(node) = event_target.as_node() {
            let document = node.document();
            if node == document
                || first_child_where(document, NodeRef::is_element) == Some(node)
                || body_element(document) == Some(node)
            {
                return true;
            }
        }
    }

    // 2. Return false.
    false
}

unsafe extern "C" {
    fn web_dom_document_prepare_to_observe_css_animation_events(document: RawNodeRef);
    fn web_page_keyboard_scroll_event_path_changed(document: RawNodeRef, target: RawEventTargetRef);
    fn web_page_invalidate_compositor_wheel_event_listener_state(document: RawNodeRef);
    fn web_page_request_rendering_update(document: RawNodeRef);
    fn web_page_update_needs_beforeunload_check(document: RawNodeRef);
}

pub(crate) fn request_rendering_update(_: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_page_request_rendering_update(document) };
}

fn invalidate_compositor_wheel_event_listener_state(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    document: NodeRef,
) {
    if let Some(node) = target.as_node() {
        // The document remembers that a blocking listener lives in it, so that a node arriving
        // under this one later derives the state it inherits.
        document
            .document_core()
            .add_flags(DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER);
        blocking_wheel_handlers::update_state_for_subtree(main_thread, node);
        set_needs_repaint_and_hit_test(main_thread, node);
    }
    // SAFETY: The document is live.
    unsafe { web_page_invalidate_compositor_wheel_event_listener_state(document) };
    // The compositor holds back wheel steps until it gets a display list recorded after this. So, ask for one here: a
    // node without a box doesn't, and nothing else might for as long as the page stays the same.
    set_needs_to_record_display_list_and_hit_test(main_thread, document);
    hooks::request_frame_for_pending_repaint(main_thread, document);
}

/// Runs no script.
pub(super) fn event_listener_list_changed(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    listener: EventListenerRef,
    added: bool,
) {
    if let Some(core) = RustEventTargetCore::of_event_target(&target) {
        core.event_listener_list_changed(main_thread);
        return;
    }
    let node = target.as_node();
    let is_window = target.core().flags() & EVENT_TARGET_IS_WINDOW != 0;
    let document = if is_window {
        WindowCore::of_event_target(&target).associated_document()
    } else {
        node.map(NodeRef::document)
    };
    let Some(document) = document else {
        return;
    };
    let fields = listener.fields();
    match fields.type_raw() {
        fly_string_raw!("click") => {
            if let Some(node) = node.filter(|node| node.is_element() && node.is_connected()) {
                crate::html::document_accessibility::click_listener_changed(main_thread, node);
            }
        }
        fly_string_raw!("keydown") | fly_string_raw!("keypress") => {
            // SAFETY: The document and the target are live.
            unsafe { web_page_keyboard_scroll_event_path_changed(document, target) };
        }
        fly_string_raw!("wheel") | fly_string_raw!("mousewheel") if fields.passive() != Some(true) => {
            invalidate_compositor_wheel_event_listener_state(main_thread, target, document);
        }
        fly_string_raw!("animationcancel")
        | fly_string_raw!("animationend")
        | fly_string_raw!("animationiteration")
        | fly_string_raw!("animationstart")
        | fly_string_raw!("webkitAnimationEnd")
        | fly_string_raw!("webkitAnimationIteration")
        | fly_string_raw!("webkitAnimationStart")
            if added =>
        {
            // SAFETY: The document is live.
            unsafe { web_dom_document_prepare_to_observe_css_animation_events(document) };
            request_rendering_update(main_thread, document);
        }
        fly_string_raw!("beforeunload") if is_window => {
            // SAFETY: The document is live.
            unsafe { web_page_update_needs_beforeunload_check(document) };
        }
        fly_string_raw!("storage") if is_window && added => {
            dispatch::connect_storage_for_storage_event_listener(main_thread, target);
        }
        fly_string_raw!("gamepadconnected") | fly_string_raw!("gamepaddisconnected") if is_window && added => {
            dispatch::notify_page_that_window_listens_for_gamepad_events(main_thread, target);
        }
        _ => {}
    }
}

/// Whether the event listener list of `target` contains an event listener whose type is the interned string whose raw
/// word is `type_raw`, whose callback is the JS object `callback`, and whose capture is `capture`, as step 5 of adding
/// an event listener asks.
/// https://dom.spec.whatwg.org/#add-an-event-listener
pub(super) fn contains_matching_event_listener(
    target: EventTargetRef,
    type_raw: usize,
    callback: NonNull<c_void>,
    capture: bool,
) -> bool {
    target
        .core()
        .may_have_listeners(event_type_summary_bit(type_raw), capture)
        && listener_list(&target).is_some_and(|list| {
            list.position_of_match(type_raw, callback_object_identity(callback), capture)
                .is_some()
        })
}

/// Whether the event listener list of `target` holds a listener whose type is one of `types`.
pub(crate) fn has_event_listener_of_type_in(target: EventTargetRef, types: &[usize]) -> bool {
    listener_list(&target)
        .is_some_and(|list| (0..list.len()).any(|index| types.contains(&list.get(index).fields().type_raw())))
}

/// The identity of the JS object `callback` as the callback of a listener: its compressed pointer, as callbacks are
/// compared.
#[inline(always)]
pub(super) fn callback_object_identity(callback: NonNull<c_void>) -> NonZeroU32 {
    NonZeroU32::new(libgc_api::member::compress(
        heap_region_base(),
        callback.as_ptr().addr(),
    ))
    .expect("an object is in the heap region")
}

/// Removes the event listener of `target`'s event listener list whose type is the interned string whose raw word is
/// `type_raw`, whose callback has the identity `callback`, and whose capture is `capture`, if there is one, as step 2 of
/// the removeEventListener() steps does.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
pub(super) fn remove_matching_event_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    type_raw: usize,
    callback: NonZeroU32,
    capture: bool,
) {
    let Some(list) = listener_list(&target) else {
        return;
    };
    let Some(index) = list.position_of_match(type_raw, callback, capture) else {
        return;
    };
    let listener = list.get(index);

    // https://dom.spec.whatwg.org/#remove-an-event-listener
    // 2. Set listener's removed to true and remove listener from eventTarget's event listener list.
    listener.fields().set_removed();
    remove_at(target, list, index);
    event_listener_list_changed(main_thread, target, listener, false);
}

/// https://dom.spec.whatwg.org/#remove-an-event-listener
pub(super) fn remove_an_event_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    listener: EventListenerRef,
) {
    // FIXME: 1. If eventTarget is a ServiceWorkerGlobalScope object and its service worker’s set of event types to
    //           handle contains listener’s type, then report a warning to the console that this might not give the
    //           expected results. [SERVICE-WORKERS]

    // 2. Set listener’s removed to true and remove listener from eventTarget’s event listener list.
    listener.fields().set_removed();
    let Some(list) = listener_list(&target) else {
        return;
    };
    let Some(index) = list.position(listener) else {
        return;
    };
    remove_at(target, list, index);
    event_listener_list_changed(main_thread, target, listener, false);
}

/// Removes the listener at `index` from `target`'s event listener list `list`, and works the target's listener type
/// summaries out again.
fn remove_at(target: EventTargetRef, list: &EventListenerList, index: usize) {
    list.remove(index);
    update_listener_type_summaries(target, list);
}

/// How many listeners a chunk of a clone of a listener list holds.
const CLONED_LISTENERS_CHUNK: usize = 16;

/// A chunk of a clone of the listeners of a target's event listener list, which lives on the stack, see the module,
/// after the chunks before it. It holds the start of each listener's cell, which the conservative stack scan
/// recognizes.
pub(super) struct ClonedListeners<'a> {
    previous: Option<&'a ClonedListeners<'a>>,
    listeners: [Option<EventListenerRef>; CLONED_LISTENERS_CHUNK],
    len: usize,
}

impl ClonedListeners<'_> {
    /// Runs `f` with each listener of the clone, in order, until it breaks.
    pub(super) fn try_for_each(&self, f: &mut impl FnMut(EventListenerRef) -> ControlFlow<()>) -> ControlFlow<()> {
        if let Some(previous) = self.previous {
            previous.try_for_each(f)?;
        }
        for listener in self.listeners[..self.len].iter().flatten() {
            f(*listener)?;
        }
        ControlFlow::Continue(())
    }
}

/// Clones the listeners of `target`'s event listener list whose type is `type_raw`, or `legacy_type_raw` where that is
/// not 0, from `start` on, after the chunks `previous` holds, and runs `f` with the clone.
pub(super) fn with_cloned_listeners(
    target: EventTargetRef,
    type_raw: usize,
    legacy_type_raw: usize,
    previous: Option<&ClonedListeners<'_>>,
    start: usize,
    f: &mut dyn FnMut(&ClonedListeners<'_>),
) {
    let mut chunk = ClonedListeners {
        previous,
        listeners: [None; CLONED_LISTENERS_CHUNK],
        len: 0,
    };
    let mut next_start = None;
    if let Some(list) = listener_list(&target) {
        for (index, member) in list.pointers().iter().enumerate().skip(start) {
            let Some(compressed) = NonZeroU32::new(member.0.get()) else {
                continue;
            };
            let listener = EventListenerRef::from_compressed(compressed);
            let listener_type = listener.fields().type_raw();
            if listener_type != type_raw && (legacy_type_raw == 0 || listener_type != legacy_type_raw) {
                continue;
            }
            if chunk.len == CLONED_LISTENERS_CHUNK {
                next_start = Some(index);
                break;
            }
            chunk.listeners[chunk.len] = Some(listener);
            chunk.len += 1;
        }
    }
    // NB: `f` runs script, so the list is no longer borrowed here.
    match next_start {
        Some(index) => with_cloned_listeners(target, type_raw, legacy_type_raw, Some(&chunk), index, f),
        None => f(&chunk),
    }
}

/// Appends `listener`, which `target`'s event listener list has no match for, and runs the steps that follow.
/// https://dom.spec.whatwg.org/#add-an-event-listener
pub(super) fn append_event_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    listener: EventListenerRef,
) {
    let list = ensure_listener_list(&target);
    let fields = listener.fields();
    let (type_raw, capture) = (fields.type_raw(), fields.capture());
    debug_assert!(
        list.position_of_match(type_raw, fields.callback_identity(), capture)
            .is_none()
    );
    list.push(listener);
    let bit = event_type_summary_bit(type_raw);
    let core = target.core();
    match capture {
        true => core.set_listener_types(core.capture_listener_types() | bit, core.bubble_listener_types()),
        false => core.set_listener_types(core.capture_listener_types(), core.bubble_listener_types() | bit),
    }
    event_listener_list_changed(main_thread, target, listener, true);
}

/// Step 2 of the removeEventListener() steps of DOM::EventTarget: if `target`'s event listener list contains an event
/// listener whose type is the interned string whose raw word is `type_raw`, whose callback is `callback`, and whose
/// capture is `capture`, then removes an event listener with the target and that listener.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
///
/// # Safety
///
/// The target, and the callback where it is not null, must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_matching_event_listener(
    target: EntryEventTarget<'_>,
    type_raw: usize,
    callback: Option<NonNull<c_void>>,
    capture: bool,
) {
    let Some(callback) = callback else {
        // NB: The callback of every listener in the list is not null.
        return;
    };
    let (mut main_thread, target) = target.enter();
    // SAFETY: The callback is live.
    let callback = unsafe { callback_identity(callback) };
    remove_matching_event_listener(&mut main_thread, target, type_raw, callback, capture);
}

/// https://dom.spec.whatwg.org/#remove-all-event-listeners
pub(super) fn remove_all_event_listeners(main_thread: &mut MainThread<'_>, target: EventTargetRef) {
    // To remove all event listeners, given an EventTarget object eventTarget, for each listener of eventTarget’s event
    // listener list, remove an event listener with eventTarget and listener.
    // NB: The steps that follow from each removal can not add listeners, so the list empties.
    while let Some(listener) = listener_list(&target)
        .filter(|list| list.len() != 0)
        .map(|list| list.get(0))
    {
        remove_an_event_listener(main_thread, target, listener);
    }
}

/// Whether the event listener list of `target` has a listener of the type, the interned string whose raw word is
/// `type_raw`, whose removed is false and whose passive is not true.
pub(super) fn has_non_passive_listener(target: &EventTargetRef, type_raw: usize) -> bool {
    listener_list(target).is_some_and(|list| {
        (0..list.len()).any(|index| {
            let listener = list.get(index);
            let fields = listener.fields();
            fields.type_raw() == type_raw && !fields.removed() && fields.passive() != Some(true)
        })
    })
}

/// What is asked of the event listener list of a target, see [`event_listener_list_has`].
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventListenerQuery {
    /// Whether the list has a listener of the type.
    OfType,
    /// Whether the list has a keydown or keypress listener whose passive is not true, which blocks keyboard scrolling.
    BlockingKeyboard,
    /// Whether the list has a wheel or mousewheel listener whose passive is not true, which blocks wheel scrolling.
    BlockingWheel,
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_event_listener_list_has(
    target: EntryEventTarget<'_>,
    query: EventListenerQuery,
    type_raw: usize,
) -> bool {
    let (_, target) = target.enter();
    event_listener_list_has(&target, query, type_raw)
}

/// Whether the event listener list of `target` has a listener `query` asks for, of type `type_raw` if it names one.
pub(super) fn event_listener_list_has(target: &EventTargetRef, query: EventListenerQuery, type_raw: usize) -> bool {
    let Some(list) = listener_list(target) else {
        return false;
    };
    (0..list.len()).any(|index| {
        let listener = list.get(index);
        let fields = listener.fields();
        match query {
            EventListenerQuery::OfType => fields.type_raw() == type_raw,
            EventListenerQuery::BlockingKeyboard => {
                fields.passive() != Some(true)
                    && matches!(
                        fields.type_raw(),
                        fly_string_raw!("keydown") | fly_string_raw!("keypress")
                    )
            }
            EventListenerQuery::BlockingWheel => {
                fields.passive() != Some(true)
                    && matches!(
                        fields.type_raw(),
                        fly_string_raw!("wheel") | fly_string_raw!("mousewheel")
                    )
            }
        }
    })
}

/// The number of listeners in the event listener list of `target`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_event_listener_count(target: EntryEventTarget<'_>) -> usize {
    let (_, target) = target.enter();
    listener_list(&target).map_or(0, EventListenerList::len)
}

/// The listener at `index` in the event listener list of `target`, which has more than `index` listeners.
pub(super) fn event_listener_at(target: EventTargetRef, index: usize) -> EventListenerRef {
    listener_list(&target).expect("the target has listeners").get(index)
}

/// The raw word of the type, an interned string that the listener keeps alive, of the listener at `index` in the event
/// listener list of `target`, which has more than `index` listeners.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_event_listener_type_at(target: EntryEventTarget<'_>, index: usize) -> usize {
    let (_, target) = target.enter();
    event_listener_at(target, index).fields().type_raw()
}
