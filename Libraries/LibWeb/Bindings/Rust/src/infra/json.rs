/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JSON, https://infra.spec.whatwg.org/#json

use core::ffi::c_void;

use ak::{Span, Utf16FlyString, Utf16String};
use libjs_rust::api::{Array, Gc, Object, PrimitiveString, PropertyKey, Realm, Value, Vm, call, utf16_from_wtf8};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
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

/// The kinds of InfraJSONNode, Infra::InfraJSONNode::Kind in Libraries/LibWeb/Infra/JSON.cpp.
const NODE_NULL: u8 = 0;
const NODE_BOOLEAN: u8 = 1;
const NODE_NUMBER: u8 = 2;
const NODE_STRING: u8 = 3;
const NODE_LIST: u8 = 4;
const NODE_MAP: u8 = 5;

/// One Infra value of a JSON-compatible tree that C++ lends in preorder, as Infra::InfraJSONNode in
/// Libraries/LibWeb/Infra/JSON.cpp lays it out. A list or a map is followed by its items, each of which is the value of
/// a map entry with the key.
#[repr(C)]
pub struct InfraJSONNode<'a> {
    kind: u8,
    boolean: bool,
    /// The number, or the size of a list or a map.
    number: u32,
    /// The UTF-8 key of the map entry whose value this is.
    key: Span<'a, u8>,
    /// The UTF-8 string.
    string: Span<'a, u8>,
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

/// https://infra.spec.whatwg.org/#convert-an-infra-value-to-a-json-compatible-javascript-value, given the value at the
/// front of the nodes, which this takes off the front along with every node of its items.
fn convert_an_infra_value_to_a_json_compatible_javascript_value(
    vm: &Vm,
    realm: Gc<Realm>,
    nodes: &mut core::slice::Iter<'_, InfraJSONNode<'_>>,
) -> Value {
    let value = nodes.next().expect("C++ lends every item");
    match value.kind {
        // 1. If value is a string, boolean, number, or null, then return value.
        NODE_NULL => Value::NULL,
        NODE_BOOLEAN => Value::from_bool(value.boolean),
        NODE_NUMBER => Value::from_f64(f64::from(value.number)),
        NODE_STRING => Value::from_string(PrimitiveString::create(vm, utf16_string_of_utf8(value.string))),

        // 2. If value is a list, then:
        NODE_LIST => {
            // 1. Let jsValue be ! ArrayCreate(0).
            let js_value = Array::create(vm, realm, 0, None).expect("ArrayCreate(0) does not throw");

            // 2. Let i be 0.
            // 3. For each listItem of value:
            for index in 0..value.number {
                // 1. Let listItemJSValue be the result of converting an Infra value to a JSON-compatible JavaScript
                //    value, given listItem.
                let list_item_js_value = convert_an_infra_value_to_a_json_compatible_javascript_value(vm, realm, nodes);

                // 2. Perform ! CreateDataPropertyOrThrow(jsValue, ! ToString(i), listItemJSValue).
                js_value
                    .upcast::<Object>()
                    .create_data_property_or_throw(vm, &PropertyKey::from(index), list_item_js_value)
                    .expect("CreateDataPropertyOrThrow does not throw on a new array");

                // 3. Set i to i + 1.
            }

            // 4. Return jsValue.
            Value::from_object(js_value)
        }

        // 3. Assert: value is a map.
        kind => {
            assert_eq!(kind, NODE_MAP);

            // 4. Let jsValue be ! OrdinaryObjectCreate(null).
            let js_value = Object::create(vm, realm, None);

            // 5. For each mapKey → mapValue of value:
            for _ in 0..value.number {
                // 1. Assert: mapKey is a string.
                let map_key = nodes.as_slice().first().expect("C++ lends every entry").key;

                // 2. Let mapValueJSValue be the result of converting an Infra value to a JSON-compatible JavaScript
                //    value, given mapValue.
                let map_value_js_value = convert_an_infra_value_to_a_json_compatible_javascript_value(vm, realm, nodes);

                // 3. Perform ! CreateDataPropertyOrThrow(jsValue, mapKey, mapValueJSValue).
                let map_key = core::str::from_utf8(map_key.as_slice()).expect("AK strings are UTF-8");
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
fn serialize_an_infra_value_to_a_json_string(vm: &Vm, realm: Gc<Realm>, nodes: &[InfraJSONNode<'_>]) -> String {
    // 1. Let jsValue be the result of converting an Infra value to a JSON-compatible JavaScript value, given value.
    let js_value = convert_an_infra_value_to_a_json_compatible_javascript_value(vm, realm, &mut nodes.iter());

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

/// https://infra.spec.whatwg.org/#serialize-an-infra-value-to-json-bytes, for C++, which lends the value as its nodes
/// in preorder, and gets the bytes when this calls the copy steps with them and the context. The steps run while an
/// execution context of the realm of the settings object is on the stack.
#[unsafe(no_mangle)]
pub extern "C" fn web_infra_serialize_an_infra_value_to_json_bytes(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    nodes: Span<'_, InfraJSONNode<'_>>,
    context: *mut c_void,
    copy: unsafe extern "C" fn(*mut c_void, Span<'_, u8>),
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    with_temporary_execution_context(realm, || {
        // 1. Let string be the result of serializing an Infra value to a JSON string, given value.
        let string = serialize_an_infra_value_to_a_json_string(vm, realm, nodes.as_slice());

        // 2. Return the result of running UTF-8 encode on string. [ENCODING]
        // SAFETY: The copy steps copy the bytes, which neither runs script nor allocates a cell.
        unsafe { copy(context, Span::new(string.as_bytes())) }
    });
}
