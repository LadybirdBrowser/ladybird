/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The core of an event target: what dispatching an event asks of every object in an event's path, whose layout is
//! defined here, and which C++ embeds in DOM::EventTarget, and event_listeners.rs keeps up to date in place.
//! https://dom.spec.whatwg.org/#interface-eventtarget

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::num::NonZeroU32;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::member::store_member;
use libgc_api::visitor::EdgeStores;

use super::event_handlers::EventHandlerMaps;
use super::event_listeners::EventListenerList;
use super::node::NodeCell;
use super::node::compress;
use super::node::decompress;
use super::node_class::NodeClassId;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::prefix::EventTargetPrefix;
use super::trace::ForeignCellMember;
use crate::stage::MainThread;

/// A field that holds an event target or null, laid out as C++'s GC::Member<DOM::EventTarget>, which is what C++ sees it
/// as: a compressed cell pointer in 32 bits, with 0 for null.
#[repr(transparent)]
pub struct EventTargetMember(Cell<u32>);

/// A field that holds the pointer to the target's EventTargetData, which Rust allocates as the target first needs it,
/// and frees as C++ destroys the target.
#[repr(transparent)]
pub struct EventTargetDataField(UnsafeCell<*mut EventTargetData>);

/// The data of an event target that ever needed it: its event listener list and its event handler maps, which C++
/// sees as an opaque type.
#[derive(Default)]
pub struct EventTargetData {
    pub(super) listener_list: EventListenerList,
    // A listener registered with addEventListener() needs neither the main
    // world's event handler map nor those of the other worlds.
    pub(super) event_handlers: OnceCell<Box<EventHandlerMaps>>,
}

super::trace::member_fields!(EventTargetMember);

// SAFETY: Traces the target's event listener list and its event handlers.
unsafe impl Trace for EventTargetDataField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: The field is that of a live event target, whose data does not change while its edges are visited.
        if let Some(data) = unsafe { self.data() } {
            data.listener_list.trace(visitor);
            if let Some(handlers) = data.event_handlers.get() {
                handlers.trace(visitor);
            }
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The data is outside the heap, and ensure() and record_change() dirty the target for what changes in it.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl EventTargetDataField {
    /// The target's data, if it ever needed it.
    ///
    /// # Safety
    ///
    /// The field must be that of a live event target.
    #[inline(always)]
    pub(super) unsafe fn data(&self) -> Option<&EventTargetData> {
        // SAFETY: Guaranteed by the caller. Only Rust allocates and frees the data, which lives as long as the target.
        unsafe { (*self.0.get()).as_ref() }
    }

    /// The target's event listener list, if it ever needed one.
    ///
    /// # Safety
    ///
    /// The field must be that of a live event target.
    #[inline(always)]
    pub(super) unsafe fn listener_list(&self) -> Option<&EventListenerList> {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.data() }.map(|data| &data.listener_list)
    }

    /// Has the next minor collection visit the target, for code that changes what its data holds, or the size of it.
    /// Nothing may collect garbage between this and the change.
    #[inline(always)]
    pub(super) fn record_change(&self) {
        // SAFETY: The field is in a live event target, which only this thread uses.
        unsafe { libgc_api::member::remember(self) };
    }

    /// The target's data, for code that may change it, which must not collect garbage before it does. This allocates
    /// the data if the target never needed it before.
    ///
    /// # Safety
    ///
    /// The field must be that of a live event target, used on the main thread.
    pub(super) unsafe fn ensure(&self) -> &EventTargetData {
        self.record_change();
        // SAFETY: Guaranteed by the caller.
        unsafe {
            if (*self.0.get()).is_null() {
                *self.0.get() = Box::into_raw(Box::default());
            }
            &**self.0.get()
        }
    }
}

/// Frees the data of an event target that C++ is destroying.
///
/// # Safety
///
/// `data` must be the data of a target that is being destroyed, or null, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_event_target_data_destroy(data: *mut EventTargetData) {
    if data.is_null() {
        return;
    }
    // SAFETY: Guaranteed by the caller; Rust allocated the data as a Box.
    drop(unsafe { Box::from_raw(data) });
}

/// The size of the memory outside the heap that the data of an event target holds, or 0 for null.
///
/// # Safety
///
/// `data` must be the data of a live target, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_event_target_data_external_memory_size(data: *const EventTargetData) -> usize {
    // SAFETY: Guaranteed by the caller.
    let Some(data) = (unsafe { data.as_ref() }) else {
        return 0;
    };
    size_of::<EventTargetData>()
        + data.listener_list.external_memory_size()
        + data.event_handlers.get().map_or(0, |handlers| {
            size_of::<EventHandlerMaps>() + handlers.external_memory_size()
        })
}

// The flags of an event target's core, a bit each in its flags byte, which C++ sets as it constructs the target, and
// never changes.

/// Whether the target is a Bindings::RustEventTarget, which starts with a RustEventTargetPrefix.
pub const EVENT_TARGET_IS_RUST_EVENT_TARGET: u8 = 1 << 0;
/// Whether the target is a Window object.
pub const EVENT_TARGET_IS_WINDOW: u8 = 1 << 1;
/// Whether the target is a WorkerGlobalScope object.
pub const EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE: u8 = 1 << 2;
/// Whether the target is a DedicatedWorkerGlobalScope object.
pub const EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE: u8 = 1 << 3;
/// Whether the target is a SharedWorkerGlobalScope object.
pub const EVENT_TARGET_IS_SHARED_WORKER_GLOBAL_SCOPE: u8 = 1 << 4;
/// Whether the target is a ServiceWorkerGlobalScope object.
pub const EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE: u8 = 1 << 5;
/// Whether the target is a WorkletGlobalScope object.
pub const EVENT_TARGET_IS_WORKLET_GLOBAL_SCOPE: u8 = 1 << 6;
/// Whether the target is an AudioWorkletGlobalScope object.
pub const EVENT_TARGET_IS_AUDIO_WORKLET_GLOBAL_SCOPE: u8 = 1 << 7;

/// The flag of the embedder flags of the cell of an event target that is no node, which C++ sets as it constructs the
/// target, so that the bindings can tell an event target from any other wrappable without calling into C++. The
/// other bits of those flags are the wrapper preservation flags of Bindings::Wrappable. A node is an event target by
/// its class id.
pub const WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE: u8 = 1 << 2;

/// The wrapper preservation flag of the embedder flags of the cell of a Bindings::GCAllocatedWrappable that says that its
/// wrapper in the main world is preserved: the wrappable keeps it alive, see Libraries/LibWeb/Bindings/Wrappable.h.
pub const WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED: u8 = 1 << 0;

/// The state of an event target that dispatch reads, which C++ embeds in DOM::EventTarget as its only storage of it.
///
/// The listener type summaries say which event types the target may have listeners for: a type whose bit is clear has
/// none. The bit of a type is one of 16, picked from the type's interned identity (see DOM::event_type_summary_bit()).
/// Adding a listener sets the bit of its type, and removing one works the summaries out again from the listeners that
/// are left, see event_listeners.rs. Capturing listeners and the others are summarized apart, as only the ones of one
/// kind run in each phase.
#[derive(Trace)]
#[repr(C)]
pub struct EventTargetCore {
    /// The EVENT_TARGET_* flags.
    flags: Cell<u8>,
    /// The types of the target's listeners whose capture is true.
    capture_listener_types: Cell<u16>,
    /// The types of the target's listeners whose capture is false.
    bubble_listener_types: Cell<u16>,
}

impl EventTargetCore {
    /// The EVENT_TARGET_* flags.
    #[inline(always)]
    pub fn flags(&self) -> u8 {
        self.flags.get()
    }

    /// Whether the target may have a listener whose type has one of the bits of `types`, and whose capture is true if
    /// `capture`, and false otherwise.
    #[inline(always)]
    pub fn may_have_listeners(&self, types: u16, capture: bool) -> bool {
        let summary = match capture {
            true => self.capture_listener_types.get(),
            false => self.bubble_listener_types.get(),
        };
        summary & types != 0
    }

    /// Whether the target may have a listener whose type has one of the bits of `types`.
    #[inline(always)]
    pub fn may_have_any_listeners(&self, types: u16) -> bool {
        (self.capture_listener_types.get() | self.bubble_listener_types.get()) & types != 0
    }

    #[inline(always)]
    pub(super) fn capture_listener_types(&self) -> u16 {
        self.capture_listener_types.get()
    }

    #[inline(always)]
    pub(super) fn bubble_listener_types(&self) -> u16 {
        self.bubble_listener_types.get()
    }

    /// Sets the listener type summaries, which event_listeners.rs keeps up to date as the target's listeners change.
    #[inline(always)]
    pub(super) fn set_listener_types(&self, capture_listener_types: u16, bubble_listener_types: u16) {
        self.capture_listener_types.set(capture_listener_types);
        self.bubble_listener_types.set(bubble_listener_types);
    }
}

pub struct EventTargetOwnerSteps {
    /// The Web::Bindings::InterfaceName of the owner's interface.
    pub interface_name: u16,
    /// https://dom.spec.whatwg.org/#get-the-parent
    pub get_the_parent: unsafe fn(owner: NonNull<c_void>) -> Option<NonNull<EventTargetCell>>,
    pub event_listener_list_changed: Option<unsafe fn(owner: NonNull<c_void>)>,
}

#[repr(transparent)]
pub struct EventTargetOwnerStepsField(Cell<Option<&'static EventTargetOwnerSteps>>);

#[derive(Trace)]
#[repr(C)]
pub struct RustEventTargetCore {
    /// The object of an interface implemented in Rust that owns the target, whose wrappers are the target's.
    owner: ForeignCellMember,
    #[gc(untraced)]
    owner_steps: EventTargetOwnerStepsField,
}

/// The start of every Bindings::RustEventTarget.
#[repr(C)]
pub struct RustEventTargetPrefix {
    event_target: EventTargetPrefix,
    core: RustEventTargetCore,
}

impl RustEventTargetCore {
    /// The core of the RustEventTarget whose cell starts at `event_target`.
    ///
    /// # Safety
    ///
    /// `event_target` must be the start of a live Bindings::RustEventTarget, which the caller keeps alive for `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(event_target: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every RustEventTarget starts with a RustEventTargetPrefix, which
        //         RustEventTarget.cpp asserts.
        unsafe { &event_target.cast::<RustEventTargetPrefix>().as_ref().core }
    }

    #[inline(always)]
    pub(super) fn of_event_target(target: &EventTargetRef) -> Option<&Self> {
        if target.core().flags() & EVENT_TARGET_IS_RUST_EVENT_TARGET == 0 {
            return None;
        }
        // SAFETY: The event target is a live RustEventTarget, whose cell starts where its EventTarget does.
        Some(unsafe { Self::of(NonNull::from(target.cell()).cast()) })
    }

    pub fn owner(&self) -> NonNull<c_void> {
        self.owner.get().expect("the event target has an owner")
    }

    pub fn owner_steps(&self) -> &'static EventTargetOwnerSteps {
        self.owner_steps.0.get().expect("the event target has an owner")
    }

    /// # Safety
    ///
    /// `owner` must be the start of a live cell that the functions of `steps` take.
    pub unsafe fn set_owner(&self, owner: NonNull<c_void>, steps: &'static EventTargetOwnerSteps) {
        assert!(self.owner.get().is_none(), "the event target has no owner yet");
        self.owner.set(owner);
        self.owner_steps.0.set(Some(steps));
    }

    /// # Safety
    ///
    /// The functions of `steps` must take the live cell of any object of the interface that `steps` names.
    pub unsafe fn set_owner_steps(&self, steps: &'static EventTargetOwnerSteps) {
        assert!(
            steps.interface_name == self.owner_steps().interface_name,
            "the steps are those of the owner's interface"
        );
        self.owner_steps.0.set(Some(steps));
    }

    /// https://dom.spec.whatwg.org/#get-the-parent
    ///
    /// Runs no script, and leaves the tree as it is.
    pub(super) fn get_the_parent(&self, main_thread: &mut MainThread<'_>) -> Option<EventTargetRef> {
        // SAFETY: set_owner() was given the owner with its steps, which answer a live event target.
        unsafe {
            (self.owner_steps().get_the_parent)(self.owner())
                .map(|parent| EventTargetRef::from_cell(parent.as_ref(), main_thread))
        }
    }

    /// Runs no script.
    pub(super) fn event_listener_list_changed(&self, _main_thread: &mut MainThread<'_>) {
        if let Some(steps) = self.owner_steps.0.get()
            && let Some(event_listener_list_changed) = steps.event_listener_list_changed
        {
            // SAFETY: set_owner() was given the owner with its steps.
            unsafe { event_listener_list_changed(self.owner()) };
        }
    }
}

/// A DOM::EventTarget: the start of the target's cell, which starts with an EventTargetPrefix. FFI entry points take
/// event targets as references to it, which C++ sees as DOM::EventTarget pointers.
#[repr(C)]
pub struct EventTargetCell {
    // NB: The cell's state changes behind shared references to it, see NodeCell.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: C++ owns the cell, which Rust never moves, and which stays on the main thread.
    _owned_by_cpp: PhantomData<(*mut u8, PhantomPinned)>,
}

/// An event target held by the code that dispatches an event, valid across allocation and script for as long as it is
/// held on the stack, as a NodeRef is: it holds the start of the target's cell, which the conservative stack scan
/// recognizes, and reads the target's core anew on every access. It is laid out as a GC::Ref<DOM::EventTarget>.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct EventTargetRef {
    // NB: NonNull makes the reference neither Send nor Sync.
    cell: NonNull<EventTargetCell>,
}

impl From<NodeRef> for EventTargetRef {
    /// The event target a node is, which starts with its event target.
    #[inline(always)]
    fn from(node: NodeRef) -> Self {
        Self {
            cell: NonNull::from(node.cell()).cast(),
        }
    }
}

impl EventTargetRef {
    /// The event target `cell` is, as an FFI entry point that holds a main thread token is handed it.
    /// The reference to the cell shows that it is live, and the stack that holds the result keeps it alive from there.
    #[inline(always)]
    pub(crate) fn from_cell(cell: &EventTargetCell, _main_thread: &MainThread<'_>) -> Self {
        Self {
            cell: NonNull::from(cell),
        }
    }

    /// The event target a field holds, or none if it is null.
    ///
    /// # Safety
    ///
    /// `member` must be a field of a live cell that keeps the target it names alive.
    #[inline(always)]
    pub(super) unsafe fn from_member(member: &EventTargetMember) -> Option<Self> {
        let compressed = NonZeroU32::new(member.0.get())?;
        Some(Self {
            cell: decompress(NodePointer::from_compressed(compressed.get())).cast(),
        })
    }

    /// Whether the target is a Window object.
    #[inline(always)]
    pub(crate) fn is_window(&self) -> bool {
        self.core().flags() & EVENT_TARGET_IS_WINDOW != 0
    }

    /// The start of the cell, as an opaque value the compiler has to keep the held address live for.
    #[inline(always)]
    fn pinned_cell(&self) -> *const EventTargetCell {
        let mut address = self.cell.as_ptr() as usize;
        // SAFETY: The assembly is empty, as in NodeRef::pinned_cell().
        unsafe {
            core::arch::asm!(
                "/* {address} */",
                address = inout(reg) address,
                options(nomem, nostack, preserves_flags),
            );
        }
        core::ptr::with_exposed_provenance(address)
    }

    /// The class of the node the target is, or NodeClassId::NotANode if it is no node.
    #[inline(always)]
    pub(super) fn class_id(&self) -> NodeClassId {
        // SAFETY: The target is alive for as long as the reference is held.
        unsafe { NodeClassId::of_cell(self.pinned_cell()) }
    }

    /// The start of the target, read for as long as the reference is borrowed, during which nothing may call into C++.
    #[inline(always)]
    pub(super) fn prefix(&self) -> &EventTargetPrefix {
        // SAFETY: Every event target starts with an EventTargetPrefix, which EventTarget.cpp asserts, and the target is
        //         alive for as long as the reference is held.
        unsafe { &*self.pinned_cell().cast::<EventTargetPrefix>() }
    }

    /// The target's core, read for as long as the reference is borrowed, during which nothing may call into C++.
    #[inline(always)]
    pub(crate) fn core(&self) -> &EventTargetCore {
        &self.prefix().core
    }

    /// The node the target is, or none if it is no node.
    #[inline(always)]
    pub(super) fn as_node(self) -> Option<NodeRef> {
        if self.class_id() == NodeClassId::NotANode {
            return None;
        }
        // SAFETY: A node starts with its event target, and the target is alive for as long as the reference is held.
        Some(unsafe { NodeRef::from_cell_unchecked(self.cell.cast::<NodeCell>()) })
    }

    /// The start of the target's cell, as the bindings take it.
    #[inline(always)]
    pub(crate) fn cell(&self) -> &EventTargetCell {
        // SAFETY: The target is alive for as long as the reference is held.
        unsafe { &*self.pinned_cell() }
    }

    /// The start of the target's cell, as C++ takes it.
    #[inline(always)]
    pub(super) fn as_ptr(self) -> *const EventTargetCell {
        self.cell.as_ptr()
    }

    /// The compressed pointer that names the target, as GC::Member fields hold it.
    #[inline(always)]
    fn compressed(self) -> u32 {
        // SAFETY: The target is alive for as long as the reference is held.
        compress(unsafe { self.cell.cast::<NodeCell>().as_ref() }).compressed()
    }
}

impl EventTargetMember {
    /// A field that holds `target`, or null.
    #[inline(always)]
    pub(super) fn new(target: Option<EventTargetRef>) -> Self {
        Self(Cell::new(target.map_or(0, EventTargetRef::compressed)))
    }

    /// Stores `target`, or null, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(super) fn set(&self, target: Option<EventTargetRef>) {
        let compressed = target.map_or(0, EventTargetRef::compressed);
        store_member(&self.0, compressed);
    }

    #[inline(always)]
    pub(super) fn is_some(&self) -> bool {
        self.0.get() != 0
    }

    /// Whether the field holds `target`.
    #[inline(always)]
    pub(super) fn holds(&self, target: EventTargetRef) -> bool {
        self.0.get() == target.compressed()
    }
}

impl EventTargetMember {
    /// A field that holds null, as GC::Member's default constructor makes it.
    #[inline(always)]
    pub(super) fn null() -> Self {
        Self(Cell::new(0))
    }
}

impl EventTargetCore {
    /// The core of a node as it is made: one without flags, which only targets that are no nodes have, and without
    /// listeners.
    #[inline(always)]
    pub(super) fn for_new_node() -> Self {
        Self {
            flags: Cell::new(0),
            capture_listener_types: Cell::new(0),
            bubble_listener_types: Cell::new(0),
        }
    }
}

impl EventTargetDataField {
    /// The field of a target that has never needed its data.
    #[inline(always)]
    pub(super) fn null() -> Self {
        Self(UnsafeCell::new(core::ptr::null_mut()))
    }

    /// Whether the target has never needed its data.
    ///
    /// # Safety
    ///
    /// The field must be that of a live event target.
    #[inline(always)]
    pub(super) unsafe fn is_null(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { (*self.0.get()).is_null() }
    }
}

/// An event target or null, as C++ hands one over: laid out as a GC::Ptr<DOM::EventTarget>.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct NullableEventTargetRef(Option<EventTargetRef>);

/// An event target, as a function that crosses to C++ takes or returns it: C++ sees it as a raw pointer, which every
/// ABI passes and returns as C does, where a GC::Ref is a class that MSVC returns through a hidden pointer.
pub type RawEventTargetRef = EventTargetRef;

/// An event target or null, as a function that crosses to C++ takes or returns it: C++ sees it as a raw pointer, which
/// every ABI passes and returns as C does, where a GC::Ptr is a class that MSVC returns through a hidden pointer.
pub type RawNullableEventTargetRef = NullableEventTargetRef;

impl From<Option<EventTargetRef>> for NullableEventTargetRef {
    #[inline(always)]
    fn from(target: Option<EventTargetRef>) -> Self {
        Self(target)
    }
}

impl From<NullableEventTargetRef> for Option<EventTargetRef> {
    #[inline(always)]
    fn from(target: NullableEventTargetRef) -> Self {
        target.0
    }
}

const _: () = assert!(size_of::<EventTargetMember>() == 4 && align_of::<EventTargetMember>() == 4);
// NB: EventTarget.cpp asserts the same layout of the struct it includes.
const _: () = assert!(size_of::<EventTargetDataField>() == 8 && align_of::<EventTargetDataField>() == 8);
