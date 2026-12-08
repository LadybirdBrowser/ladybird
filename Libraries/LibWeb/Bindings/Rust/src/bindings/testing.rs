/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the C++ unit tests of LibWeb do with script, through the typed functions of
//! Libraries/LibWeb/Bindings/Testing.cpp: evaluate source text in the realm of a settings object and look at the value
//! it completes with, and hand script the wrapper of an object.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    DEFAULT_ATTRIBUTES, ExecutionContext, Gc, Object, PropertyKey, Realm, Script, ThrowCompletionOr, Value, Vm,
    host_data_of, is_host_instance_of, wrappable_of,
};

use crate::bindings::CallContext;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::wrap;
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::wrapper::wrap_rust_interface_object;
use crate::bindings::wrapper::{
    has_wrapper_in_realm, web_bindings_rust_interface_wrapper_host_class, wrap_wrappable_in_realm,
};
use crate::html::environments::{
    clean_up_after_running_script, prepare_to_run_script, realm_execution_context_of_cell,
};
use crate::web_rtc::rtc_encoded_audio_frame::{RTCEncodedAudioFramePacket, create_frame};

/// Bindings::ScriptResultForTesting::Type.
#[repr(u8)]
enum ScriptResultType {
    Undefined = 0,
    Null = 1,
    Boolean = 2,
    Number = 3,
    String = 4,
    Object = 5,
    Throw = 6,
}

/// What Testing.cpp builds a Bindings::ScriptResultForTesting from.
#[repr(C)]
pub struct ScriptResultForTestingAbi {
    result_type: u8,
    boolean: bool,
    number: f64,
    /// A raw AK::Utf16String handed over: the string, or what the thrown value or the object converts to without side
    /// effects.
    string: usize,
    /// The Bindings::Wrappable that the object wraps, if it wraps one.
    wrappable: *mut c_void,
    /// The cell of the object of an interface implemented in Rust that the object wraps, if it wraps one.
    rust_interface_cell: *mut c_void,
}

/// Parses the source text as a classic script in the realm of the settings object, runs it with the settings object
/// prepared to run script, and writes what it completes with to `result`.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_evaluate_script_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    source: LentUtf16String<'_>,
    result: &mut ScriptResultForTestingAbi,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let completion = evaluate(vm, settings_object.realm(), &source.to_utf16_string(), |script| {
        prepare_to_run_script(vm, &settings_object);
        let completion = vm.run_script(script, None);
        clean_up_after_running_script(vm, &settings_object);
        completion
    });
    write_result(completion, result);
}

/// Parses the source text as a classic script in the realm of the realm execution context, a cell from
/// create_a_new_javascript_realm(), runs it with the context pushed onto the execution context stack, and writes what it
/// completes with to `result`.
///
/// # Safety
///
/// `realm_execution_context` must be a live cell of a realm execution context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_evaluate_script_in_realm_for_testing(
    realm_execution_context: NonNull<c_void>,
    source: LentUtf16String<'_>,
    result: &mut ScriptResultForTestingAbi,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let execution_context = unsafe { realm_execution_context_of_cell(realm_execution_context) };
    let completion = evaluate(
        vm,
        realm_of_execution_context(execution_context),
        &source.to_utf16_string(),
        |script| {
            vm.push_execution_context(execution_context);
            let completion = vm.run_script(script, None);
            assert_eq!(vm.pop_execution_context(), execution_context);
            completion
        },
    );
    write_result(completion, result);
}

/// The realm of a realm execution context, which the caller keeps alive.
fn realm_of_execution_context(execution_context: NonNull<ExecutionContext>) -> Gc<Realm> {
    // SAFETY: The caller keeps the context alive.
    unsafe { execution_context.as_ref() }
        .realm()
        .expect("a realm execution context has a realm")
}

/// Parses the source text in the realm and runs the script with `run`. A syntax error completes as a throw of its
/// message. Clears the kept objects of the agent afterwards, as a microtask checkpoint would, so that a test sees the
/// targets of WeakRefs collected once nothing else references them.
fn evaluate(
    vm: &Vm,
    realm: Gc<Realm>,
    source: &Utf16String,
    run: impl FnOnce(Gc<Script>) -> ThrowCompletionOr<Value>,
) -> Result<Value, Utf16String> {
    let completion = match Script::parse(vm, source, realm) {
        Ok(script) => run(script).map_err(|throw| throw.value().to_utf16_string_without_side_effects()),
        Err(parser_errors) => Err(Utf16String::from_utf8(
            &parser_errors.first().map(ToString::to_string).unwrap_or_default(),
        )),
    };
    vm.finish_execution_generation();
    completion
}

fn write_result(completion: Result<Value, Utf16String>, result: &mut ScriptResultForTestingAbi) {
    *result = ScriptResultForTestingAbi {
        result_type: ScriptResultType::Undefined as u8,
        boolean: false,
        number: 0.0,
        string: 0,
        wrappable: core::ptr::null_mut(),
        rust_interface_cell: core::ptr::null_mut(),
    };
    let value = match completion {
        Ok(value) => value,
        Err(message) => {
            result.result_type = ScriptResultType::Throw as u8;
            result.string = message.into_raw();
            return;
        }
    };
    if value.is_null() {
        result.result_type = ScriptResultType::Null as u8;
    } else if value.is_boolean() {
        result.result_type = ScriptResultType::Boolean as u8;
        result.boolean = value.as_bool();
    } else if value.is_number() {
        result.result_type = ScriptResultType::Number as u8;
        result.number = value.as_f64();
    } else if value.is_string() {
        result.result_type = ScriptResultType::String as u8;
        result.string = value.to_utf16_string_without_side_effects().into_raw();
    } else if value.is_object() {
        result.result_type = ScriptResultType::Object as u8;
        result.string = value.to_utf16_string_without_side_effects().into_raw();
        let object = value.as_object();
        result.wrappable = wrappable_of(&object).map_or(core::ptr::null_mut(), NonNull::as_ptr);
        if is_host_instance_of(&object, &web_bindings_rust_interface_wrapper_host_class) {
            result.rust_interface_cell = host_data_of(&object).map_or(core::ptr::null_mut(), NonNull::as_ptr);
        }
    }
}

/// Defines a property of the name on the global object of the realm, whose value is the wrapper.
fn define_global(vm: &Vm, realm: Gc<Realm>, name: &LentUtf16FlyString<'_>, wrapper: Gc<Object>) {
    realm.global_object().define_direct_property(
        vm,
        &PropertyKey::from(name.to_utf16_fly_string()),
        Value::from_object(wrapper),
        DEFAULT_ATTRIBUTES,
    );
}

/// Defines a property of the name on the global object of the realm of the realm execution context, a cell from
/// create_a_new_javascript_realm(), whose value is the wrapper of the wrappable in that realm.
///
/// # Safety
///
/// `realm_execution_context` must be a live cell of a realm execution context, and `wrappable` a live
/// Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_define_global_in_realm_for_testing(
    realm_execution_context: NonNull<c_void>,
    name: LentUtf16FlyString<'_>,
    wrappable: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let realm = realm_of_execution_context(unsafe { realm_execution_context_of_cell(realm_execution_context) });
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, wrappable) };
    define_global(vm, realm, &name, wrapper);
}

/// Defines a property of the name on the global object of the realm of the settings object, whose value is the wrapper
/// of the wrappable in that realm.
///
/// # Safety
///
/// `wrappable` must be a live Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_define_global_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    name: LentUtf16FlyString<'_>,
    wrappable: NonNull<c_void>,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, wrappable) };
    define_global(vm, realm, &name, wrapper);
}

/// Defines a property of the name on the global object of the realm of the settings object, whose value is the wrapper
/// in that realm of a new RTCEncodedAudioFrame of the payload and the fields of an RTP packet, as a frame enters a
/// script transform.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_define_rtc_encoded_audio_frame_global_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    name: LentUtf16FlyString<'_>,
    payload: ak::Span<'_, u8>,
    ssrc: u32,
    payload_type: u8,
    rtp_timestamp: u32,
    sequence_number: u16,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    let packet = RTCEncodedAudioFramePacket {
        ssrc,
        payload_type,
        rtp_timestamp,
        sequence_number,
    };
    let frame = create_frame(vm, realm, payload, &packet);
    let wrapper = wrap(&CallContext::new(vm, realm), frame);
    define_global(vm, realm, &name, wrapper);
}

/// Defines a property of the name on the global object of the realm of the settings object, whose value is the wrapper
/// in that realm of the object of the interface implemented in Rust, whose cell starts at `cell`.
///
/// # Safety
///
/// `cell` must be the live cell of an object of the interface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_define_rust_interface_global_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    name: LentUtf16FlyString<'_>,
    interface_name: u16,
    cell: NonNull<c_void>,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    // SAFETY: The realm is live, the caller passes the live cell of an object of the interface, and the generated
    //         bindings return its live wrapper.
    let wrapper = unsafe {
        let wrapper = wrap_rust_interface_object(realm.as_ptr().cast(), interface_name, cell.as_ptr());
        Gc::<Object>::from_non_null(NonNull::new(wrapper.cast::<Object>()).expect("a wrapper of the object is created"))
    };
    define_global(vm, realm, &name, wrapper);
}

/// Whether the wrappable has a wrapper in the realm of the settings object, without creating one.
///
/// # Safety
///
/// `wrappable` must be a live Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_has_wrapper_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    wrappable: NonNull<c_void>,
) -> bool {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    // SAFETY: Guaranteed by the caller.
    unsafe { has_wrapper_in_realm(vm, realm, wrappable) }
}

/// Whether the wrappable has a wrapper in the realm of the realm execution context, a cell from
/// create_a_new_javascript_realm(), without creating one.
///
/// # Safety
///
/// `realm_execution_context` must be a live cell of a realm execution context, and `wrappable` a live
/// Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_has_wrapper_in_realm_for_testing(
    realm_execution_context: NonNull<c_void>,
    wrappable: NonNull<c_void>,
) -> bool {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let realm = realm_of_execution_context(unsafe { realm_execution_context_of_cell(realm_execution_context) });
    // SAFETY: Guaranteed by the caller.
    unsafe { has_wrapper_in_realm(vm, realm, wrappable) }
}
