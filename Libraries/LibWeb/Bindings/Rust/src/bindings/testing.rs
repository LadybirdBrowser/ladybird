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
    Array, DEFAULT_ATTRIBUTES, ExecutionContext, Gc, MarkedVec, Must, Object, PropertyKey, Realm, Script,
    ThrowCompletionOr, Value, Vm, host_data_of, is_host_instance_of, length_of_array_like, wrappable_of,
};
use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};

use crate::bindings::CallContext;
use crate::bindings::WebIdlResult;
use crate::bindings::callback::CallbackTypeData;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::wrap;
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::pending_exception::completed_normally;
use crate::bindings::world::on_main_thread;
use crate::bindings::wrapper::wrap_rust_interface_object;
use crate::bindings::wrapper::{
    has_wrapper_in_realm, web_bindings_rust_interface_wrapper_host_class, wrap_wrappable_in_realm,
};
use crate::html::environments::{
    clean_up_after_running_script, prepare_to_run_script, realm_execution_context_of_cell,
};
use crate::html::structured_serialize::cpp::{
    IPCSerializationRecord, SerializedTransferRecord, StorageSerializationRecord,
};
use crate::html::structured_serialize::exports::{
    structured_deserialize_ipc_record, structured_deserialize_storage_bytes,
};
use crate::html::structured_serialize::memory::SerializationMemory;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::writer::StructuredSerializeWriter;
use crate::html::structured_serialize::{
    AllowSharedArrayBuffers, structured_deserialize_with_transfer, structured_serialize_internal,
    structured_serialize_with_transfer,
};
use crate::web_rtc::rtc_encoded_audio_frame::{RTCEncodedAudioFramePacket, create_frame};
use libwebcommon_rust::html::serialization_records::SerializationType;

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

/// The same, which, if the script completes normally, also defines a property of the name on the global object of the
/// realm of the settings object, whose value is what the script completes with.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_evaluate_script_into_global_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    source: LentUtf16String<'_>,
    name: LentUtf16FlyString<'_>,
    result: &mut ScriptResultForTestingAbi,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let realm = settings_object.realm();
    let completion = evaluate(vm, realm, &source.to_utf16_string(), |script| {
        prepare_to_run_script(vm, &settings_object);
        let completion = vm.run_script(script, None);
        clean_up_after_running_script(vm, &settings_object);
        completion
    });
    if let Ok(value) = completion {
        realm.global_object().define_direct_property(
            vm,
            &PropertyKey::from(name.to_utf16_fly_string()),
            value,
            DEFAULT_ATTRIBUTES,
        );
    }
    write_result(completion, result);
}

/// Parses the source text as a classic script in the realm of the settings object, and runs it with the settings object
/// prepared to run script, which must not throw.
fn evaluate_without_throwing(vm: &Vm, settings_object: &CppEnvironmentSettingsObject, source: &Utf16String) -> Value {
    let completion = evaluate(vm, settings_object.realm(), source, |script| {
        prepare_to_run_script(vm, settings_object);
        let completion = vm.run_script(script, None);
        clean_up_after_running_script(vm, settings_object);
        completion
    });
    completion.unwrap_or_else(|thrown| panic!("the script of a test threw: {thrown:?}"))
}

/// StructuredSerializeWithTransfer, in the realm of the settings object, of what the first source text completes with,
/// with the transfer list of the elements of the array that the second one completes with, each evaluated as by
/// evaluate_without_throwing(). Writes the record that it creates to `out_record`, or returns false with what it threw
/// pending.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_structured_serialize_with_transfer_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    value_source: LentUtf16String<'_>,
    transfer_source: LentUtf16String<'_>,
    out_record: &mut *mut c_void,
) -> bool {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let value = evaluate_without_throwing(vm, &settings_object, &value_source.to_utf16_string());
    let transfer = evaluate_without_throwing(vm, &settings_object, &transfer_source.to_utf16_string()).as_object();
    let length = u32::try_from(length_of_array_like(vm, &transfer).must()).expect("the transfer list fits an array");
    let transfer_list = MarkedVec::with_capacity(vm, length as usize);
    for index in 0..length {
        transfer_list.push(
            transfer
                .get_without_side_effects(vm, &PropertyKey::from(index))
                .as_object(),
        );
    }
    let cx = CallContext::new(vm, settings_object.realm());
    let result = cx.with_brand(|cx| structured_serialize_with_transfer(cx, value, &transfer_list.values()));
    cx.with_brand(|cx| {
        completed_normally(
            cx,
            result.map(|record| *out_record = TransferRecord::into_cpp(record, vm).into_raw()),
        )
    })
}

/// StructuredDeserializeWithTransfer of the record that C++ lends, in the realm of the settings object, which defines a
/// property of the name on the global object of that realm whose value is a new array of [[TransferredValues]], and
/// writes how many there are to `out_count`. Returns false with what it threw pending.
///
/// # Safety
///
/// `record` must be an HTML::SerializedTransferRecord that C++ lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_structured_deserialize_with_transfer_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    record: *mut c_void,
    name: LentUtf16FlyString<'_>,
    out_count: &mut usize,
) -> bool {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    let cx = CallContext::new(vm, realm);
    // SAFETY: Guaranteed by the caller.
    let record = TransferRecord::from_cpp(vm, unsafe { SerializedTransferRecord::from_raw(record) });
    let result = cx.with_brand(|cx| {
        structured_deserialize_with_transfer(cx, record).map(|deserialize_record| {
            let values = MarkedVec::with_capacity(vm, deserialize_record.transferred_values.len());
            for value in deserialize_record.transferred_values.values().iter() {
                values.push(Value::from_object(*value));
            }
            *out_count = values.len();
            let array = Array::create_from_list(vm, realm, &values);
            define_global(vm, realm, &name, array.upcast::<Object>());
        })
    });
    TransferRecord::discard(record);
    cx.with_brand(|cx| completed_normally(cx, result))
}

/// StructuredSerialize, or StructuredSerializeForStorage if `record_is_for_storage`, in the realm of the settings
/// object, of what the source text completes with, evaluated as by evaluate_without_throwing(). Sets the
/// HTML::IPCSerializationRecord or HTML::StorageSerializationRecord that C++ lends, or writes what serializing threw to
/// `thrown` and returns false.
///
/// # Safety
///
/// `record` must be a record of the kind that C++ lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_structured_serialize_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    value_source: LentUtf16String<'_>,
    record_is_for_storage: bool,
    allow_shared_array_buffers: u8,
    record: *mut c_void,
    thrown: &mut ScriptResultForTestingAbi,
) -> bool {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let realm = settings_object.realm();
    let value = evaluate_without_throwing(vm, &settings_object, &value_source.to_utf16_string());
    let serialization_type = if record_is_for_storage {
        SerializationType::Storage
    } else {
        SerializationType::Ipc
    };
    let serialized = StructuredSerializeWriter::new(vm, serialization_type);
    let memory = SerializationMemory::new(vm);
    let result = structured_serialize_internal(
        vm,
        Some(realm),
        &serialized,
        value,
        record_is_for_storage,
        &memory,
        AllowSharedArrayBuffers::from_abi(allow_shared_array_buffers),
    );
    if let Err(exception) = result {
        write_thrown(&CallContext::new(vm, realm), exception, thrown);
        return false;
    }
    if record_is_for_storage {
        // SAFETY: Guaranteed by the caller.
        serialized.finish_storage_record(unsafe { StorageSerializationRecord::from_raw(record) });
    } else {
        // SAFETY: Guaranteed by the caller.
        serialized.finish_ipc_record(unsafe { IPCSerializationRecord::from_raw(record) });
    }
    true
}

/// Whether StructuredSerialize, in the realm of the settings object, throws for the internal empty value, which is not an
/// EcmaScript language value.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_structured_serialize_rejects_empty_value_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> bool {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    structured_serialize_internal(
        vm,
        Some(realm),
        &StructuredSerializeWriter::new(vm, SerializationType::Ipc),
        Value::EMPTY,
        false,
        &SerializationMemory::new(vm),
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    )
    .is_err()
}

/// StructuredDeserialize of the HTML::IPCSerializationRecord that C++ lends, or of the bytes of a storage record if
/// `storage_bytes` is not null, in the realm of the settings object, run with the settings object prepared to run
/// script. Defines a property of the name on the global object of that realm whose value is what it creates, and writes
/// that value, or what deserializing threw, to `result`.
///
/// # Safety
///
/// `record` must be an HTML::IPCSerializationRecord that C++ lends, unless `storage_bytes` is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_structured_deserialize_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    record: *const c_void,
    storage_bytes: *const ak::Span<'_, u8>,
    name: LentUtf16FlyString<'_>,
    result: &mut ScriptResultForTestingAbi,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let realm = settings_object.realm();
    let cx = CallContext::new(vm, realm);
    prepare_to_run_script(vm, &settings_object);
    // SAFETY: Guaranteed by the caller.
    let deserialized: WebIdlResult<Value> = unsafe {
        match storage_bytes.as_ref() {
            Some(bytes) => cx.with_brand(|cx| structured_deserialize_storage_bytes(cx, bytes.as_slice())),
            None => cx.with_brand(|cx| structured_deserialize_ipc_record(cx, record)),
        }
    };
    clean_up_after_running_script(vm, &settings_object);
    match deserialized {
        Ok(value) => {
            realm.global_object().define_direct_property(
                vm,
                &PropertyKey::from(name.to_utf16_fly_string()),
                value,
                DEFAULT_ATTRIBUTES,
            );
            write_result(Ok(value), result);
        }
        Err(exception) => write_thrown(&cx, exception, result),
    }
    vm.clear_kept_objects();
}

/// Defines a property of the name on the global object of the realm of the settings object, whose value is the
/// SharedArrayBuffer constructor of that realm, which the global object of a realm of an agent cluster that is not
/// cross-origin isolated does not have.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_define_shared_array_buffer_constructor_global_for_testing(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    name: LentUtf16FlyString<'_>,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    let constructor = realm.intrinsics().shared_array_buffer_constructor(vm);
    define_global(vm, realm, &name, constructor.upcast::<Object>());
}

/// Writes the exception, thrown in the realm of the call context, to `result`, with the wrappable that it wraps if it
/// is a platform object.
fn write_thrown(cx: &CallContext, exception: crate::bindings::Exception, result: &mut ScriptResultForTestingAbi) {
    let thrown = cx.with_brand(|cx| exception.throw(cx)).value();
    write_result(Ok(thrown), result);
    result.result_type = ScriptResultType::Throw as u8;
    if result.string == 0 {
        result.string = thrown.to_utf16_string_without_side_effects().into_raw();
    }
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
    vm.clear_kept_objects();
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
    let wrapper = CallContext::new(vm, realm).with_brand(|cx| wrap(cx, frame));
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

/// The callback context, an HTML::EnvironmentSettingsObject, of the callback of the listener at `index` in the event
/// listener list of the event target.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_callback_context_of_event_listener_for_testing(
    event_target: &EventTargetCell,
    index: usize,
) -> *mut c_void {
    let listener = dom_bindings::event_listener_at(on_main_thread(Vm::of_this_thread()), event_target, index);
    CallbackTypeData::of_listener(&listener.callback())
        .callback_context()
        .as_ptr()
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
