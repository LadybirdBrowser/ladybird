/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomEvent, https://dom.spec.whatwg.org/#interface-customevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, Object, Trace, Value, Vm};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEvent, current_high_resolution_time};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world_value::value_for_world_of_call;
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::event::EventInit;

unsafe extern "C" {
    /// The wrapper of an object of an interface implemented in Rust in the wrapper world of the realm, see the
    /// generated bindings.
    fn web_rust_bindings_wrap(realm: *mut c_void, interface_name: u16, cell: *mut c_void) -> *mut c_void;
}

/// The dictionary CustomEventInit of DOM/CustomEvent.idl.
pub(crate) struct CustomEventInit {
    pub(crate) parent: EventInit,
    pub(crate) detail: Value,
}

// https://dom.spec.whatwg.org/#customevent
#[derive(Trace)]
pub(crate) struct CustomEvent {
    event: CppEvent,
    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent-type-bubbles-cancelable-detail-detail
    detail: GcRefCell<Value>,
}

impl Wrappable for CustomEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl CustomEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: CustomEventInit,
    ) -> Ref<CustomEvent> {
        let event = CppEvent::create_for_owner_at(
            time_stamp,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| CustomEvent {
            event,
            detail: GcRefCell::new(event_init.detail),
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: CustomEventInit,
    ) -> WebIdlResult<Ref<CustomEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://dom.spec.whatwg.org/#dom-customevent-detail
    pub(crate) fn detail(&self, cx: &mut CallContext) -> WebIdlResult<Value> {
        let detail = *self.detail.borrow();
        Ok(value_for_world_of_call(cx, detail))
    }

    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent
    pub(crate) fn init_custom_event(
        &self,
        cx: &mut CallContext,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        detail: Value,
    ) -> WebIdlResult<()> {
        // 1. If this’s dispatch flag is set, then return.
        if self.event.dispatched() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize_event(&r#type, bubbles, cancelable);

        // 3. Set this’s detail attribute to detail.
        *self.detail.borrow_mut(cx.vm()) = detail;
        Ok(())
    }
}

/// The Event of a new trusted CustomEvent, for the implementation to fire, whose detail is the wrapper, in the realm of
/// the settings object, of an object of an interface implemented in Rust, whose Web::Bindings::InterfaceName is
/// `interface_name`.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_custom_event_create_with_interface_detail(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    detail_settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    interface_name: u16,
    detail: NonNull<c_void>,
) -> *mut c_void {
    let vm = detail_settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(detail_settings_object).realm();
    // SAFETY: The realm of the settings object is live, and C++ lends the live cell of an object of the interface.
    let wrapper = unsafe { web_rust_bindings_wrap(realm.as_ptr().cast(), interface_name, detail.as_ptr()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("the bindings return the wrapper of the object");
    // SAFETY: The bindings return a live wrapper.
    let detail = Value::from_object(unsafe { Gc::from_non_null(wrapper) });
    create_trusted_custom_event(vm, time_stamp, &r#type.to_utf16_fly_string().into(), detail)
}

/// The Event of a new trusted CustomEvent of the type with the detail whose time stamp is the given one, for the
/// implementation to fire.
pub(crate) fn create_trusted_custom_event(
    vm: &Vm,
    time_stamp: f64,
    r#type: &Utf16String,
    detail: Value,
) -> *mut c_void {
    let event_init = CustomEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        },
        detail,
    };
    let event = CustomEvent::create(vm, time_stamp, r#type, event_init);
    event.event().as_ptr()
}

/// The Event of a new CustomEvent whose type is the empty string, for createEvent().
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_custom_event_create_for_create_event(time_stamp: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = CustomEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        },
        detail: Value::NULL,
    };
    CustomEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), event_init)
        .event()
        .as_ptr()
}
