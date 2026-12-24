/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JSON, https://infra.spec.whatwg.org/#json

use ak::{Span, Utf16FlyString, Utf16String};
use libjs_rust::api::{Gc, Object, PrimitiveString, PropertyKey, Realm, Value, Vm, call, utf16_from_wtf8};

use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::{Exception, WebIdlResult};

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-a-json-string
pub(crate) fn serialize_a_javascript_value_to_a_json_string(
    vm: &Vm,
    realm: Gc<Realm>,
    value: Value,
) -> WebIdlResult<String> {
    // 1. Let result be ? Call(%JSON.stringify%, undefined, « value »).
    let json_stringify = Value::from_object(realm.intrinsics().json_stringify_function().upcast::<Object>());
    let result = call(vm, json_stringify, Value::UNDEFINED, &[value])?;

    // 2. If result is undefined, then throw a TypeError.
    if result.is_undefined() {
        return Err(Exception::type_error(
            "Result of stringifying value must not be undefined",
        ));
    }

    // 3. Assert: result is a string.
    assert!(result.is_string());

    // 4. Return result.
    Ok(result.as_string().to_utf8())
}

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-json-bytes
pub(crate) fn serialize_a_javascript_value_to_json_bytes(
    vm: &Vm,
    realm: Gc<Realm>,
    value: Value,
) -> WebIdlResult<Vec<u8>> {
    // 1. Let string be the result of serializing a JavaScript value to a JSON string given value.
    let string = serialize_a_javascript_value_to_a_json_string(vm, realm, value)?;

    // 2. Return the result of running UTF-8 encode on string.
    Ok(string.into_bytes())
}

/// An Infra value that converts to a JSON-compatible JavaScript value, of the kinds that something here serializes.
pub(crate) enum InfraValue {
    Null,
    Number(u32),
    String(Utf16String),
    Map(Vec<(&'static str, InfraValue)>),
}

/// The string whose bytes an AK string of C++ holds, which are UTF-8 with lone surrogates.
pub(crate) fn utf16_string_of_utf8(bytes: Span<'_, u8>) -> Utf16String {
    let bytes = bytes.as_slice();
    match core::str::from_utf8(bytes) {
        Ok(string) => Utf16String::from_utf8(string),
        // NB: An AK string made from UTF-16 with a lone surrogate holds that surrogate as three bytes.
        Err(_) => Utf16String::from_utf16(&utf16_from_wtf8(bytes).expect("AK strings are UTF-8 with lone surrogates")),
    }
}

/// https://infra.spec.whatwg.org/#convert-an-infra-value-to-a-json-compatible-javascript-value
fn convert_an_infra_value_to_a_json_compatible_javascript_value(
    vm: &Vm,
    realm: Gc<Realm>,
    value: &InfraValue,
) -> Value {
    match value {
        // 1. If value is a string, boolean, number, or null, then return value.
        InfraValue::Null => Value::NULL,
        InfraValue::Number(number) => Value::from_f64(f64::from(*number)),
        InfraValue::String(string) => Value::from_string(PrimitiveString::create(vm, string.clone())),

        // FIXME: 2. If value is a list, then:

        // 3. Assert: value is a map.
        InfraValue::Map(map) => {
            // 4. Let jsValue be ! OrdinaryObjectCreate(null).
            let js_value = Object::create(vm, realm, None);

            // 5. For each mapKey → mapValue of value:
            for (map_key, map_value) in map {
                // 1. Assert: mapKey is a string.
                // 2. Let mapValueJSValue be the result of converting an Infra value to a JSON-compatible JavaScript
                //    value, given mapValue.
                let map_value_js_value =
                    convert_an_infra_value_to_a_json_compatible_javascript_value(vm, realm, map_value);

                // 3. Perform ! CreateDataPropertyOrThrow(jsValue, mapKey, mapValueJSValue).
                js_value
                    .create_data_property_or_throw(
                        vm,
                        &PropertyKey::from(Utf16FlyString::from_utf8(map_key)),
                        map_value_js_value,
                    )
                    .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
            }

            // 6. Return jsValue.
            Value::from_object(js_value)
        }
    }
}

// https://infra.spec.whatwg.org/#serialize-an-infra-value-to-a-json-string
fn serialize_an_infra_value_to_a_json_string(vm: &Vm, realm: Gc<Realm>, value: &InfraValue) -> String {
    // 1. Let jsValue be the result of converting an Infra value to a JSON-compatible JavaScript value, given value.
    let js_value = convert_an_infra_value_to_a_json_compatible_javascript_value(vm, realm, value);

    // 2. Return ! Call(%JSON.stringify%, undefined, « jsValue »).
    // Spec Note: Since no additional arguments are passed to %JSON.stringify%, the resulting string will have no
    //            whitespace inserted.
    // NB: Script can get in here through toJSON on a prototype, and the abort of that script is the one thing that stops
    //     this. Whoever asked is about to be stopped as well, and nobody will look at the string.
    let json_stringify = Value::from_object(realm.intrinsics().json_stringify_function().upcast::<Object>());
    let Ok(result) = call(vm, json_stringify, Value::UNDEFINED, &[js_value]) else {
        assert!(vm.interrupt_requested());
        return String::new();
    };
    assert!(result.is_string());
    result.as_string().to_utf8()
}

/// https://infra.spec.whatwg.org/#serialize-an-infra-value-to-json-bytes
///
/// NB: The steps run while an execution context of the realm is on the stack.
pub(crate) fn serialize_an_infra_value_to_json_bytes(vm: &Vm, realm: Gc<Realm>, value: &InfraValue) -> Vec<u8> {
    // 1. Let string be the result of serializing an Infra value to a JSON string, given value.
    let string =
        with_temporary_execution_context(realm, || serialize_an_infra_value_to_a_json_string(vm, realm, value));

    // 2. Return the result of running UTF-8 encode on string. [ENCODING]
    string.into_bytes()
}
