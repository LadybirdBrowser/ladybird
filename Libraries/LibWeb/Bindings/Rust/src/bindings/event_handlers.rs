/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event handler IDL attributes of the event target interfaces implemented in C++,
//! https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
//!
//! The generated bindings describe each in a line of the table EVENT_HANDLER_ATTRIBUTES, and its getter and setter are
//! event_handler_getter() and event_handler_setter() for its number in the table, which the compiler specializes for
//! the attribute. The C++ bindings define the attribute on its interface prototype object, or on the global object for
//! a global interface, through web_rust_define_event_handler_attribute(), at its place among the members of the
//! interface. The event handlers themselves stay in the event handler map of the C++ EventTarget, and
//! dom::event_handlers compiles those whose value is uncompiled.

use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use ak::Utf16FlyString;
use libjs_rust::api::{JSHostClass, RawNativeFunctionPointer, ThrowCompletionOr, Value, Vm};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::dom_event_target::{
    this_event_target_of_host_class, this_global_scope, this_window, window_of_this_value,
};
use crate::bindings::dom_node::this_node;
use crate::bindings::generated::event_handler_attributes::{
    EVENT_HANDLER_ATTRIBUTE_ACCESSORS, EVENT_HANDLER_ATTRIBUTES,
};
use crate::bindings::interface::{SecurityCheckType, define_attribute, entry_point_arguments};
use crate::dom::event_handlers::{UncompiledEventHandler, event_handler_idl_attribute_value};

unsafe extern "C" {
    /// Steps 1 to 3 of the getter of the event handler IDL attribute, up to getting the current value of the event
    /// handler whose name is the interned string whose raw word is `event_type`, of the event target that `owner` gives
    /// for the object: the callback, a WebIDL::CallbackType, or null. Writes an event handler whose value is uncompiled
    /// to `uncompiled_handler`, and returns null.
    fn web_html_event_handler_attribute(
        object: *mut c_void,
        event_type: usize,
        owner: EventHandlerOwner,
        uncompiled_handler: *mut UncompiledEventHandler,
    ) -> *mut c_void;

    /// Sets the event handler whose name is the interned string whose raw word is `event_type`, of the event target
    /// that `owner` gives for the object, to the value converted to an EventHandler, given as its object, or null.
    fn web_html_set_event_handler_attribute(
        object: *mut c_void,
        event_type: usize,
        owner: EventHandlerOwner,
        value: *mut c_void,
    );
}

/// The objects that an event handler IDL attribute is on, as its getter and setter check the this value.
#[derive(Clone, Copy)]
pub(crate) enum EventHandlerReceiver {
    /// The nodes of a node class.
    Node(NodeClassId),
    Window,
    /// The worker global scopes that have the EventTarget core flag.
    GlobalScope(u8),
    /// The event targets whose wrappers are of the wrapper host class that the C++ bindings pass when they define the
    /// attribute, or of one that derives from it.
    Object,
}

/// The event target whose event handler an attribute gets and sets, given the object that the attribute is on.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum EventHandlerOwner {
    /// The object itself.
    Object = 0,
    /// The object, an HTMLElement, unless it is a body or frameset element and the event handler is one of the
    /// Window-reflecting body element event handler set, whose owner is the Window of its node document.
    HTMLElement = 1,
    /// The Window of the node document of the object, a body or frameset element.
    BodyOrFrameSet = 2,
    /// The object, a DedicatedWorkerGlobalScope, whose onmessage setter also enables the port message queue of its
    /// inside port.
    DedicatedWorkerGlobalScopeMessage = 3,
}

/// An event handler IDL attribute of an interface implemented in C++.
pub(crate) struct EventHandlerAttribute {
    receiver: EventHandlerReceiver,
    /// The name of the interface, for the TypeError of a this value that is not one of its objects.
    interface: &'static str,
    name: &'static str,
    /// The event handler event type, which names the event handler.
    event_type: &'static str,
    owner: EventHandlerOwner,
    legacy_lenient_this: bool,
}

impl EventHandlerAttribute {
    pub(crate) const fn new(
        receiver: EventHandlerReceiver,
        interface: &'static str,
        name: &'static str,
        event_type: &'static str,
        owner: EventHandlerOwner,
    ) -> Self {
        Self {
            receiver,
            interface,
            name,
            event_type,
            owner,
            legacy_lenient_this: false,
        }
    }

    /// The attribute, which is [LegacyLenientThis].
    pub(crate) const fn with_legacy_lenient_this(self) -> Self {
        Self {
            legacy_lenient_this: true,
            ..self
        }
    }
}

/// Defines the table of the event handler IDL attributes, EVENT_HANDLER_ATTRIBUTES, from a line for each that gives
/// its number, and the getter and the setter of each, EVENT_HANDLER_ATTRIBUTE_ACCESSORS.
macro_rules! event_handler_attributes {
    ($($number:literal => $attribute:expr,)*) => {
        pub(crate) const EVENT_HANDLER_ATTRIBUTES: &[crate::bindings::event_handlers::EventHandlerAttribute] =
            &[$($attribute),*];

        pub(crate) static EVENT_HANDLER_ATTRIBUTE_ACCESSORS: &[[libjs_rust::api::RawNativeFunctionPointer; 2]] = &[$([
            libjs_rust::api::raw_native!(crate::bindings::event_handlers::event_handler_getter::<$number>),
            libjs_rust::api::raw_native!(crate::bindings::event_handlers::event_handler_setter::<$number>),
        ]),*];

        const _: () = {
            let mut number = 0;
            $(
                assert!($number == number, "the event handler IDL attributes are numbered in order");
                number += 1;
            )*
            let _ = number;
        };
    };
}
pub(crate) use event_handler_attributes;

/// The raw words of the interned event types that are not short strings, by the numbers of the attributes, which
/// web_rust_define_event_handler_attribute() interns before it defines the attribute.
static INTERNED_EVENT_TYPES: [AtomicUsize; EVENT_HANDLER_ATTRIBUTES.len()] =
    [const { AtomicUsize::new(0) }; EVENT_HANDLER_ATTRIBUTES.len()];

/// The wrapper host classes by the numbers of the attributes whose receiver is EventHandlerReceiver::Object, which
/// web_rust_define_event_handler_attribute() records before it defines the attribute.
static HOST_CLASSES: [AtomicPtr<JSHostClass>; EVENT_HANDLER_ATTRIBUTES.len()] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; EVENT_HANDLER_ATTRIBUTES.len()];

/// The raw word of the interned event type of the attribute of the number.
#[inline(always)]
fn event_type<const NUMBER: usize>() -> usize {
    match const { ak::utf16_short_string_raw(EVENT_HANDLER_ATTRIBUTES[NUMBER].event_type) } {
        Some(raw) => raw,
        None => {
            let raw = INTERNED_EVENT_TYPES[NUMBER].load(Ordering::Relaxed);
            debug_assert_ne!(raw, 0, "the event type is interned before the attribute is defined");
            raw
        }
    }
}

/// The object that the getter or the setter of the attribute of the number runs on, as the start of its cell.
#[inline(always)]
fn this_object<const NUMBER: usize>(vm: &Vm, check_type: SecurityCheckType) -> ThrowCompletionOr<*mut c_void> {
    let interface = const { EVENT_HANDLER_ATTRIBUTES[NUMBER].interface };
    let name = const { EVENT_HANDLER_ATTRIBUTES[NUMBER].name };
    Ok(match const { EVENT_HANDLER_ATTRIBUTES[NUMBER].receiver } {
        EventHandlerReceiver::Node(class) => {
            let (node, _) = this_node(vm, class, interface, name, check_type)?;
            NonNull::from(node.cell()).cast().as_ptr()
        }
        EventHandlerReceiver::Window => {
            let (window, _) = this_window(vm, name, check_type)?;
            NonNull::from(window.cell()).cast().as_ptr()
        }
        EventHandlerReceiver::GlobalScope(flag) => {
            let (global_scope, _) = this_global_scope(vm, flag, interface)?;
            NonNull::from(global_scope.cell()).cast().as_ptr()
        }
        EventHandlerReceiver::Object => {
            let host_class = HOST_CLASSES[NUMBER].load(Ordering::Relaxed);
            debug_assert!(
                !host_class.is_null(),
                "the host class is recorded before the attribute is defined"
            );
            // SAFETY: The C++ bindings pass a host class that lives for as long as the program runs.
            let host_class = unsafe { &*host_class };
            let (target, _) = this_event_target_of_host_class(vm, host_class, interface, name, check_type)?;
            NonNull::from(target.cell()).cast().as_ptr()
        }
    })
}

/// The getter of the event handler IDL attribute of the number.
/// NB: It is inlined into the native function that calls it, which is its only caller.
#[inline(always)]
pub(crate) fn event_handler_getter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    // NB: The C++ bindings throw for a this value of another interface even where the attribute is
    //     [LegacyLenientThis], which the getter does too.
    let object = this_object::<NUMBER>(vm, SecurityCheckType::Getter)?;
    let owner = const { EVENT_HANDLER_ATTRIBUTES[NUMBER].owner };
    let mut uncompiled_handler = UncompiledEventHandler::none();
    // SAFETY: The object is live, the event type is interned for as long as the program runs, and the out parameter
    //         outlives the call.
    let callback =
        unsafe { web_html_event_handler_attribute(object, event_type::<NUMBER>(), owner, &raw mut uncompiled_handler) };
    Ok(event_handler_idl_attribute_value(vm, callback, &uncompiled_handler))
}

/// The setter of the event handler IDL attribute of the number.
/// NB: It is inlined into the native function that calls it, which is its only caller.
#[inline(always)]
pub(crate) fn event_handler_setter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let value = vm.argument(0);
    let object = if const {
        EVENT_HANDLER_ATTRIBUTES[NUMBER].legacy_lenient_this
            && matches!(EVENT_HANDLER_ATTRIBUTES[NUMBER].receiver, EventHandlerReceiver::Window)
    } {
        // NB: The C++ bindings perform the security check of a Window attribute before the implementation check,
        //     outside of what [LegacyLenientThis] lets through, which the setter does too.
        match window_of_this_value(
            vm,
            const { EVENT_HANDLER_ATTRIBUTES[NUMBER].name },
            SecurityCheckType::Setter,
        )? {
            Some((window, _)) => NonNull::from(window.cell()).cast().as_ptr(),
            // https://webidl.spec.whatwg.org/#LegacyLenientThis
            None => return Ok(Value::UNDEFINED),
        }
    } else {
        match this_object::<NUMBER>(vm, SecurityCheckType::Setter) {
            Ok(object) => object,
            // https://webidl.spec.whatwg.org/#LegacyLenientThis
            Err(_) if const { EVENT_HANDLER_ATTRIBUTES[NUMBER].legacy_lenient_this } => return Ok(Value::UNDEFINED),
            Err(error) => return Err(error),
        }
    };
    let owner = const { EVENT_HANDLER_ATTRIBUTES[NUMBER].owner };
    // NB: EventHandler is [LegacyTreatNonObjectAsNull], so a value that is not an object sets the handler to null.
    let value = if value.is_object() {
        value.as_object().as_ptr().cast()
    } else {
        core::ptr::null_mut()
    };
    // SAFETY: The object and the value are live, and the event type is interned for as long as the program runs.
    unsafe { web_html_set_event_handler_attribute(object, event_type::<NUMBER>(), owner, value) };
    Ok(Value::UNDEFINED)
}

/// Defines the event handler IDL attribute of the number on an interface prototype object, or on the global object
/// for Window, as the C++ bindings of its interface would define the attribute.
///
/// # Safety
///
/// The pointers must be the VM, a realm and the interface prototype object or the global object of the realm, the
/// number that of an event handler IDL attribute of the interface, and the host class the wrapper host class of the
/// interface, which lives for as long as the program runs, where the attribute's receiver is
/// EventHandlerReceiver::Object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_define_event_handler_attribute(
    vm: *mut c_void,
    realm: *mut c_void,
    object: *mut c_void,
    number: usize,
    host_class: *const JSHostClass,
) {
    // SAFETY: The caller passes live pointers.
    let (vm, realm, object) = unsafe { entry_point_arguments(vm, realm, object) };
    let attribute = &EVENT_HANDLER_ATTRIBUTES[number];
    if let EventHandlerReceiver::Object = attribute.receiver {
        debug_assert!(
            !host_class.is_null(),
            "the C++ bindings pass the host class of the interface"
        );
        HOST_CLASSES[number].store(host_class.cast_mut(), Ordering::Relaxed);
    }
    if ak::utf16_short_string_raw(attribute.event_type).is_none() {
        let interned = &INTERNED_EVENT_TYPES[number];
        if interned.load(Ordering::Relaxed) == 0 {
            // NB: The interned string lives for as long as the program does, as its raw word is never released.
            let event_type = Utf16FlyString::from_utf8(attribute.event_type);
            interned.store(event_type.raw_identity(), Ordering::Relaxed);
            core::mem::forget(event_type);
        }
    }
    let [getter, setter]: [RawNativeFunctionPointer; 2] = EVENT_HANDLER_ATTRIBUTE_ACCESSORS[number];
    define_attribute(vm, realm, object, attribute.name, getter, setter);
}
