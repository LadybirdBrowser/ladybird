/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callbacks of the event listeners and the observers that LibWeb's C++ code creates for itself, whose objects are
//! built-in functions that run C++ steps.

use core::ffi::c_void;

use libjs_rust::api::{NativeFunction, PropertyKey, Value};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::dom::event::AnyEvent;

unsafe extern "C" {
    /// Runs the WebIDL::NativeCallbackSteps with the DOM::Event, or with null.
    fn web_webidl_run_native_callback_steps(steps: *mut c_void, event: *mut c_void);
}

/// A new WebIDL::CallbackType, for C++, whose object is CreateBuiltinFunction(behaviour, 0, "", « », realm) in the realm
/// of the settings object, which is its callback context. The behaviour runs the steps with the event that its first
/// argument is the wrapper of, or with null if it is not one, and returns undefined.
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_native_callback(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    steps: &LentCppCell<cpp_class::NativeCallbackSteps>,
) -> *mut c_void {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let function = NativeFunction::create(
        vm,
        CppCell::from_lent(steps),
        |vm, steps| {
            let event = AnyEvent::of_value(vm.argument(0)).map_or(core::ptr::null_mut(), |event| event.as_ptr());
            // SAFETY: The function keeps the steps alive, and the argument keeps the event alive.
            unsafe { web_webidl_run_native_callback_steps(steps.as_ptr(), event) };
            Ok(Value::UNDEFINED)
        },
        0,
        const { &PropertyKey::from_constant_string("") },
        Some(settings_object.realm()),
        None,
        None,
    );
    CallbackFunction::create(vm, function.upcast(), &settings_object).as_ptr()
}
