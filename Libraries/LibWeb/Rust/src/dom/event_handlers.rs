/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event handlers of an event target: its event handler map, and those of the wrapper worlds other than the main
//! one whose script set event handlers of it, and activating and deactivating them.
//! https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes
//!
//! The maps live in the target's data (see EventTargetData), and the target traces them. A map is a list of the event
//! handlers that were set, keyed by the raw word of the interned string of their name, which is the event handler
//! event type. The callbacks of event handlers are WebIDL::CallbackType cells, and their listeners DOM::DOMEventListener
//! cells, which C++ allocates. The Rust bindings compile an event handler whose value is an internal raw uncompiled
//! handler, and run the event handler processing algorithm.
//!
//! The event handlers that script of a wrapper world other than the main one gets and sets through the event handler
//! IDL attributes are of that world: they are in an event handler map of the target for that world, apart from the
//! main world's, which content attributes set.

use crate::stage::OnMainThread;
use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use ak::Utf16String;
use ak::Utf16StringUnits;
use ak::fly_string_raw;
use libgc_api::Trace;
use smallvec::SmallVec;

use super::attributes::changed_attribute_value;
use super::dispatch;
use super::event_listeners::EventListenerMember;
use super::event_listeners::EventListenerRef;
use super::event_listeners::add_an_event_listener;
use super::event_listeners::event_listener_list_changed;
use super::event_listeners::remove_an_event_listener;
use super::event_target::EventTargetRef;
use super::node::heap_region_base;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::qualified_name::QualifiedNameImpl;
use super::trace::member_cell_address;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A field that holds a cell that is neither a node nor an event target, such as a WebIDL::CallbackType or a
/// Bindings::WrapperWorld, or null, laid out as C++'s GC::Member: a compressed cell pointer in 32 bits, with 0 for null.
#[repr(transparent)]
pub(super) struct CellMember(Cell<u32>);

super::trace::member_fields!(CellMember);

impl CellMember {
    /// A field that holds the cell that starts at `cell`, or null.
    fn new(cell: Option<NonNull<c_void>>) -> Self {
        let member = Self(Cell::new(0));
        member.set(cell);
        member
    }

    /// The start of the cell the field holds, if any.
    #[inline(always)]
    fn get(&self) -> Option<NonNull<c_void>> {
        member_cell_address(self.0.get())
    }

    /// Stores the cell that starts at `cell`, or null, as GC::Member's assignment does, through the write barrier hook.
    fn set(&self, cell: Option<NonNull<c_void>>) {
        let compressed = cell.map_or(0, |cell| {
            libgc_api::member::compress(heap_region_base(), cell.as_ptr().expose_provenance())
        });
        libgc_api::member::store_member(&self.0, compressed);
    }
}

/// The value of an event handler.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-value
enum EventHandlerValue {
    // FIXME: The string should actually be an "internal raw uncompiled handler" struct. This struct is just the
    //        uncompiled source code plus a source location for reporting parse errors.
    //        https://html.spec.whatwg.org/multipage/webappapis.html#internal-raw-uncompiled-handler
    Uncompiled(Utf16String),
    /// A WebIDL::CallbackType, or null.
    Callback(CellMember),
}

/// An event handler, which an event handler map has for its name.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handlers
struct EventHandler {
    /// The key of the map: the event handler event type.
    name: Utf16FlyString,
    value: UnsafeCell<EventHandlerValue>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-listener
    listener: EventListenerMember,
}

impl EventHandler {
    fn new(name: Utf16FlyString, value: EventHandlerValue) -> Self {
        Self {
            name,
            value: UnsafeCell::new(value),
            listener: EventListenerMember::null(),
        }
    }

    /// The handler's value as it is: the callback, if it is one.
    fn callback(&self) -> Option<NonNull<c_void>> {
        // SAFETY: The value changes only through set_value(), which no borrow of it outlives.
        match unsafe { &*self.value.get() } {
            EventHandlerValue::Callback(callback) => callback.get(),
            EventHandlerValue::Uncompiled(_) => None,
        }
    }

    fn is_uncompiled(&self) -> bool {
        // SAFETY: See callback().
        matches!(unsafe { &*self.value.get() }, EventHandlerValue::Uncompiled(_))
    }

    fn set_value(&self, value: EventHandlerValue) {
        // SAFETY: Nothing borrows the value across this, see callback(). The old value drops after the new one is in.
        let _ = unsafe { core::mem::replace(&mut *self.value.get(), value) };
    }
}

// SAFETY: Visits the callback and the listener of the handler.
unsafe impl Trace for EventHandler {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone changes the value, is stopped.
        if let EventHandlerValue::Callback(callback) = unsafe { &*self.value.get() } {
            callback.trace(visitor);
        }
        self.listener.trace(visitor);
    }
}

/// An event handler map: the event handlers that were set.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-map
// Spec Note: The order of the entries of event handler map could be arbitrary. It is not observable through any
//            algorithms that operate on the map.
#[derive(Default)]
struct EventHandlerMap(UnsafeCell<SmallVec<[EventHandler; 1]>>);

impl EventHandlerMap {
    /// The handlers, for as long as the map is borrowed, during which it does not change: nothing may call into C++.
    fn handlers(&self) -> &[EventHandler] {
        // SAFETY: Only push() and remove() change the list, which no borrow of it outlives.
        unsafe { &*self.0.get() }
    }

    fn get(&self, name: usize) -> Option<&EventHandler> {
        self.handlers()
            .iter()
            .find(|handler| handler.name.raw_identity() == name)
    }

    fn push(&self, handler: EventHandler) {
        // SAFETY: See handlers().
        unsafe { (*self.0.get()).push(handler) };
    }

    fn take(&self, name: usize) -> Option<EventHandler> {
        let index = self
            .handlers()
            .iter()
            .position(|handler| handler.name.raw_identity() == name)?;
        // SAFETY: See handlers().
        Some(unsafe { (*self.0.get()).remove(index) })
    }

    fn is_empty(&self) -> bool {
        self.handlers().is_empty()
    }

    fn external_memory_size(&self) -> usize {
        // SAFETY: See handlers().
        crate::heap_size::small_vec_bytes(unsafe { &*self.0.get() })
    }
}

// SAFETY: Visits every handler of the map.
unsafe impl Trace for EventHandlerMap {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        for handler in self.handlers() {
            handler.trace(visitor);
        }
    }
}

/// The event handler map of a wrapper world other than the main one, whose script set an event handler of the target.
struct OtherWorldEventHandlerMap {
    /// The Bindings::WrapperWorld.
    world: CellMember,
    map: EventHandlerMap,
}

/// The event handler maps of an event target, which its EventTargetData holds.
#[derive(Default)]
pub struct EventHandlerMaps {
    main: EventHandlerMap,
    other_worlds: UnsafeCell<Vec<OtherWorldEventHandlerMap>>,
}

impl EventHandlerMaps {
    fn other_worlds(&self) -> &[OtherWorldEventHandlerMap] {
        // SAFETY: Only the functions here change the list, and no borrow of it outlives a change.
        unsafe { &*self.other_worlds.get() }
    }

    fn other_world(&self, world: NonNull<c_void>) -> Option<&EventHandlerMap> {
        self.other_worlds()
            .iter()
            .find(|other_world| other_world.world.get() == Some(world))
            .map(|other_world| &other_world.map)
    }

    fn ensure_other_world(&self, world: NonNull<c_void>) -> &EventHandlerMap {
        if self.other_world(world).is_none() {
            // SAFETY: See other_worlds().
            unsafe {
                (*self.other_worlds.get()).push(OtherWorldEventHandlerMap {
                    world: CellMember::new(Some(world)),
                    map: EventHandlerMap::default(),
                });
            }
        }
        self.other_world(world).expect("the map was just added")
    }

    fn remove_other_world_if_empty(&self, world: NonNull<c_void>) {
        // SAFETY: See other_worlds().
        let other_worlds = unsafe { &mut *self.other_worlds.get() };
        other_worlds.retain(|other_world| other_world.world.get() != Some(world) || !other_world.map.is_empty());
    }

    fn clear_other_worlds(&self) {
        // SAFETY: See other_worlds(). The maps drop after the list no longer holds them.
        let _ = unsafe { core::mem::take(&mut *self.other_worlds.get()) };
    }

    pub(super) fn external_memory_size(&self) -> usize {
        // SAFETY: See other_worlds().
        let other_worlds = unsafe { &*self.other_worlds.get() };
        self.main.external_memory_size()
            + other_worlds.capacity() * size_of::<OtherWorldEventHandlerMap>()
            + other_worlds
                .iter()
                .map(|other_world| other_world.map.external_memory_size())
                .sum::<usize>()
    }
}

// SAFETY: Visits every handler of every map, and the worlds of the maps of the other worlds.
unsafe impl Trace for EventHandlerMaps {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.main.trace(visitor);
        for other_world in self.other_worlds() {
            other_world.world.trace(visitor);
            other_world.map.trace(visitor);
        }
    }
}

/// The event handler maps of `target`, if it ever had an event handler.
fn event_handler_maps(target: &EventTargetRef) -> Option<&EventHandlerMaps> {
    // SAFETY: The target is alive for as long as the reference is held, and keeps its data until it dies.
    unsafe { target.prefix().data.data() }?
        .event_handlers
        .get()
        .map(Box::as_ref)
}

/// The event handler maps of `target`, which this makes on first use.
fn ensure_event_handler_maps(target: &EventTargetRef) -> &EventHandlerMaps {
    // SAFETY: See event_handler_maps().
    unsafe { target.prefix().data.ensure() }
        .event_handlers
        .get_or_init(Box::default)
}

/// The current value of an event handler, as getting it finds it.
/// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
pub enum CurrentEventHandlerValue {
    Null,
    /// A WebIDL::CallbackType.
    Callback(NonNull<c_void>),
    /// An event handler whose value is an internal raw uncompiled handler, which the Rust bindings compile.
    Uncompiled(UncompiledEventHandler),
}

/// An event handler whose value is an internal raw uncompiled handler: the event target whose event handler map has
/// it, and its name, the raw word of the interned string the map holds as its key.
#[derive(Clone, Copy)]
pub struct UncompiledEventHandler {
    event_target: EventTargetRef,
    name: usize,
}

impl UncompiledEventHandler {
    /// The handler's name, borrowed from the map, which holds it for as long as it has the handler.
    pub fn name(&self) -> usize {
        self.name
    }

    /// The event target whose event handler map has the handler.
    pub fn event_target(&self) -> NonNull<super::event_target::EventTargetCell> {
        NonNull::new(self.event_target.as_ptr().cast_mut()).expect("an event target is never null")
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#window-reflecting-body-element-event-handler-set
fn is_window_reflecting_body_element_event_handler(name: usize) -> bool {
    matches!(
        name,
        fly_string_raw!("blur")
            | fly_string_raw!("error")
            | fly_string_raw!("focus")
            | fly_string_raw!("load")
            | fly_string_raw!("resize")
            | fly_string_raw!("scroll")
    )
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers
fn is_window_event_handler(name: usize) -> bool {
    matches!(
        name,
        fly_string_raw!("afterprint")
            | fly_string_raw!("beforeprint")
            | fly_string_raw!("beforeunload")
            | fly_string_raw!("hashchange")
            | fly_string_raw!("languagechange")
            | fly_string_raw!("message")
            | fly_string_raw!("messageerror")
            | fly_string_raw!("offline")
            | fly_string_raw!("online")
            | fly_string_raw!("pagehide")
            | fly_string_raw!("pageshow")
            | fly_string_raw!("popstate")
            | fly_string_raw!("rejectionhandled")
            | fly_string_raw!("storage")
            | fly_string_raw!("unhandledrejection")
            | fly_string_raw!("unload")
    )
}

fn is_body_or_frameset_element(node: NodeRef) -> bool {
    matches!(
        node.class_id(),
        NodeClassId::HTMLBodyElement | NodeClassId::HTMLFrameSetElement
    )
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#determining-the-target-of-an-event-handler
fn determine_target_of_event_handler(
    main_thread: &mut MainThread<'_>,
    event_target: EventTargetRef,
    name: usize,
) -> Option<EventTargetRef> {
    // To determine the target of an event handler, given an EventTarget object eventTarget on which the event handler
    // is exposed, and an event handler name name, the following steps are taken:

    // 1. If eventTarget is not a body element or a frameset element, then return eventTarget.
    let Some(element) = event_target.as_node().filter(|node| is_body_or_frameset_element(*node)) else {
        return Some(event_target);
    };

    // 2. If name is not the name of an attribute member of the WindowEventHandlers interface mixin and the
    //    Window-reflecting body element event handler set does not contain name, then return eventTarget.
    if !is_window_event_handler(name) && !is_window_reflecting_body_element_event_handler(name) {
        return Some(event_target);
    }

    // 3. If eventTarget's node document is not an active document, then return null.
    // 4. Return eventTarget's node document's relevant global object.
    dispatch::window_of_document(main_thread, element.document(), WindowOfDocument::IfActive)
}

/// Which window of a document a hook answers.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowOfDocument {
    /// The window of the document, if it has one.
    Any,
    /// The document's relevant global object, if the document is an active document.
    IfActive,
}

/// The event target whose event handler an event handler IDL attribute gets and sets, given the object it is on, as
/// the Rust bindings name them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventHandlerOwner {
    /// The object itself.
    Object,
    /// The object, an HTMLElement, unless it is a body or frameset element and the event handler is one of the
    /// Window-reflecting body element event handler set, whose owner is the Window of its node document.
    HTMLElement,
    /// The Window of the node document of the object, a body or frameset element.
    BodyOrFrameSet,
}

fn event_handler_owner(
    main_thread: &mut MainThread<'_>,
    object: EventTargetRef,
    name: usize,
    owner: EventHandlerOwner,
) -> Option<EventTargetRef> {
    let element = match owner {
        EventHandlerOwner::Object => return Some(object),
        EventHandlerOwner::HTMLElement => {
            let element = object.as_node().expect("the owner of an HTMLElement is a node");
            // NB: The event handlers of the Window-reflecting body element event handler set on a body or frameset
            //     element, the one that document.body returns, are those of the window of its node document.
            if !is_body_or_frameset_element(element) || !is_window_reflecting_body_element_event_handler(name) {
                return Some(object);
            }
            element
        }
        // NB: The event handlers of WindowEventHandlers on a body or frameset element are those of the window of its
        //     node document.
        EventHandlerOwner::BodyOrFrameSet => object.as_node().expect("a body or frameset element is a node"),
    };
    // AD-HOC: This is the window of the node document even where that document is not active, which determining the
    //         target of an event handler has no target for.
    dispatch::window_of_document(main_thread, element.document(), WindowOfDocument::Any)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
fn current_value_of_event_handler(event_target: EventTargetRef, name: usize) -> CurrentEventHandlerValue {
    // 1. Let handlerMap be eventTarget's event handler map.
    let Some(maps) = event_handler_maps(&event_target) else {
        return CurrentEventHandlerValue::Null;
    };

    // 2. Let eventHandler be handlerMap[name].
    // OPTIMIZATION: The spec creates all the event handlers exposed on an object up front and has the initial value of
    //               the handler set to null. If the event handler hasn't been set, null would be returned in step 4.
    //               However, this would be very allocation heavy. For example, each DOM::Element includes
    //               GlobalEventHandlers, which defines 60+(!) event handler attributes. Plus, the vast majority of
    //               these allocations would be likely wasted, as I imagine web content will only use a handful of these
    //               attributes on certain elements, if any at all. Thus, we treat the event handler not being in the
    //               event handler map as being equivalent to an event handler with an initial null value.
    let Some(event_handler) = maps.main.get(name) else {
        return CurrentEventHandlerValue::Null;
    };

    // 3. If eventHandler's value is an internal raw uncompiled handler, then:
    // NB: The Rust bindings run the substeps, see compile_event_handler() there.
    if event_handler.is_uncompiled() {
        return CurrentEventHandlerValue::Uncompiled(UncompiledEventHandler {
            event_target,
            name: event_handler.name.raw_identity(),
        });
    }

    // 4. Return eventHandler's value.
    match event_handler.callback() {
        Some(callback) => CurrentEventHandlerValue::Callback(callback),
        None => CurrentEventHandlerValue::Null,
    }
}

/// Getting the current value of the event handler of `world`, a wrapper world other than the main one. Only script of
/// that world sets its event handlers, and only to callbacks, so none is uncompiled.
/// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
fn current_value_of_other_world_event_handler(
    event_target: EventTargetRef,
    name: usize,
    world: NonNull<c_void>,
) -> Option<NonNull<c_void>> {
    event_handler_maps(&event_target)?
        .other_world(world)?
        .get(name)?
        .callback()
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
/// NB: The listener of an event handler of other_world, a wrapper world other than the main one, runs the event handler
///     processing algorithm with the event handler of that world.
fn activate_event_handler(
    main_thread: &mut MainThread<'_>,
    event_target: EventTargetRef,
    name: usize,
    other_world: Option<NonNull<c_void>>,
) {
    // 1. Let handlerMap be eventTarget's event handler map.
    // 2. Let eventHandler be handlerMap[name].
    let find = || {
        let maps = event_handler_maps(&event_target)?;
        match other_world {
            None => maps.main.get(name),
            Some(world) => maps.other_world(world)?.get(name),
        }
    };
    let event_handler = find().expect("an event handler is activated once it is set");

    // 3. If eventHandler's listener is not null, then return.
    if event_handler.listener.get().is_some() {
        return;
    }

    // 4. Let callback be the result of creating a Web IDL EventListener instance representing a reference to a function
    //    of one argument that executes the steps of the event handler processing algorithm, given eventTarget, name,
    //    and its argument.
    //    The EventListener's callback context can be arbitrary; it does not impact the steps of the event handler
    //    processing algorithm. [DOM]
    // 5. Let listener be a new event listener whose type is the event handler event type corresponding to eventHandler
    //    and callback is callback.
    // NB: C++ creates the listener, whose callback the Rust bindings create, in the realm of the event handler's value
    //     if that is a callback, and otherwise in the realm of the relevant settings object of the document of
    //     eventTarget, an element or a Window, whose handler is uncompiled.
    let value = event_handler.callback();
    let listener = dispatch::create_event_handler_listener(main_thread, event_target, name, value, other_world);

    // 6. Add an event listener with eventTarget and listener.
    add_an_event_listener(main_thread, event_target, listener);

    // 7. Set eventHandler's listener to listener.
    // NB: Adding a listener runs no script, so the event handler is still in its map.
    find()
        .expect("adding a listener leaves the event handler in its map")
        .listener
        .set(Some(listener));
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#deactivate-an-event-handler
fn deactivate_event_handler(main_thread: &mut MainThread<'_>, event_target: EventTargetRef, name: usize) {
    // 1. Let handlerMap be eventTarget's event handler map.
    let Some(maps) = event_handler_maps(&event_target) else {
        return;
    };

    // 2. Let eventHandler be handlerMap[name].
    // NOTE: See the optimization comment in current_value_of_event_handler() about why this is done.
    // 3. Set eventHandler's value to null.
    // NB: Our equivalent of setting value to null is removing the event handler from the map, which is done here, out
    //     of order, as the listener is all that the next steps need of it.
    let Some(event_handler) = maps.main.take(name) else {
        return;
    };

    // 4. Let listener be eventHandler's listener.
    // 5. If listener is not null, then remove an event listener with eventTarget and listener.
    // 6. Set eventHandler's listener to null.
    if let Some(listener) = event_handler.listener.get() {
        remove_event_listener(main_thread, event_target, listener);
    }
}

/// Removes an event listener with `event_target` and `listener`, and runs the steps that follow from that.
fn remove_event_listener(main_thread: &mut MainThread<'_>, event_target: EventTargetRef, listener: EventListenerRef) {
    if remove_an_event_listener(event_target, listener) {
        event_listener_list_changed(main_thread, event_target, listener, false);
    }
}

/// Sets the value of the event handler of the main world named `name` of `event_target`, and activates it.
fn set_event_handler_value_and_activate(
    main_thread: &mut MainThread<'_>,
    event_target: EventTargetRef,
    name: usize,
    value: EventHandlerValue,
) {
    // 1. Let handlerMap be eventTarget's event handler map.
    let maps = ensure_event_handler_maps(&event_target);

    // 2. Let eventHandler be handlerMap[name].
    // 3. Set eventHandler's value to the given value.
    // NOTE: See the optimization comment in current_value_of_event_handler() about why this is done.
    match maps.main.get(name) {
        Some(event_handler) => event_handler.set_value(value),
        None => {
            // SAFETY: The caller holds a reference to the name for the call.
            let name = unsafe { Utf16FlyString::from_raw_borrowed(name) };
            maps.main.push(EventHandler::new(name, value));
        }
    }

    // 4. Activate an event handler given eventTarget and name.
    activate_event_handler(main_thread, event_target, name, None);
}

/// The steps of the setter of an event handler IDL attribute, given the value converted to an EventHandler, which is
/// a WebIDL::CallbackType or null.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-3
fn set_event_handler_attribute(
    main_thread: &mut MainThread<'_>,
    this: EventTargetRef,
    name: usize,
    value: Option<NonNull<c_void>>,
) {
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    // 2. If eventTarget is null, then return.
    let Some(event_target) = determine_target_of_event_handler(main_thread, this, name) else {
        return;
    };

    // 3. If the given value is null, then deactivate an event handler given eventTarget and name.
    let Some(value) = value else {
        deactivate_event_handler(main_thread, event_target, name);
        return;
    };

    // 4. Otherwise:
    set_event_handler_value_and_activate(
        main_thread,
        event_target,
        name,
        EventHandlerValue::Callback(CellMember::new(Some(value))),
    );
}

/// The event handler IDL attribute setter for script of `world`, a wrapper world other than the main one, as
/// set_event_handler_attribute() is for the main world.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-3
fn set_other_world_event_handler_attribute(
    main_thread: &mut MainThread<'_>,
    this: EventTargetRef,
    name: usize,
    world: NonNull<c_void>,
    value: Option<NonNull<c_void>>,
) {
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    // 2. If eventTarget is null, then return.
    let Some(event_target) = determine_target_of_event_handler(main_thread, this, name) else {
        return;
    };

    // 3. If the given value is null, then deactivate an event handler given eventTarget and name.
    let Some(value) = value else {
        let Some(maps) = event_handler_maps(&event_target) else {
            return;
        };
        let Some(event_handler) = maps.other_world(world).and_then(|map| map.take(name)) else {
            return;
        };
        maps.remove_other_world_if_empty(world);
        if let Some(listener) = event_handler.listener.get() {
            remove_event_listener(main_thread, event_target, listener);
        }
        return;
    };

    // 4. Otherwise:
    //  1. Let handlerMap be eventTarget's event handler map.
    let map = ensure_event_handler_maps(&event_target).ensure_other_world(world);

    //  2. Let eventHandler be handlerMap[name].
    //  3. Set eventHandler's value to the given value.
    let value = EventHandlerValue::Callback(CellMember::new(Some(value)));
    match map.get(name) {
        Some(event_handler) => event_handler.set_value(value),
        None => {
            // SAFETY: The caller holds a reference to the name for the call.
            let name = unsafe { Utf16FlyString::from_raw_borrowed(name) };
            map.push(EventHandler::new(name, value));
        }
    }

    //  4. Activate an event handler given eventTarget and name.
    activate_event_handler(main_thread, event_target, name, Some(world));
}

/// The event handler content attributes that an element has.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventHandlerContentAttributes {
    /// Those of the GlobalEventHandlers interface mixin.
    Global,
    /// Those of the GlobalEventHandlers and WindowEventHandlers interface mixins, as body and frameset elements have.
    GlobalAndWindow,
}

/// The raw word of the event name of the event handler content attribute among `attributes` whose local name is the
/// fly string whose raw word is `local_name`, if it is one.
/// https://html.spec.whatwg.org/multipage/webappapis.html#globaleventhandlers
/// https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers
fn event_name_of_event_handler_content_attribute(
    local_name: usize,
    attributes: EventHandlerContentAttributes,
) -> Option<usize> {
    let event_name = match local_name {
        // GlobalEventHandlers
        fly_string_raw!("onabort") => fly_string_raw!("abort"),
        fly_string_raw!("onanimationcancel") => fly_string_raw!("animationcancel"),
        fly_string_raw!("onanimationend") => fly_string_raw!("animationend"),
        fly_string_raw!("onanimationiteration") => fly_string_raw!("animationiteration"),
        fly_string_raw!("onanimationstart") => fly_string_raw!("animationstart"),
        fly_string_raw!("onauxclick") => fly_string_raw!("auxclick"),
        fly_string_raw!("onbeforeinput") => fly_string_raw!("beforeinput"),
        fly_string_raw!("onbeforematch") => fly_string_raw!("beforematch"),
        fly_string_raw!("onbeforetoggle") => fly_string_raw!("beforetoggle"),
        fly_string_raw!("onblur") => fly_string_raw!("blur"),
        fly_string_raw!("oncancel") => fly_string_raw!("cancel"),
        fly_string_raw!("oncanplay") => fly_string_raw!("canplay"),
        fly_string_raw!("oncanplaythrough") => fly_string_raw!("canplaythrough"),
        fly_string_raw!("onchange") => fly_string_raw!("change"),
        fly_string_raw!("onclick") => fly_string_raw!("click"),
        fly_string_raw!("onclose") => fly_string_raw!("close"),
        fly_string_raw!("oncommand") => fly_string_raw!("command"),
        fly_string_raw!("oncontextlost") => fly_string_raw!("contextlost"),
        fly_string_raw!("oncontextmenu") => fly_string_raw!("contextmenu"),
        fly_string_raw!("oncontextrestored") => fly_string_raw!("contextrestored"),
        fly_string_raw!("oncopy") => fly_string_raw!("copy"),
        fly_string_raw!("oncuechange") => fly_string_raw!("cuechange"),
        fly_string_raw!("oncut") => fly_string_raw!("cut"),
        fly_string_raw!("ondblclick") => fly_string_raw!("dblclick"),
        fly_string_raw!("ondrag") => fly_string_raw!("drag"),
        fly_string_raw!("ondragend") => fly_string_raw!("dragend"),
        fly_string_raw!("ondragenter") => fly_string_raw!("dragenter"),
        fly_string_raw!("ondragleave") => fly_string_raw!("dragleave"),
        fly_string_raw!("ondragover") => fly_string_raw!("dragover"),
        fly_string_raw!("ondragstart") => fly_string_raw!("dragstart"),
        fly_string_raw!("ondrop") => fly_string_raw!("drop"),
        fly_string_raw!("ondurationchange") => fly_string_raw!("durationchange"),
        fly_string_raw!("onemptied") => fly_string_raw!("emptied"),
        fly_string_raw!("onended") => fly_string_raw!("ended"),
        fly_string_raw!("onerror") => fly_string_raw!("error"),
        fly_string_raw!("onfocus") => fly_string_raw!("focus"),
        fly_string_raw!("onfocusin") => fly_string_raw!("focusin"),
        fly_string_raw!("onfocusout") => fly_string_raw!("focusout"),
        fly_string_raw!("onformdata") => fly_string_raw!("formdata"),
        fly_string_raw!("ongotpointercapture") => fly_string_raw!("gotpointercapture"),
        fly_string_raw!("oninput") => fly_string_raw!("input"),
        fly_string_raw!("oninvalid") => fly_string_raw!("invalid"),
        fly_string_raw!("onkeydown") => fly_string_raw!("keydown"),
        fly_string_raw!("onkeypress") => fly_string_raw!("keypress"),
        fly_string_raw!("onkeyup") => fly_string_raw!("keyup"),
        fly_string_raw!("onload") => fly_string_raw!("load"),
        fly_string_raw!("onloadeddata") => fly_string_raw!("loadeddata"),
        fly_string_raw!("onloadedmetadata") => fly_string_raw!("loadedmetadata"),
        fly_string_raw!("onloadstart") => fly_string_raw!("loadstart"),
        fly_string_raw!("onlostpointercapture") => fly_string_raw!("lostpointercapture"),
        fly_string_raw!("onmousedown") => fly_string_raw!("mousedown"),
        fly_string_raw!("onmouseenter") => fly_string_raw!("mouseenter"),
        fly_string_raw!("onmouseleave") => fly_string_raw!("mouseleave"),
        fly_string_raw!("onmousemove") => fly_string_raw!("mousemove"),
        fly_string_raw!("onmouseout") => fly_string_raw!("mouseout"),
        fly_string_raw!("onmouseover") => fly_string_raw!("mouseover"),
        fly_string_raw!("onmouseup") => fly_string_raw!("mouseup"),
        fly_string_raw!("onmousewheel") => fly_string_raw!("mousewheel"),
        fly_string_raw!("onpaste") => fly_string_raw!("paste"),
        fly_string_raw!("onpause") => fly_string_raw!("pause"),
        fly_string_raw!("onplay") => fly_string_raw!("play"),
        fly_string_raw!("onplaying") => fly_string_raw!("playing"),
        fly_string_raw!("onpointercancel") => fly_string_raw!("pointercancel"),
        fly_string_raw!("onpointerdown") => fly_string_raw!("pointerdown"),
        fly_string_raw!("onpointerenter") => fly_string_raw!("pointerenter"),
        fly_string_raw!("onpointerleave") => fly_string_raw!("pointerleave"),
        fly_string_raw!("onpointermove") => fly_string_raw!("pointermove"),
        fly_string_raw!("onpointerout") => fly_string_raw!("pointerout"),
        fly_string_raw!("onpointerover") => fly_string_raw!("pointerover"),
        fly_string_raw!("onpointerrawupdate") => fly_string_raw!("pointerrawupdate"),
        fly_string_raw!("onpointerup") => fly_string_raw!("pointerup"),
        fly_string_raw!("onprogress") => fly_string_raw!("progress"),
        fly_string_raw!("onratechange") => fly_string_raw!("ratechange"),
        fly_string_raw!("onreset") => fly_string_raw!("reset"),
        fly_string_raw!("onresize") => fly_string_raw!("resize"),
        fly_string_raw!("onscroll") => fly_string_raw!("scroll"),
        fly_string_raw!("onscrollend") => fly_string_raw!("scrollend"),
        fly_string_raw!("onsecuritypolicyviolation") => fly_string_raw!("securitypolicyviolation"),
        fly_string_raw!("onseeked") => fly_string_raw!("seeked"),
        fly_string_raw!("onseeking") => fly_string_raw!("seeking"),
        fly_string_raw!("onselect") => fly_string_raw!("select"),
        fly_string_raw!("onselectionchange") => fly_string_raw!("selectionchange"),
        fly_string_raw!("onselectstart") => fly_string_raw!("selectstart"),
        fly_string_raw!("onslotchange") => fly_string_raw!("slotchange"),
        fly_string_raw!("onstalled") => fly_string_raw!("stalled"),
        fly_string_raw!("onsubmit") => fly_string_raw!("submit"),
        fly_string_raw!("onsuspend") => fly_string_raw!("suspend"),
        fly_string_raw!("ontimeupdate") => fly_string_raw!("timeupdate"),
        fly_string_raw!("ontoggle") => fly_string_raw!("toggle"),
        fly_string_raw!("ontransitioncancel") => fly_string_raw!("transitioncancel"),
        fly_string_raw!("ontransitionend") => fly_string_raw!("transitionend"),
        fly_string_raw!("ontransitionrun") => fly_string_raw!("transitionrun"),
        fly_string_raw!("ontransitionstart") => fly_string_raw!("transitionstart"),
        fly_string_raw!("onvolumechange") => fly_string_raw!("volumechange"),
        fly_string_raw!("onwaiting") => fly_string_raw!("waiting"),
        fly_string_raw!("onwebkitanimationend") => fly_string_raw!("webkitAnimationEnd"),
        fly_string_raw!("onwebkitanimationiteration") => fly_string_raw!("webkitAnimationIteration"),
        fly_string_raw!("onwebkitanimationstart") => fly_string_raw!("webkitAnimationStart"),
        fly_string_raw!("onwebkittransitionend") => fly_string_raw!("webkitTransitionEnd"),
        fly_string_raw!("onwheel") => fly_string_raw!("wheel"),
        _ if attributes == EventHandlerContentAttributes::Global => return None,
        // WindowEventHandlers
        fly_string_raw!("onafterprint") => fly_string_raw!("afterprint"),
        fly_string_raw!("onbeforeprint") => fly_string_raw!("beforeprint"),
        fly_string_raw!("onbeforeunload") => fly_string_raw!("beforeunload"),
        fly_string_raw!("ongamepadconnected") => fly_string_raw!("gamepadconnected"),
        fly_string_raw!("ongamepaddisconnected") => fly_string_raw!("gamepaddisconnected"),
        fly_string_raw!("onhashchange") => fly_string_raw!("hashchange"),
        fly_string_raw!("onlanguagechange") => fly_string_raw!("languagechange"),
        fly_string_raw!("onmessage") => fly_string_raw!("message"),
        fly_string_raw!("onmessageerror") => fly_string_raw!("messageerror"),
        fly_string_raw!("onoffline") => fly_string_raw!("offline"),
        fly_string_raw!("ononline") => fly_string_raw!("online"),
        fly_string_raw!("onpagehide") => fly_string_raw!("pagehide"),
        fly_string_raw!("onpagereveal") => fly_string_raw!("pagereveal"),
        fly_string_raw!("onpageshow") => fly_string_raw!("pageshow"),
        fly_string_raw!("onpageswap") => fly_string_raw!("pageswap"),
        fly_string_raw!("onpopstate") => fly_string_raw!("popstate"),
        fly_string_raw!("onrejectionhandled") => fly_string_raw!("rejectionhandled"),
        fly_string_raw!("onstorage") => fly_string_raw!("storage"),
        fly_string_raw!("onunhandledrejection") => fly_string_raw!("unhandledrejection"),
        fly_string_raw!("onunload") => fly_string_raw!("unload"),
        _ => return None,
    };
    Some(event_name)
}

/// Whether the attribute whose local name is `local_name` is an event handler content attribute.
pub fn is_event_handler_content_attribute(local_name: &Utf16FlyString) -> bool {
    event_name_of_event_handler_content_attribute(
        local_name.raw_identity(),
        EventHandlerContentAttributes::GlobalAndWindow,
    )
    .is_some()
}

/// The attribute change steps for the event handler content attributes that every element supports.
pub(crate) fn global_event_handler_attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
) {
    if name.namespace().is_some()
        || !matches!(name.local_name().units(), Utf16StringUnits::Ascii(units) if units.starts_with(b"on"))
    {
        return;
    }
    let value = changed_attribute_value(main_thread, element, name, |value| value.raw());
    element_event_handler_attribute_changed(
        main_thread,
        element,
        EventHandlerContentAttributes::Global,
        name.local_name().raw_identity(),
        value,
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
pub(crate) fn element_event_handler_attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attributes: EventHandlerContentAttributes,
    local_name: usize,
    value: Option<usize>,
) {
    // 1. If namespace is not null, or localName is not the name of an event handler content attribute on element, then
    //    return.
    // NB: The caller checks the namespace.
    let Some(name) = event_name_of_event_handler_content_attribute(local_name, attributes) else {
        return;
    };

    // 2. Let eventTarget be the result of determining the target of an event handler given element and localName.
    // 3. If eventTarget is null, then return.
    let Some(event_target) = determine_target_of_event_handler(main_thread, EventTargetRef::from(element), name) else {
        return;
    };

    // 4. If value is null, then deactivate an event handler given eventTarget and localName.
    let Some(value) = value else {
        deactivate_event_handler(main_thread, event_target, name);
        return;
    };

    // 5. Otherwise:
    //  1. If the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    //     when executed upon element, "script attribute", and value, then return. [CSP]
    if dispatch::inline_event_handler_is_blocked(main_thread, element, value) {
        return;
    }

    //  2. Let handlerMap be eventTarget's event handler map.
    //  3. Let eventHandler be handlerMap[localName].
    //  FIXME: 4. Let location be the script location that triggered the execution of these steps.
    //  FIXME: 5. Set eventHandler's value to the internal raw uncompiled handler value/location.
    //            (This currently sets the value to the uncompiled source code instead of the named struct)
    //  6. Activate an event handler given eventTarget and name.
    // SAFETY: The caller holds a reference to the value for the call.
    let value = unsafe { Utf16String::from_raw_borrowed(value) };
    set_event_handler_value_and_activate(main_thread, event_target, name, EventHandlerValue::Uncompiled(value));
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#erase-all-event-listeners-and-handlers
pub(super) fn erase_all_event_listeners_and_handlers(main_thread: &mut MainThread<'_>, event_target: EventTargetRef) {
    // 1. If eventTarget has an associated event handler map, then for each name -> eventHandler of eventTarget's
    //    associated event handler map, deactivate an event handler given eventTarget and name.
    if let Some(maps) = event_handler_maps(&event_target) {
        // NB: Deactivating an event handler removes it from the map.
        while let Some(name) = maps.main.handlers().first().map(|handler| handler.name.raw_identity()) {
            deactivate_event_handler(main_thread, event_target, name);
        }
        // NB: The event handlers of the other wrapper worlds go too, whose listeners the next step removes.
        maps.clear_other_worlds();
    }

    // 2. Remove all event listeners given eventTarget.
    super::event_listeners::remove_all_event_listeners(main_thread, event_target);
}

/// The steps of the event handler IDL attribute getter of `object` for the event handler named `name`, the raw word of
/// an interned string, of the event target that `owner` gives for it, up to getting the current value of the event
/// handler, for script of `world`, a wrapper world other than the main one, if given.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-2
///
/// # Safety
///
/// The world, if given, must be live, and the caller must hold a reference to the name.
pub unsafe fn event_handler_attribute(
    cx: impl OnMainThread,
    object: &super::event_target::EventTargetCell,
    name: usize,
    owner: EventHandlerOwner,
    world: Option<NonNull<c_void>>,
) -> CurrentEventHandlerValue {
    let mut main_thread = MainThread::of(cx);
    let object = crate::dom::bindings::event_target(cx, object);
    let Some(this) = event_handler_owner(&mut main_thread, object, name, owner) else {
        return CurrentEventHandlerValue::Null;
    };

    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    // 2. If eventTarget is null, then return null.
    let Some(event_target) = determine_target_of_event_handler(&mut main_thread, this, name) else {
        return CurrentEventHandlerValue::Null;
    };

    // 3. Return the result of getting the current value of the event handler given eventTarget and name.
    match world {
        None => current_value_of_event_handler(event_target, name),
        Some(world) => current_value_of_other_world_event_handler(event_target, name, world)
            .map_or(CurrentEventHandlerValue::Null, CurrentEventHandlerValue::Callback),
    }
}

/// The steps of the event handler IDL attribute setter of `object` for the event handler named `name`, the raw word of
/// an interned string, of the event target that `owner` gives for it, given the value converted to an EventHandler, a
/// WebIDL::CallbackType or null, for script of `world`, a wrapper world other than the main one, if given.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-3
///
/// # Safety
///
/// The value and the world, if given, must be live, and the caller must hold a reference to the name.
pub unsafe fn set_event_handler_attribute_of(
    cx: impl OnMainThread,
    object: &super::event_target::EventTargetCell,
    name: usize,
    owner: EventHandlerOwner,
    world: Option<NonNull<c_void>>,
    value: Option<NonNull<c_void>>,
) {
    let mut main_thread = MainThread::of(cx);
    let object = crate::dom::bindings::event_target(cx, object);
    let Some(this) = event_handler_owner(&mut main_thread, object, name, owner) else {
        return;
    };
    match world {
        None => set_event_handler_attribute(&mut main_thread, this, name, value),
        Some(world) => set_other_world_event_handler_attribute(&mut main_thread, this, name, world, value),
    }
}

/// Step 2 of the event handler processing algorithm: the current value of the event handler of `event`'s currentTarget
/// named by `event`'s type, or that of `world`, a wrapper world other than the main one, if given.
/// https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm
///
/// # Safety
///
/// The event, and the world if given, must be live.
pub unsafe fn current_event_handler_for_event(
    cx: impl OnMainThread,
    event: &super::event::EventCell,
    world: Option<NonNull<c_void>>,
) -> CurrentEventHandlerValue {
    let main_thread = MainThread::of(cx);
    // SAFETY: The event is live.
    let event = unsafe { super::event::EventRef::from_cell(event, &main_thread) };
    // SAFETY: The event is live, which keeps its current target alive.
    let Some(event_target) = (unsafe { event.core().current_target() }) else {
        return CurrentEventHandlerValue::Null;
    };
    // 2. Let callback be the result of getting the current value of the event handler given eventTarget and name.
    // NB: The event holds a reference to its type, which no script changes before the caller is done with the value.
    let name = event.type_raw();
    match world {
        None => current_value_of_event_handler(event_target, name),
        Some(world) => current_value_of_other_world_event_handler(event_target, name, world)
            .map_or(CurrentEventHandlerValue::Null, CurrentEventHandlerValue::Callback),
    }
}

/// The uncompiled script body in the value of `handler`, if it is still an internal raw uncompiled handler.
///
/// # Safety
///
/// The handler's target must be live, and the call must be made on the main thread.
pub unsafe fn uncompiled_event_handler_body(handler: &UncompiledEventHandler) -> Option<Utf16String> {
    let event_handler = event_handler_maps(&handler.event_target)?.main.get(handler.name)?;
    // SAFETY: The value changes only through set_value(), which the clone does not outlive.
    match unsafe { &*event_handler.value.get() } {
        EventHandlerValue::Uncompiled(body) => Some(body.clone()),
        EventHandlerValue::Callback(_) => None,
    }
}

/// Sets the value of `handler`, whose value was an internal raw uncompiled handler, to `value`, a WebIDL::CallbackType,
/// or to null, as compiling it does.
///
/// # Safety
///
/// The handler's target, and the value if given, must be live, and the call must be made on the main thread.
pub unsafe fn set_uncompiled_event_handler_value(handler: &UncompiledEventHandler, value: Option<NonNull<c_void>>) {
    // NB: Only the handler whose value is still uncompiled is the one that was compiled. Script that ran since may have
    //     set another in its place.
    let Some(event_handler) = event_handler_maps(&handler.event_target).and_then(|maps| maps.main.get(handler.name))
    else {
        return;
    };
    if event_handler.is_uncompiled() {
        event_handler.set_value(EventHandlerValue::Callback(CellMember::new(value)));
    }
}

/// The attribute change steps of the event handler content attributes of GlobalEventHandlers of `element`, given the
/// attribute without a namespace whose local name is the string whose raw word is `local_name`, whose value is now the
/// string whose raw word is `value`, or none, for C++.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
///
/// # Safety
///
/// The element must be live, the caller must hold references to the strings, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_event_handler_attribute_changed(
    element: &super::node::NodeCell,
    local_name: usize,
    value: usize,
    has_value: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    element_event_handler_attribute_changed(
        &mut main_thread,
        element,
        EventHandlerContentAttributes::Global,
        local_name,
        has_value.then_some(value),
    );
}

/// Erases all event listeners and handlers of `event_target`, for C++.
/// https://html.spec.whatwg.org/multipage/webappapis.html#erase-all-event-listeners-and-handlers
///
/// # Safety
///
/// The target must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_erase_all_event_listeners_and_handlers(
    event_target: &super::event_target::EventTargetCell,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let event_target = unsafe { EventTargetRef::from_cell(event_target, &main_thread) };
    erase_all_event_listeners_and_handlers(&mut main_thread, event_target);
}
