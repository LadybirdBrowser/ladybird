/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The EventTarget that an object of an interface implemented in Rust owns when its interface inherits from
//! EventTarget, whose cell C++ makes (Libraries/LibWeb/Bindings/RustEventTarget.h). The object's wrappers hold it as
//! their wrappable, so that the bindings of EventTarget run on it, and its wrappers are the object's.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{FunctionObject, Gc, Realm, Trace, Value, Vm};
use libsnapshot_rust::{SnapshotInParts, Writer};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::event_handlers;
use libweb_rust::dom::event_target::{
    EVENT_TARGET_IS_RUST_EVENT_TARGET, EventTargetCell, EventTargetOwnerSteps, RustEventTargetCore,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::prefix::EventTargetPrefix;

use crate::bindings::callback::{CallbackInterface, event_handler_value};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Interface, Ref, Wrappable, cell_from_abi, cell_into_abi};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::event::AnyEvent;
use crate::dom::event_handlers::{event_handler_idl_attribute_value, other_world_of_running_script};
use crate::dom::event_target::{FlattenedOptions, add_an_event_listener, dispatch};
use crate::html::window_or_worker_global_scope::{global_scope_objects, global_scope_objects_if_any};

unsafe extern "C" {
    fn web_bindings_create_event_target() -> *mut c_void;
}

/// The EventTarget that an object owns.
#[derive(Clone, Trace)]
pub(crate) struct CppEventTarget(CppCell);

/// For an object that the page has anyway, so that the file has no listeners of it.
impl SnapshotInParts for CppEventTarget {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if self.has_event_listeners() {
            writer.refuse("an event listener");
        }
        self.refuse_what_files_with_listeners_lack(writer);
    }
}

/// The steps that run whenever an event listener is added to or removed from the EventTarget of an owner.
pub(crate) trait EventListenerListChanged: Interface {
    fn event_listener_list_changed(this: Ref<Self>);
}

unsafe fn get_the_parent_of<T: Interface>(owner: NonNull<c_void>) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: The owner is the one that set_owner() gave, which is the live cell of an object of T.
    let owner = unsafe { cell_from_abi::<T>(owner.as_ptr()) };
    owner.get_the_parent().map(|parent| NonNull::from(parent.cell()))
}

unsafe fn event_listener_list_changed_of<T: EventListenerListChanged>(owner: NonNull<c_void>) {
    // SAFETY: The owner is the one that set_owner() gave, which is the live cell of an object of T.
    T::event_listener_list_changed(unsafe { cell_from_abi::<T>(owner.as_ptr()) });
}

struct OwnerStepsOf<T>(core::marker::PhantomData<T>);

impl<T: Interface> OwnerStepsOf<T> {
    const STEPS: EventTargetOwnerSteps = EventTargetOwnerSteps {
        interface_name: T::INTERFACE_NAME,
        get_the_parent: get_the_parent_of::<T>,
        event_listener_list_changed: None,
    };
}

impl<T: EventListenerListChanged> OwnerStepsOf<T> {
    const STEPS_WITH_EVENT_LISTENER_LIST_CHANGED: EventTargetOwnerSteps = EventTargetOwnerSteps {
        interface_name: T::INTERFACE_NAME,
        get_the_parent: get_the_parent_of::<T>,
        event_listener_list_changed: Some(event_listener_list_changed_of::<T>),
    };
}

/// An EventTarget, which this does not keep alive.
#[derive(Clone, Trace)]
pub(crate) struct WeakCppEventTarget(WeakCppCell);

impl WeakCppEventTarget {
    pub(crate) fn new(vm: &Vm, event_target: &CppEventTarget) -> Self {
        Self(WeakCppCell::new(vm, &event_target.0))
    }

    pub(crate) fn get(&self) -> Option<CppEventTarget> {
        self.0.get().map(CppEventTarget)
    }
}

impl CppEventTarget {
    /// Refuses the page for what the file lacks about a target whose listeners it has, see SavedListeners.
    pub(crate) fn refuse_what_files_with_listeners_lack(&self, writer: &mut Writer<'_>) {
        // SAFETY: The EventTarget is live.
        unsafe { EventTargetPrefix::of(self.0.non_null()) }.refuse_what_files_lack(writer);
    }

    /// The object of an interface implemented in Rust that owns the target, if one does.
    pub(crate) fn owner(&self) -> Option<NonNull<c_void>> {
        self.has_flag(EVENT_TARGET_IS_RUST_EVENT_TARGET)
            .then(|| self.rust_event_target_core().owner())
    }

    pub(crate) fn new() -> Self {
        // SAFETY: LibWeb returns a new, live EventTarget.
        Self(unsafe { CppCell::from_raw(web_bindings_create_event_target()) })
    }

    pub(crate) fn of_node(node: &NodeCell) -> Self {
        Self(CppCell::of_node(node))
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

    fn rust_event_target_core(&self) -> &RustEventTargetCore {
        let cx = on_main_thread(Vm::of_this_thread());
        assert!(dom_bindings::event_target_has_flag(
            cx,
            self.cell(),
            EVENT_TARGET_IS_RUST_EVENT_TARGET
        ));
        // SAFETY: The EventTarget is a live RustEventTarget.
        unsafe { RustEventTargetCore::of(self.0.non_null()) }
    }

    /// Whether set_owner() has to be called for it.
    pub(crate) fn lacks_owner(&self) -> bool {
        self.has_flag(EVENT_TARGET_IS_RUST_EVENT_TARGET) && !self.rust_event_target_core().has_owner()
    }

    pub(super) fn set_owner<T: Interface>(&self, owner: Ref<T>) {
        let steps: &'static EventTargetOwnerSteps = &OwnerStepsOf::<T>::STEPS;
        let owner = NonNull::new(cell_into_abi(owner)).expect("the owner has a cell");
        // SAFETY: The steps take the live cell of an object of T.
        unsafe { self.rust_event_target_core().set_owner(owner, steps) };
    }

    /// Runs the owner's event_listener_list_changed() whenever the event listener list changes. The owner must be the
    /// one that set_owner() gave.
    pub(crate) fn set_event_listener_list_changed_steps<T: EventListenerListChanged>(&self) {
        let steps: &'static EventTargetOwnerSteps = &OwnerStepsOf::<T>::STEPS_WITH_EVENT_LISTENER_LIST_CHANGED;
        // SAFETY: The steps take the live cell of an object of T, whose interface name they have.
        unsafe { self.rust_event_target_core().set_owner_steps(steps) };
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn non_null(&self) -> NonNull<c_void> {
        self.0.non_null()
    }

    pub(crate) fn cell(&self) -> &EventTargetCell {
        // SAFETY: The EventTarget is live.
        unsafe { &*self.as_ptr().cast::<EventTargetCell>() }
    }

    /// Whether any of `flags`, the flags of the target's core, are set.
    pub(crate) fn has_flag(&self, flags: u8) -> bool {
        dom_bindings::event_target_has_flag(on_main_thread(Vm::of_this_thread()), self.cell(), flags)
    }

    /// Whether the event listener list has a listener for the event type.
    pub(crate) fn has_event_listener(&self, event_type: &str) -> bool {
        let cx = on_main_thread(Vm::of_this_thread());
        dom_bindings::has_event_listener(cx, self.cell(), &Utf16FlyString::from_utf8(event_type))
    }

    pub(crate) fn has_event_listeners(&self) -> bool {
        dom_bindings::has_event_listeners(on_main_thread(Vm::of_this_thread()), self.cell())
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
        self.add_event_listener_without_options(event_type, &callback);
    }

    /// Adds an event listener for the event type whose callback is the EventListener, with no options,
    /// https://dom.spec.whatwg.org/#add-an-event-listener
    pub(crate) fn add_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        let callback = callback.cell();
        add_an_event_listener(
            Vm::of_this_thread(),
            self.cell(),
            Utf16FlyString::from_utf8(event_type),
            Some((callback.callback_object(), callback.callback_context())),
            Some(callback),
            FlattenedOptions::default(),
        );
    }

    /// Removes the event listener for the event type whose callback is the EventListener and whose capture is false,
    /// https://dom.spec.whatwg.org/#remove-an-event-listener
    pub(crate) fn remove_event_listener_without_options(&self, event_type: &str, callback: &CallbackInterface) {
        // SAFETY: The callback is a live object.
        unsafe {
            dom_bindings::remove_event_listener(
                on_main_thread(Vm::of_this_thread()),
                self.cell(),
                &Utf16FlyString::from_utf8(event_type),
                callback.callback_object().as_non_null().cast(),
                false,
            );
        }
    }

    /// https://dom.spec.whatwg.org/#concept-event-dispatch
    pub(crate) fn dispatch_event(&self, event: impl Into<AnyEvent>) -> bool {
        dispatch(Vm::of_this_thread(), self.cell(), event.into())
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

    /// Whether the target has pending activity in the global object of the realm.
    pub(crate) fn has_pending_activity(&self, realm: Gc<Realm>) -> bool {
        global_scope_objects_if_any(Vm::of_this_thread(), realm).is_some_and(|objects| {
            objects
                .objects_with_pending_activity
                .borrow()
                .contains_key(&self.as_ptr().addr())
        })
    }

    /// Returns the legacyOutputDidListenersThrowFlag.
    pub(crate) fn dispatch_event_with_legacy_output_did_listeners_throw_flag(
        &self,
        event: impl Into<AnyEvent>,
    ) -> bool {
        dom_bindings::dispatch_event_with_legacy_output_did_listeners_throw_flag(
            on_main_thread(Vm::of_this_thread()),
            event.into().cell(),
            self.cell(),
        )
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
