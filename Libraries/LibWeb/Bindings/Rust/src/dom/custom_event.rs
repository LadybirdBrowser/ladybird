/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomEvent, https://dom.spec.whatwg.org/#interface-customevent

use core::cell::Cell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::bindings::wrapper::wrap_rust_interface_object;
use crate::dom::event::{Event, EventInit};

/// The dictionary CustomEventInit of DOM/CustomEvent.idl.
pub(crate) struct CustomEventInit {
    pub(crate) parent: EventInit,
    pub(crate) detail: StoredValue,
}

// https://dom.spec.whatwg.org/#customevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct CustomEvent {
    event: Event,
    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent-type-bubbles-cancelable-detail-detail
    detail: Cell<StoredValue>,
}

impl Inherits<Event> for CustomEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for CustomEvent {}

impl CustomEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: CustomEventInit,
    ) -> Ref<CustomEvent> {
        let event = Event::new_at::<CustomEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| CustomEvent {
            event,
            detail: Cell::new(event_init.detail),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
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

    // https://dom.spec.whatwg.org/#dom-customevent-detail
    pub(crate) fn detail<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.detail.get().load(cx))
    }

    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent
    pub(crate) fn init_custom_event<'w>(
        &self,
        _: &mut BrandedCallContext<'w>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        detail: world::Value<'w>,
    ) -> WebIdlResult<()> {
        // 1. If this’s dispatch flag is set, then return.
        if self.event.core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize(&r#type, bubbles, cancelable);

        // 3. Set this’s detail attribute to detail.
        self.detail.set(StoredValue::store(detail));
        Ok(())
    }
}

/// `interface_name` is the Web::Bindings::InterfaceName of the detail.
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
    let wrapper = unsafe { wrap_rust_interface_object(realm.as_ptr().cast(), interface_name, detail.as_ptr()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("the bindings return the wrapper of the object");
    // SAFETY: The bindings return a live wrapper.
    let detail = Value::from_object(unsafe { Gc::from_non_null(wrapper) });
    create_trusted_custom_event(vm, time_stamp, &r#type.to_utf16_fly_string().into(), detail)
}

pub(crate) fn create_trusted_custom_event(
    vm: &Vm,
    time_stamp: f64,
    r#type: &Utf16String,
    detail: Value,
) -> *mut c_void {
    let event_init = CustomEventInit {
        parent: EventInit::default(),
        detail: detail.into(),
    };
    let event = CustomEvent::create(vm, time_stamp, r#type, event_init);
    cell_into_abi(event)
}

pub(crate) fn create_custom_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<CustomEvent> {
    let event_init = CustomEventInit {
        parent: EventInit::default(),
        detail: StoredValue::NULL,
    };
    CustomEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), event_init)
}
