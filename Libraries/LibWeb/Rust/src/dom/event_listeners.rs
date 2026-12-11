/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event listener list of an event target, and what adding, removing and invoking event listeners does with it.
//! https://dom.spec.whatwg.org/#eventtarget-event-listener-list
//!
//! An event listener is a DOM::DOMEventListener, a cell C++ allocates and fills, whose fields Rust reads in place
//! through [`EventListenerFields`], which mirrors their layout. A target that ever had a listener keeps its list in an
//! [`EventListenerList`]: the listeners as compressed pointers in a buffer Rust allocates, grows and frees, which is the
//! first field of the target's DOM::EventTarget::Data, which C++ allocates the first time the target needs it. Rust
//! visits every listener of the list as the target's edges are visited, see EventTargetDataField.
//!
//! The listeners a dispatch runs for a target are a clone of the list, taken before any of them runs. The clone lives
//! on the stack, in chunks of up to CLONED_LISTENERS_CHUNK references to the start of each listener's cell, which the
//! conservative stack scan recognizes, so the listeners it holds stay alive and in place while their callbacks run
//! script, also where script removes them from the list.

use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::mem::offset_of;
use core::num::NonZeroU32;
use core::ops::ControlFlow;
use core::ptr::NonNull;
use std::alloc::Layout;

use libgc_api::member::write_barrier;

use super::dispatch;
use super::event_target::EVENT_TARGET_HAS_EVENT_LISTENER_LIST_CHANGED_STEPS;
use super::event_target::EVENT_TARGET_IS_WINDOW;
use super::event_target::EventTargetCell;
use super::event_target::EventTargetRef;
use super::node::NodeCell;
use super::node::compress;
use super::node::decompress;
use super::node::heap_region_base;
use super::node_class::NodeClassId;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::strings::BorrowedString;
use super::strings::units_equal_ascii;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Where DOM::IDLEventListener keeps its GC::Ref<WebIDL::CallbackType>, in bytes from the start of its cell, which
/// IDLEventListener.cpp asserts.
pub const IDL_EVENT_LISTENER_CALLBACK_OFFSET: usize = 16;

/// Where WebIDL::CallbackType keeps the compressed pointer to the object of its callback, in bytes from the start of its
/// cell, which the bindings crate asserts where it defines the cell (bindings/callback.rs).
pub const CALLBACK_TYPE_CALLBACK_OFFSET: usize = 16;

/// A DOM::DOMEventListener as C++ allocates it, which C++ sees as that class. FFI entry points take listeners as
/// references to it.
#[repr(C)]
pub struct EventListenerCell {
    // NB: The cell's state changes behind shared references to it, see NodeCell.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: C++ owns the cell, which Rust never moves, and which stays on the main thread.
    _owned_by_cpp: PhantomData<(*mut u8, PhantomPinned)>,
}

/// A DOM::IDLEventListener as C++ allocates it, which C++ sees as that class.
#[repr(C)]
pub struct IdlEventListenerCell {
    _opaque: UnsafeCell<[u8; 0]>,
    _owned_by_cpp: PhantomData<(*mut u8, PhantomPinned)>,
}

/// The fields of a DOM::DOMEventListener, laid out as C++ declares them after the cell's header, which
/// DOMEventListener.cpp asserts. Rust reads them, and sets only the removed flag.
/// https://dom.spec.whatwg.org/#concept-event-listener
#[repr(C)]
pub struct EventListenerFields {
    _cell_header: [u8; 11],
    /// The EVENT_LISTENER_* flags, which are the embedder flags of the cell.
    flags: Cell<u8>,
    _embedder_type_id: [u8; 2],
    /// The GC::Member<DOM::IDLEventListener> of the listener's callback, 0 for null.
    /// https://dom.spec.whatwg.org/#event-listener-callback
    callback: Cell<u32>,
    /// https://dom.spec.whatwg.org/#event-listener-signal
    _signal: Cell<u32>,
    /// The raw word of the interned string of the listener's type.
    /// https://dom.spec.whatwg.org/#event-listener-type
    type_: UnsafeCell<usize>,
}

/// https://dom.spec.whatwg.org/#event-listener-capture
pub const EVENT_LISTENER_CAPTURE: u8 = 1 << 0;
/// https://dom.spec.whatwg.org/#event-listener-once
pub const EVENT_LISTENER_ONCE: u8 = 1 << 1;
/// https://dom.spec.whatwg.org/#event-listener-removed
pub const EVENT_LISTENER_REMOVED: u8 = 1 << 2;
/// Whether the listener's passive is a boolean rather than null, which EVENT_LISTENER_PASSIVE then is.
/// https://dom.spec.whatwg.org/#event-listener-passive
pub const EVENT_LISTENER_PASSIVE_IS_SET: u8 = 1 << 3;
pub const EVENT_LISTENER_PASSIVE: u8 = 1 << 4;

const _: () = assert!(size_of::<EventListenerFields>() == 32 && align_of::<EventListenerFields>() == 8);
pub const EVENT_LISTENER_FLAGS_OFFSET: usize = 11;
pub const EVENT_LISTENER_CALLBACK_OFFSET: usize = 16;
pub const EVENT_LISTENER_TYPE_OFFSET: usize = 24;
const _: () = assert!(offset_of!(EventListenerFields, flags) == EVENT_LISTENER_FLAGS_OFFSET);
const _: () = assert!(offset_of!(EventListenerFields, callback) == EVENT_LISTENER_CALLBACK_OFFSET);
const _: () = assert!(offset_of!(EventListenerFields, type_) == EVENT_LISTENER_TYPE_OFFSET);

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

    #[inline(always)]
    fn set_passive(&self, passive: bool) {
        let flags = self.flags.get() | EVENT_LISTENER_PASSIVE_IS_SET;
        self.flags.set(match passive {
            true => flags | EVENT_LISTENER_PASSIVE,
            false => flags & !EVENT_LISTENER_PASSIVE,
        });
    }

    /// https://dom.spec.whatwg.org/#event-listener-removed
    #[inline(always)]
    fn set_removed(&self) {
        self.flags.set(self.flags.get() | EVENT_LISTENER_REMOVED);
    }

    /// The raw word of the interned string of the listener's type.
    #[inline(always)]
    pub(super) fn type_raw(&self) -> usize {
        // SAFETY: C++ sets the type before it adds the listener to a list, and never changes it after that.
        unsafe { *self.type_.get() }
    }

    /// The identity of the listener's callback: the compressed pointer of the JS object of its callback, as callbacks
    /// are compared, or none if it is null.
    #[inline(always)]
    fn callback_identity(&self) -> Option<NonZeroU32> {
        let compressed = NonZeroU32::new(self.callback.get())?;
        let idl_event_listener = decompress(NodePointer::from_compressed(compressed.get()));
        // SAFETY: The listener keeps its callback alive.
        Some(unsafe { idl_event_listener_callback_identity(idl_event_listener.cast()) })
    }
}

impl EventListenerFields {
    /// The WebIDL::CallbackType of the listener's callback, which is not null for a listener in a list.
    /// https://dom.spec.whatwg.org/#event-listener-callback
    #[inline(always)]
    pub(super) fn callback_type(&self) -> NonNull<c_void> {
        let compressed = NonZeroU32::new(self.callback.get()).expect("a listener in a list has a callback");
        let idl_event_listener = decompress(NodePointer::from_compressed(compressed.get()));
        // SAFETY: The listener keeps its IDLEventListener alive, which keeps its CallbackType alive, at the offset that
        //         IDLEventListener.cpp asserts.
        unsafe {
            *idl_event_listener
                .as_ptr()
                .cast::<u8>()
                .add(IDL_EVENT_LISTENER_CALLBACK_OFFSET)
                .cast::<NonNull<c_void>>()
        }
    }
}

/// The compressed pointer of the JS object of the callback of `idl_event_listener`.
///
/// # Safety
///
/// `idl_event_listener` must be a live DOM::IDLEventListener.
#[inline(always)]
unsafe fn idl_event_listener_callback_identity(idl_event_listener: NonNull<IdlEventListenerCell>) -> NonZeroU32 {
    // SAFETY: Guaranteed by the caller. The offsets are those IDLEventListener.cpp and the bindings assert, and an IDLEventListener keeps
    //         its CallbackType alive, which keeps its object.
    unsafe {
        let callback_type = *idl_event_listener
            .as_ptr()
            .byte_add(IDL_EVENT_LISTENER_CALLBACK_OFFSET)
            .cast::<*const u8>();
        let object = *callback_type.add(CALLBACK_TYPE_CALLBACK_OFFSET).cast::<u32>();
        NonZeroU32::new(object).expect("a callback has an object")
    }
}

/// A listener, as a function that crosses to C++ takes or returns it: C++ sees it as a raw pointer, which every ABI
/// passes and returns as C does, where a GC::Ref is a class that MSVC returns through a hidden pointer.
pub type RawEventListenerRef = EventListenerRef;

/// A listener held by the code that adds, removes or invokes it, valid for as long as something keeps it alive: the
/// list it is read from while nothing calls into C++, or a clone of the list on the stack. It is laid out as a
/// GC::Ref<DOM::DOMEventListener>.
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

    /// The listener `cell` is, as an FFI entry point is handed it.
    #[inline(always)]
    fn from_cell(cell: &EventListenerCell) -> Self {
        Self {
            cell: NonNull::from(cell),
        }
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

/// The event listener list of an event target, laid out as C++ reads it: the listeners as
/// GC::Member<DOM::DOMEventListener>s in a buffer Rust allocates, as many as the size, with room for the capacity. Only
/// Rust writes it, and traces every listener of it as the target's edges are visited. C++ has Rust free the buffer as
/// it destroys the target's data.
#[repr(C)]
pub struct EventListenerList {
    items: Cell<*mut EventListenerMember>,
    size: Cell<u32>,
    capacity: Cell<u32>,
}

/// A field that holds a listener, laid out as C++'s GC::Member<DOM::DOMEventListener>.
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
        write_barrier(self.0.as_ptr(), compressed);
        self.0.set(compressed);
    }
}

// SAFETY: Visits every listener of the list in place.
unsafe impl libgc_api::Trace for EventListenerList {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // NB: The listeners are not visited as owned slots, which no finalizer may write: MediaDevices::finalize()
        //     removes its listener from the lists of its window and document, which may be live. A slot outside the
        //     heap that is not owned keeps its listener where it is, as listeners are C++ cells that never move.
        libgc_api::Trace::trace(self.pointers(), visitor);
    }
}
const _: () = assert!(size_of::<EventListenerList>() == 16 && align_of::<EventListenerList>() == 8);
const _: () = assert!(offset_of!(EventListenerList, items) == 0);
const _: () = assert!(offset_of!(EventListenerList, size) == 8);
const _: () = assert!(offset_of!(EventListenerList, capacity) == 12);

impl EventListenerList {
    /// A list that never had a listener.
    pub(super) const fn new() -> Self {
        Self {
            items: Cell::new(core::ptr::null_mut()),
            size: Cell::new(0),
            capacity: Cell::new(0),
        }
    }

    /// The size of the buffer of the list.
    pub(super) fn external_memory_size(&self) -> usize {
        self.capacity.get() as usize * size_of::<EventListenerMember>()
    }

    #[inline(always)]
    fn len(&self) -> usize {
        self.size.get() as usize
    }

    /// The compressed pointers of the listeners, read for as long as the list is borrowed, during which nothing may
    /// call into C++.
    #[inline(always)]
    fn pointers(&self) -> &[EventListenerMember] {
        // SAFETY: The buffer holds `size` listeners, which only Rust writes, or is null where the list never had any.
        unsafe { ak::slice_from_raw_parts(self.items.get(), self.len()) }
    }

    #[inline(always)]
    fn get(&self, index: usize) -> EventListenerRef {
        let compressed = NonZeroU32::new(self.pointers()[index].0.get()).expect("a listener list holds no null");
        EventListenerRef::from_compressed(compressed)
    }

    /// The index of the listener whose type is `type_raw`, callback is `callback` and capture is `capture`, if any.
    fn position_of_match(&self, type_raw: usize, callback: Option<NonZeroU32>, capture: bool) -> Option<usize> {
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
        let size = self.len();
        if size == self.capacity.get() as usize {
            self.grow();
        }
        let compressed = listener.compressed().get();
        // SAFETY: The buffer has room for one more listener past the `size` it holds.
        unsafe {
            let slot = self.items.get().add(size);
            slot.write(EventListenerMember(Cell::new(0)));
            write_barrier((*slot).0.as_ptr(), compressed);
            (*slot).0.set(compressed);
        }
        // NB: The listener counts, and so the target traces it, only once it is written.
        self.size.set(size as u32 + 1);
    }

    fn remove(&self, index: usize) {
        let size = self.len();
        assert!(index < size);
        // SAFETY: The buffer holds `size` listeners, which move down by one onto `index`.
        unsafe {
            let items = self.items.get();
            core::ptr::copy(items.add(index + 1), items.add(index), size - index - 1);
        }
        self.size.set(size as u32 - 1);
    }

    #[cold]
    fn grow(&self) {
        let capacity = self.capacity.get() as usize;
        let new_capacity = (capacity * 2).max(4);
        let new_layout =
            Layout::array::<EventListenerMember>(new_capacity).expect("a listener list is never that long");
        // SAFETY: The buffer was allocated with the layout of `capacity` listeners, or is null where `capacity` is 0,
        //         and neither layout is zero-sized.
        let items = unsafe {
            match capacity {
                0 => std::alloc::alloc(new_layout),
                _ => std::alloc::realloc(
                    self.items.get().cast(),
                    Layout::array::<EventListenerMember>(capacity).unwrap(),
                    new_layout.size(),
                ),
            }
        };
        if items.is_null() {
            std::alloc::handle_alloc_error(new_layout);
        }
        self.items.set(items.cast());
        self.capacity
            .set(u32::try_from(new_capacity).expect("a listener list is never that long"));
    }

    /// Frees the buffer, which leaves the list empty.
    pub(super) fn free(&self) {
        let capacity = self.capacity.get() as usize;
        if capacity != 0 {
            // SAFETY: The buffer was allocated with the layout of `capacity` listeners.
            unsafe {
                std::alloc::dealloc(
                    self.items.get().cast(),
                    Layout::array::<EventListenerMember>(capacity).unwrap(),
                );
            };
        }
        self.items.set(core::ptr::null_mut());
        self.size.set(0);
        self.capacity.set(0);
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

/// Whether `string` is one of the ASCII strings `strings`.
#[inline(always)]
fn is_one_of(string: &BorrowedString, strings: &[&str]) -> bool {
    strings.iter().any(|ascii| units_equal_ascii(string.units(), ascii))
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
#[inline(always)]
fn listener_type(fields: &EventListenerFields) -> BorrowedString {
    // SAFETY: The listener holds a reference to its type, which it never changes, for as long as it lives.
    unsafe { BorrowedString::from_raw(fields.type_raw()) }
}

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
fn default_passive_value(event_type: &BorrowedString, event_target: EventTargetRef) -> bool {
    // 1. Return true if all of the following are true:
    //    - type is one of "touchstart", "touchmove", "wheel", or "mousewheel".
    //    - eventTarget is a Window object, or is a node whose node document is eventTarget, or is a node whose node
    //      document’s document element is eventTarget, or is a node whose node document’s body element is eventTarget.
    if is_one_of(event_type, &["touchstart", "touchmove", "wheel", "mousewheel"]) {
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

// The steps that follow from adding a listener to an event target's event listener list, or from removing it, which
// C++ owns, a bit each, in the order C++ runs them.

/// Makes the document observe CSS animation events, for an added listener of one of their types.
pub const LISTENER_LIST_CHANGE_OBSERVE_CSS_ANIMATION_EVENTS: u8 = 1 << 0;
/// Tells the compositor that the targets that keyboard scrolling passes may have changed, for a keydown or keypress
/// listener.
pub const LISTENER_LIST_CHANGE_KEYBOARD_SCROLL: u8 = 1 << 1;
/// Tells the compositor and the document of a blocking wheel listener, one for wheel or mousewheel that is not passive.
pub const LISTENER_LIST_CHANGE_BLOCKING_WHEEL: u8 = 1 << 2;
/// Wakes the animation frame pump, for an added listener of a CSS animation event type.
pub const LISTENER_LIST_CHANGE_WAKE_ANIMATION_FRAME_PUMP: u8 = 1 << 3;
/// Tells the page whether it has to check for beforeunload listeners, for a Window's beforeunload listener.
pub const LISTENER_LIST_CHANGE_BEFOREUNLOAD: u8 = 1 << 4;
/// Runs the steps of the target's class, which has them.
pub const LISTENER_LIST_CHANGE_CLASS_STEPS: u8 = 1 << 5;
/// Tells the page that a Window listens for gamepad events, for an added gamepadconnected or gamepaddisconnected
/// listener.
pub const LISTENER_LIST_CHANGE_GAMEPAD: u8 = 1 << 6;
/// Connects a Window's storage, for an added storage listener.
pub const LISTENER_LIST_CHANGE_CONNECT_STORAGE: u8 = 1 << 7;

/// The LISTENER_LIST_CHANGE_* steps that adding `listener` to `target`'s event listener list, if `added`, or removing
/// it, has: those of the target's class, and for a Window or a node, telling the page, the compositor and the document
/// of a listener whose type they watch.
fn event_listener_list_change_steps(target: EventTargetRef, listener: EventListenerRef, added: bool) -> u8 {
    let flags = target.core().flags();
    let mut steps = 0;
    if flags & EVENT_TARGET_HAS_EVENT_LISTENER_LIST_CHANGED_STEPS != 0 {
        steps |= LISTENER_LIST_CHANGE_CLASS_STEPS;
    }
    let is_window = flags & EVENT_TARGET_IS_WINDOW != 0;
    if !is_window && target.as_node().is_none() {
        return steps;
    }
    let fields = listener.fields();
    let event_type = &listener_type(fields);
    // NB: The compositor watches keyboard listeners, and wheel listeners that are not passive.
    if is_one_of(event_type, &["keydown", "keypress"]) {
        steps |= LISTENER_LIST_CHANGE_KEYBOARD_SCROLL;
    } else if fields.passive() != Some(true) && is_one_of(event_type, &["wheel", "mousewheel"]) {
        steps |= LISTENER_LIST_CHANGE_BLOCKING_WHEEL;
    } else if added
        && is_one_of(
            event_type,
            &[
                "animationcancel",
                "animationend",
                "animationiteration",
                "animationstart",
                "webkitAnimationEnd",
                "webkitAnimationIteration",
                "webkitAnimationStart",
            ],
        )
    {
        // NB: An added listener for CSS animation events makes the document observe them, and wakes the animation
        //     frame pump.
        steps |= LISTENER_LIST_CHANGE_OBSERVE_CSS_ANIMATION_EVENTS | LISTENER_LIST_CHANGE_WAKE_ANIMATION_FRAME_PUMP;
    } else if is_window {
        // NB: The page watches a Window's beforeunload and gamepad listeners, and a storage listener connects its
        //     storage.
        if is_one_of(event_type, &["beforeunload"]) {
            steps |= LISTENER_LIST_CHANGE_BEFOREUNLOAD;
        } else if added && is_one_of(event_type, &["storage"]) {
            steps |= LISTENER_LIST_CHANGE_CONNECT_STORAGE;
        } else if added && is_one_of(event_type, &["gamepadconnected", "gamepaddisconnected"]) {
            steps |= LISTENER_LIST_CHANGE_GAMEPAD;
        }
    }
    steps
}

/// Runs the steps that follow from adding `listener` to `target`'s event listener list, if `added`, or from removing
/// it, which C++ owns, where there are any, see [`event_listener_list_change_steps`].
///
/// Runs no script.
pub(super) fn event_listener_list_changed(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    listener: EventListenerRef,
    added: bool,
) {
    let steps = event_listener_list_change_steps(target, listener, added);
    if steps != 0 {
        dispatch::event_listener_list_changed(main_thread, target, steps);
    }
}

/// Step 5 of adding an event listener `listener` to `target`: if the target's event listener list does not contain an
/// event listener whose type is listener's type, callback is listener's callback, and capture is listener's capture,
/// appends listener to it, and answers whether it did.
/// https://dom.spec.whatwg.org/#add-an-event-listener
fn append_if_absent(target: EventTargetRef, listener: EventListenerRef) -> bool {
    let list = ensure_listener_list(&target);
    let fields = listener.fields();
    if list
        .position_of_match(fields.type_raw(), fields.callback_identity(), fields.capture())
        .is_some()
    {
        return false;
    }
    append(target, list, listener);
    true
}

/// Appends `listener`, which `list`, the event listener list of `target`, does not contain an event listener like, to
/// the list, and records its type in the target's listener type summaries.
fn append(target: EventTargetRef, list: &EventListenerList, listener: EventListenerRef) {
    let fields = listener.fields();
    let (type_raw, capture) = (fields.type_raw(), fields.capture());
    list.push(listener);
    let bit = event_type_summary_bit(type_raw);
    let core = target.core();
    match capture {
        true => core.set_listener_types(core.capture_listener_types() | bit, core.bubble_listener_types()),
        false => core.set_listener_types(core.capture_listener_types(), core.bubble_listener_types() | bit),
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
    listener_list(&target).is_some_and(|list| {
        list.position_of_match(type_raw, Some(callback_object_identity(callback)), capture)
            .is_some()
    })
}

/// The default passive value given the event type that is the interned string whose raw word is `type_raw` and
/// `target`, for a listener added through the bindings.
/// https://dom.spec.whatwg.org/#default-passive-value
pub(super) fn default_passive_value_of_type(type_raw: usize, target: EventTargetRef) -> bool {
    // SAFETY: The caller holds a reference to the interned string for the call.
    default_passive_value(&unsafe { BorrowedString::from_raw(type_raw) }, target)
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
/// `type_raw`, whose callback has the identity `callback`, or is null, and whose capture is `capture`, if there is
/// one, as step 2 of the removeEventListener() steps does.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
pub(super) fn remove_matching_event_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    type_raw: usize,
    callback: Option<NonZeroU32>,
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

/// Step 2 of removing an event listener `listener` from `target`: sets listener's removed to true and removes it from
/// the target's event listener list, then works the target's listener type summaries out again. Answers whether the
/// list held the listener.
/// https://dom.spec.whatwg.org/#remove-an-event-listener
pub(super) fn remove_an_event_listener(target: EventTargetRef, listener: EventListenerRef) -> bool {
    listener.fields().set_removed();
    let Some(list) = listener_list(&target) else {
        return false;
    };
    let Some(index) = list.position(listener) else {
        return false;
    };
    remove_at(target, list, index);
    true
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

/// Steps 3 to 5 of adding the event listener `listener` to `target`, and the steps that follow from appending it.
/// Answers false where step 3 returns.
/// https://dom.spec.whatwg.org/#add-an-event-listener
pub(super) fn add_an_event_listener(
    main_thread: &mut MainThread<'_>,
    target: EventTargetRef,
    listener: EventListenerRef,
) -> bool {
    let fields = listener.fields();

    // 3. If listener’s callback is null, then return.
    if fields.callback.get() == 0 {
        return false;
    }

    // 4. If listener’s passive is null, then set it to the default passive value given listener’s type and
    //    eventTarget.
    if fields.passive().is_none() {
        fields.set_passive(default_passive_value(&listener_type(fields), target));
    }

    // 5. If eventTarget’s event listener list does not contain an event listener whose type is listener’s type,
    //    callback is listener’s callback, and capture is listener’s capture, then append listener to eventTarget’s
    //    event listener list.
    if append_if_absent(target, listener) {
        event_listener_list_changed(main_thread, target, listener, true);
    }
    true
}

/// Steps 3 to 5 of adding the event listener `listener` to `target`, for DOM::EventTarget, which runs the others where
/// this answers true, as step 3 does not return.
/// https://dom.spec.whatwg.org/#add-an-event-listener
///
/// # Safety
///
/// The target and the listener must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_add_an_event_listener(
    target: &EventTargetCell,
    listener: &EventListenerCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    add_an_event_listener(&mut main_thread, target, EventListenerRef::from_cell(listener))
}

/// Appends the event listener `listener` to `target`'s event listener list, as step 5 of adding an event listener does,
/// for DOM::EventTarget, where the bindings found that the list contains no event listener whose type, callback and
/// capture are those of `listener`, and already ran steps 2 to 4.
/// https://dom.spec.whatwg.org/#add-an-event-listener
///
/// # Safety
///
/// The target and the listener must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_append_event_listener(target: &EventTargetCell, listener: &EventListenerCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    let listener = EventListenerRef::from_cell(listener);
    let list = ensure_listener_list(&target);
    debug_assert!({
        let fields = listener.fields();
        list.position_of_match(fields.type_raw(), fields.callback_identity(), fields.capture())
            .is_none()
    });
    append(target, list, listener);
    event_listener_list_changed(&mut main_thread, target, listener, true);
}

/// Step 2 of the removeEventListener() steps of DOM::EventTarget: if `target`'s event listener list contains an event
/// listener whose type is the interned string whose raw word is `type_raw`, whose callback is `callback`, or null, and
/// whose capture is `capture`, then removes an event listener with the target and that listener, but for the steps
/// that follow from the removal, which C++ runs for the listener this answers, if any.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
///
/// # Safety
///
/// The target, and the callback where it is not null, must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_matching_event_listener(
    target: &EventTargetCell,
    type_raw: usize,
    callback: Option<&IdlEventListenerCell>,
    capture: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    // SAFETY: The callback is live.
    let callback = callback.map(|callback| unsafe { idl_event_listener_callback_identity(NonNull::from(callback)) });
    remove_matching_event_listener(&mut main_thread, target, type_raw, callback, capture);
}

/// Removes an event listener with `target` and `listener`, for DOM::EventTarget.
/// https://dom.spec.whatwg.org/#remove-an-event-listener
///
/// # Safety
///
/// The target and the listener must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_an_event_listener(target: &EventTargetCell, listener: &EventListenerCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    let listener = EventListenerRef::from_cell(listener);
    if remove_an_event_listener(target, listener) {
        event_listener_list_changed(&mut main_thread, target, listener, false);
    }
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
        if remove_an_event_listener(target, listener) {
            event_listener_list_changed(main_thread, target, listener, false);
        }
    }
}

/// What C++ asks of the event listener list of a target, see rust_dom_event_listener_list_has().
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventListenerQuery {
    /// Whether the list has a listener of the type.
    OfType,
    /// Whether the list has a listener of the type whose removed is false and whose passive is not true.
    NonPassiveOfType,
    /// Whether the list has a keydown or keypress listener whose passive is not true, which blocks keyboard scrolling.
    BlockingKeyboard,
    /// Whether the list has a wheel or mousewheel listener whose passive is not true, which blocks wheel scrolling.
    BlockingWheel,
}

/// Whether the event listener list of `target` has a listener that `query` asks for, given the type that is the
/// interned string whose raw word is `type_raw` where the query names one.
///
/// # Safety
///
/// The target must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_event_listener_list_has(
    target: &EventTargetCell,
    query: EventListenerQuery,
    type_raw: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    let Some(list) = listener_list(&target) else {
        return false;
    };
    (0..list.len()).any(|index| {
        let listener = list.get(index);
        let fields = listener.fields();
        match query {
            EventListenerQuery::OfType => fields.type_raw() == type_raw,
            EventListenerQuery::NonPassiveOfType => {
                fields.type_raw() == type_raw && !fields.removed() && fields.passive() != Some(true)
            }
            EventListenerQuery::BlockingKeyboard => {
                fields.passive() != Some(true) && is_one_of(&listener_type(fields), &["keydown", "keypress"])
            }
            EventListenerQuery::BlockingWheel => {
                fields.passive() != Some(true) && is_one_of(&listener_type(fields), &["wheel", "mousewheel"])
            }
        }
    })
}

/// The number of listeners in the event listener list of `target`.
///
/// # Safety
///
/// The target must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_event_listener_count(target: &EventTargetCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    listener_list(&target).map_or(0, EventListenerList::len)
}

/// The listener at `index` in the event listener list of `target`, which has more than `index` listeners.
///
/// # Safety
///
/// The target must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_event_listener_at(target: &EventTargetCell, index: usize) -> RawEventListenerRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target = unsafe { EventTargetRef::from_cell(target, &main_thread) };
    let list = listener_list(&target).expect("the target has listeners");
    list.get(index)
}
