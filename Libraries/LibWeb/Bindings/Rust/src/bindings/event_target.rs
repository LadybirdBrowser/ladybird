/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The EventTarget that an object of an interface implemented in Rust owns when its interface inherits from
//! EventTarget, which LibWeb implements in C++ (Libraries/LibWeb/Bindings/RustEventTarget.h). The object's wrappers
//! hold it as their wrappable, so that the C++ bindings of EventTarget run on it, and its wrappers are the object's.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{FunctionObject, Gc, Realm, Trace, Value, Vm};
use libweb_rust::dom::event_handlers;
use libweb_rust::dom::event_target::EventTargetCell;

use crate::bindings::callback::{CallbackInterface, event_handler_value};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{relevant_settings_object, settings_object_of_realm};
use crate::bindings::interface::{Interface, Ref, Wrappable, cell_from_abi, cell_into_abi};
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::event::AnyEvent;
use crate::dom::event_handlers::{event_handler_idl_attribute_value, other_world_of_running_script};
use crate::html::window_or_worker_global_scope::{global_scope_objects, global_scope_objects_if_any};
use libweb_rust::dom::node::NodeCell;

unsafe extern "C" {
    fn web_bindings_create_event_target() -> *mut c_void;
    fn web_bindings_set_event_target_owner(
        event_target: *mut c_void,
        owner: *mut c_void,
        steps: &'static EventTargetOwnerSteps,
    );
    fn web_bindings_set_event_listener_list_changed_steps(
        event_target: *mut c_void,
        steps: &'static EventTargetOwnerSteps,
    );
    fn web_bindings_has_event_listener(event_target: *mut c_void, r#type: ak::Span<'_, u8>) -> bool;
    fn web_bindings_has_event_listeners(event_target: *mut c_void) -> bool;
    fn web_bindings_add_event_listener_without_options(
        event_target: *mut c_void,
        r#type: ak::Span<'_, u8>,
        callback: *mut c_void,
    );
    fn web_bindings_remove_event_listener_without_options(
        event_target: *mut c_void,
        r#type: ak::Span<'_, u8>,
        callback: *mut c_void,
    );
    fn web_high_resolution_time_current_high_resolution_time(settings_object: *mut c_void) -> f64;
    pub(crate) fn web_bindings_dispatch_event(target: *mut c_void, event: *mut c_void) -> bool;
    fn web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(
        target: *mut c_void,
        event: *mut c_void,
    ) -> bool;
}

/// The current high resolution time of the global object of the realm, which is the time stamp of an event that is
/// created in the realm. https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
pub(crate) fn current_high_resolution_time(realm: Gc<Realm>) -> f64 {
    // SAFETY: The realm and its global object are live.
    unsafe {
        web_high_resolution_time_current_high_resolution_time(relevant_settings_object(realm.global_object()).as_ptr())
    }
}

/// The current high resolution time of the relevant global object of the node document of `node`, which is the time
/// stamp of an event that the user agent creates for it. https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
pub(crate) fn current_high_resolution_time_of_node_document(node: &NodeCell) -> f64 {
    // SAFETY: The node is live, and LibWeb returns a live settings object.
    unsafe {
        web_high_resolution_time_current_high_resolution_time(web_bindings_relevant_settings_object_of_node_document(
            core::ptr::from_ref(node).cast_mut().cast(),
        ))
    }
}

/// The EventTarget that an object owns.
#[derive(Clone, Trace)]
pub(crate) struct CppEventTarget(CppCell);

/// https://dom.spec.whatwg.org/#get-the-parent
pub(crate) trait GetTheParent: Interface {
    fn get_the_parent(&self) -> Option<CppEventTarget>;
}

/// The steps that run whenever an event listener is added to or removed from the EventTarget of an owner.
pub(crate) trait EventListenerListChanged: Interface {
    fn event_listener_list_changed(this: Ref<Self>);
}

/// What the EventTargets of all owners of one type have in common, which they point to rather than each holding a copy:
/// RustEventTarget::OwnerSteps in Libraries/LibWeb/Bindings/RustEventTarget.h.
#[repr(C)]
#[allow(dead_code, reason = "only LibWeb reads the steps")]
pub(crate) struct EventTargetOwnerSteps {
    interface_name: u16,
    get_the_parent: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    event_listener_list_changed: Option<unsafe extern "C" fn(*mut c_void)>,
}

unsafe extern "C" fn get_the_parent_of<T: GetTheParent>(owner: *mut c_void) -> *mut c_void {
    // SAFETY: LibWeb passes the owner that set_owner() gave it, which is the live cell of an object of T.
    let owner = unsafe { cell_from_abi::<T>(owner) };
    owner
        .get_the_parent()
        .map_or(core::ptr::null_mut(), |parent| parent.as_ptr())
}

unsafe extern "C" fn event_listener_list_changed_of<T: EventListenerListChanged>(owner: *mut c_void) {
    // SAFETY: LibWeb passes the owner that set_owner() gave it, which is the live cell of an object of T.
    T::event_listener_list_changed(unsafe { cell_from_abi::<T>(owner) });
}

struct OwnerStepsOf<T>(core::marker::PhantomData<T>);

impl<T: GetTheParent> OwnerStepsOf<T> {
    const STEPS: EventTargetOwnerSteps = EventTargetOwnerSteps {
        interface_name: T::INTERFACE_NAME,
        get_the_parent: get_the_parent_of::<T>,
        event_listener_list_changed: None,
    };
}

impl<T: GetTheParent + EventListenerListChanged> OwnerStepsOf<T> {
    const STEPS_WITH_EVENT_LISTENER_LIST_CHANGED: EventTargetOwnerSteps = EventTargetOwnerSteps {
        interface_name: T::INTERFACE_NAME,
        get_the_parent: get_the_parent_of::<T>,
        event_listener_list_changed: Some(event_listener_list_changed_of::<T>),
    };
}

impl CppEventTarget {
    pub(crate) fn new() -> Self {
        // SAFETY: LibWeb returns a new, live EventTarget.
        Self(unsafe { CppCell::from_raw(web_bindings_create_event_target()) })
    }

    /// An EventTarget of LibWeb's C++ code, which this keeps alive.
    pub(crate) fn from_lent(event_target: &LentCppCell<cpp_class::EventTarget>) -> Self {
        Self(CppCell::from_lent(event_target))
    }

    /// An EventTarget of LibWeb's C++ code, which this keeps alive.
    ///
    /// # Safety
    ///
    /// `event_target` must be a live EventTarget.
    pub(crate) unsafe fn from_raw(event_target: *mut c_void) -> Self {
        // SAFETY: The caller passes a live EventTarget.
        Self(unsafe { CppCell::from_raw(event_target) })
    }

    pub(crate) fn set_owner<T: GetTheParent>(&self, owner: Ref<T>) {
        let steps: &'static EventTargetOwnerSteps = &OwnerStepsOf::<T>::STEPS;
        // SAFETY: The EventTarget and the owner are live, and the owner keeps the EventTarget alive.
        unsafe { web_bindings_set_event_target_owner(self.as_ptr(), cell_into_abi(owner), steps) };
    }

    /// Runs the owner's event_listener_list_changed() whenever the event listener list changes. The owner must be the
    /// one that set_owner() gave.
    pub(crate) fn set_event_listener_list_changed_steps<T: GetTheParent + EventListenerListChanged>(&self) {
        let steps: &'static EventTargetOwnerSteps = &OwnerStepsOf::<T>::STEPS_WITH_EVENT_LISTENER_LIST_CHANGED;
        // SAFETY: The EventTarget is live.
        unsafe { web_bindings_set_event_listener_list_changed_steps(self.as_ptr(), steps) };
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// Whether the event listener list has a listener for the event type.
    pub(crate) fn has_event_listener(&self, event_type: &str) -> bool {
        // SAFETY: The EventTarget is live, and the type is lent for the call.
        unsafe { web_bindings_has_event_listener(self.as_ptr(), ak::Span::new(event_type.as_bytes())) }
    }

    pub(crate) fn has_event_listeners(&self) -> bool {
        // SAFETY: The EventTarget is live.
        unsafe { web_bindings_has_event_listeners(self.as_ptr()) }
    }

    /// Adds an event listener for the event type whose callback is the function, with no options,
    /// https://dom.spec.whatwg.org/#add-an-event-listener
    pub(crate) fn add_event_listener(
        &self,
        cx: &BrandedCallContext<'_>,
        event_type: &str,
        callback: Gc<FunctionObject>,
    ) {
        let settings_object = settings_object_of_realm(cx.vm(), cx.realm());
        // NB: The IDL callback interface type value of the function, with the settings object of the realm as its
        //     callback context.
        let callback = CallbackInterface::create(cx.vm(), callback.upcast(), &settings_object);
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_add_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// Adds an event listener for the event type whose callback is the EventListener, with no options,
    /// https://dom.spec.whatwg.org/#add-an-event-listener
    pub(crate) fn add_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_add_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// Removes the event listener for the event type whose callback is the EventListener and whose capture is false,
    /// https://dom.spec.whatwg.org/#remove-an-event-listener
    pub(crate) fn remove_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        // SAFETY: The EventTarget and the callback are live, and the type is lent for the call.
        unsafe {
            web_bindings_remove_event_listener_without_options(
                self.as_ptr(),
                ak::Span::new(event_type.as_bytes()),
                callback.as_ptr(),
            );
        }
    }

    /// https://dom.spec.whatwg.org/#concept-event-dispatch
    pub(crate) fn dispatch_event(&self, event: impl Into<AnyEvent>) -> bool {
        // SAFETY: The EventTarget and the event are live.
        unsafe { web_bindings_dispatch_event(self.as_ptr(), event.into().as_ptr()) }
    }

    pub(crate) fn set_has_pending_activity(&self, realm: Gc<Realm>, has_pending_activity: bool) {
        let vm = Vm::of_this_thread();
        let realm = settings_object_of_realm(vm, realm).realm();
        let address = self.as_ptr().addr();
        if has_pending_activity {
            global_scope_objects(vm, realm)
                .objects_with_pending_activity
                .borrow_mut(vm)
                .insert(address, self.clone());
        } else if let Some(objects) = global_scope_objects_if_any(vm, realm) {
            objects.objects_with_pending_activity.borrow_mut(vm).remove(&address);
        }
    }

    /// Returns the legacyOutputDidListenersThrowFlag.
    pub(crate) fn dispatch_event_with_legacy_output_did_listeners_throw_flag(
        &self,
        event: impl Into<AnyEvent>,
    ) -> bool {
        // SAFETY: The EventTarget and the event are live.
        unsafe {
            web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(
                self.as_ptr(),
                event.into().as_ptr(),
            )
        }
    }
}

fn event_target_of(object: &impl Wrappable) -> *mut c_void {
    object
        .cpp_parent()
        .expect("an object with event handler IDL attributes owns an EventTarget")
        .as_ptr()
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
/// NB: Script of a wrapper world other than the main one gets the event handler of its own world, see
///     dom::event_handlers.
pub(crate) fn event_handler_attribute(vm: &Vm, object: &impl Wrappable, event_type: &str) -> Value {
    let name = Utf16FlyString::from_utf8(event_type);
    // SAFETY: The EventTarget and the world are live, and the name is held for the call.
    let value = unsafe {
        event_handlers::event_handler_attribute(
            on_main_thread(vm),
            &*event_target_of(object).cast::<EventTargetCell>(),
            name.raw_identity(),
            event_handlers::EventHandlerOwner::Object,
            other_world_of_running_script(vm),
        )
    };
    event_handler_idl_attribute_value(vm, value)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
/// NB: Script of a wrapper world other than the main one sets the event handler of its own world, see
///     dom::event_handlers.
pub(crate) fn set_event_handler_attribute(vm: &Vm, object: &impl Wrappable, event_type: &str, value: Value) {
    let value = NonNull::new(event_handler_value(vm, value));
    let name = Utf16FlyString::from_utf8(event_type);
    // SAFETY: The EventTarget, the world and the value are live, and the name is held for the call.
    unsafe {
        event_handlers::set_event_handler_attribute_of(
            on_main_thread(vm),
            &*event_target_of(object).cast::<EventTargetCell>(),
            name.raw_identity(),
            event_handlers::EventHandlerOwner::Object,
            other_world_of_running_script(vm),
            value,
        );
    }
}

impl CppEventTarget {
    pub(crate) fn as_cpp_parent(&self) -> Option<NonNull<c_void>> {
        NonNull::new(self.as_ptr())
    }
}
