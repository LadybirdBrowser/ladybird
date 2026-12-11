/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libjs_rust::api::{ErrorKind, Gc, JSONObject, Must, Object, Realm, Throw, ThrowCompletionOr, Value, Vm};

use crate::bindings::CallContext;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::{structured_deserialize_with_transfer, structured_serialize_with_transfer};

/// A copy of the error in the current realm, made by serializing and deserializing it, thrown.
fn throw_copy_of_error_in_current_realm(vm: &Vm, error: Value) -> Throw {
    let realm = vm.current_realm().expect("the caller runs in a realm");
    let cx = CallContext::new(vm, realm);
    // NB: An empty transfer list makes these StructuredSerialize and StructuredDeserialize.
    let serialized = match cx.with_brand(|cx| structured_serialize_with_transfer(cx, error, &[] as &[Gc<Object>])) {
        Ok(serialized) => serialized,
        Err(exception) => return cx.with_brand(|cx| exception.throw(cx)),
    };
    let deserialized =
        cx.with_brand(|cx| structured_deserialize_with_transfer(cx, serialized).map(|record| record.deserialized));
    TransferRecord::discard(serialized);
    match deserialized {
        Ok(copy) => Throw::new(copy),
        Err(exception) => cx.with_brand(|cx| exception.throw(cx)),
    }
}

pub(crate) fn run_in_a_new_global_object<T>(
    vm: &Vm,
    steps: impl FnOnce(Gc<Realm>) -> ThrowCompletionOr<T>,
) -> ThrowCompletionOr<T> {
    let execution_context = Realm::initialize_host_defined_realm(vm, None, None).must();
    let realm = vm.current_realm().expect("the new execution context has a realm");
    let result = steps(realm);
    assert_eq!(vm.pop_execution_context(), execution_context.as_non_null());

    // Recreate any thrown error in the caller's realm before it reaches script.
    result.map_err(|error| throw_copy_of_error_in_current_realm(vm, error.value()))
}

pub(crate) fn serialize_to_json_in_a_new_global_object(
    vm: &Vm,
    create_value: impl FnOnce(Gc<Realm>) -> ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Utf16String> {
    let json = run_in_a_new_global_object(vm, |realm| {
        JSONObject::stringify_impl(vm, create_value(realm)?, Value::UNDEFINED, Value::UNDEFINED)
    })?;
    let Some(json) = json else {
        return vm.throw_completion_with_message(
            ErrorKind::TypeError,
            "Result of stringifying value must not be undefined".into(),
        );
    };
    Ok(json)
}
