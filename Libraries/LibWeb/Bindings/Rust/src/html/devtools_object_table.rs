/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values that DevTools shows, and the previews of the objects it refers to by ID, which this serializes. A table of
//! the objects keeps them.

use core::cell::{Cell, RefCell, UnsafeCell};
use core::ffi::c_void;
use core::marker::{PhantomData, PhantomPinned};
use std::collections::HashMap;

use ak::{Span, Utf16String};
use libjs_rust::api::{
    Array, Date, Error, FunctionObject, Gc, GcRefCell, Map, MarkedVec, NativeFunction, Object, PrintContext,
    PropertyKey, ProxyObject, RegExpObject, Set, Trace, Utf16View, Value, Vm, call, print,
};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::dom_node::DomNode;
use crate::dom::collection::{is_html_collection, is_node_list};
use crate::webdriver::json::{
    ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonNodeSteps, JsonObject, json_clone_steps,
};

/// How many items, entries, or properties a preview lists, which is all a console shows of an object before it's
/// expanded.
const PREVIEW_ITEM_COUNT: usize = 10;

/// A preview lists what its object holds only for the object a value is, and not for those it holds, so a preview stays
/// one level deep: An array of elements shows each element's name, but an array of arrays shows only their lengths.
const MAX_PREVIEW_DEPTH: u8 = 1;

/// How many rows of a console.table() message a client is given.
const MAX_CONSOLE_TABLE_ROWS: u32 = 1000;

/// A WebView::DebuggerValue of C++, which C++ lends for the call.
#[repr(C)]
pub(crate) struct DebuggerValue {
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*const (), PhantomPinned)>,
}

/// A WebView::DebuggerProperty of C++, which C++ lends for the call.
#[repr(C)]
pub(crate) struct DebuggerProperty {
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*const (), PhantomPinned)>,
}

/// A WebView::DebuggerObjectProperties of C++, which C++ lends for the call.
#[repr(C)]
pub(crate) struct DebuggerObjectProperties {
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*const (), PhantomPinned)>,
}

/// WebView::DebuggerValueType in Libraries/LibWebCommon/WebView/Debugger.h.
#[repr(u8)]
#[derive(Clone, Copy)]
enum DebuggerValueType {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    BigInt,
    Object,
    Uninitialized,
}

/// Which value of a property C++ gives the slot of.
#[repr(u8)]
#[derive(Clone, Copy)]
enum PropertyValue {
    Value,
    Getter,
    Setter,
}

/// Why the properties of an object could not be listed.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum PropertiesError {
    None,
    Prototype,
    Properties,
    Property,
    /// The table has no object of the ID.
    UnknownObject,
}

unsafe extern "C" {
    /// Sets the value to the given parts, of which the text is a string that the call references if has_text is true,
    /// and whose grip fields the steps append, if they are given.
    fn web_devtools_set_value(
        result: &DebuggerValue,
        value_type: DebuggerValueType,
        boolean_value: bool,
        number_value: f64,
        has_text: bool,
        text: usize,
        object_id: u64,
        object_class: Span<'_, u8>,
        context: *mut c_void,
        grip_fields: Option<JsonCloneSteps>,
    );

    /// The prototype of the properties, which this sets to a new value.
    fn web_devtools_set_prototype(result: &DebuggerObjectProperties) -> *const DebuggerValue;

    /// A new property of the properties, with the name that the call references.
    fn web_devtools_append_property(
        result: &DebuggerObjectProperties,
        name: usize,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    ) -> *const DebuggerProperty;

    /// The value, getter or setter of the property, which this sets to a new value.
    fn web_devtools_set_property_value(property: &DebuggerProperty, which: PropertyValue) -> *const DebuggerValue;

    /// Lends the grip fields of the node to the steps.
    fn web_devtools_node_grip_fields(node: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
}

/// A value as DevTools shows it, a WebView::DebuggerValue.
enum Serialized {
    Undefined,
    Null,
    Uninitialized,
    Boolean(bool),
    Number(f64),
    String(Utf16String),
    BigInt(Utf16String),
    Object {
        object_id: u64,
        object_class: Vec<u8>,
        grip_fields: Option<JsonObject>,
    },
}

pub(crate) fn preview_text(text: Utf16View<'_>) -> Vec<u8> {
    const LIMIT: usize = 1024;
    let length = text.length_in_code_units();
    let mut prefix = text.substring_view(0, length.min(LIMIT)).to_wtf8();
    if length > LIMIT {
        prefix.extend_from_slice(b"...");
    }
    prefix
}

fn wtf8_of(string: &Utf16String) -> Vec<u8> {
    Utf16View::of_string(string).to_wtf8()
}

fn object_grip<const N: usize>(members: [(&str, Json); N]) -> JsonObject {
    let mut object = JsonObject::default();
    for (key, value) in members {
        object.set(key, value);
    }
    object
}

fn is_proxy(object: Gc<Object>) -> bool {
    object.downcast::<ProxyObject>().is_some()
}

/// The class that a client shows for an object: the one JS knows it by, rather than the name of the engine's class for
/// it.
fn class_name_of(object: Gc<Object>) -> Vec<u8> {
    if object.is_function() {
        return b"Function".to_vec();
    }

    let class_name = object.class().class_name();
    if object.downcast::<RegExpObject>().is_some() {
        return b"RegExp".to_vec();
    }
    if is_proxy(object) {
        return b"Proxy".to_vec();
    }
    for wrapper in [
        "BigIntObject",
        "BooleanObject",
        "NumberObject",
        "StringObject",
        "SymbolObject",
    ] {
        if class_name == wrapper {
            return class_name.as_bytes()[..class_name.len() - "Object".len()].to_vec();
        }
    }
    if class_name.ends_with("Prototype") {
        // Of the built-in prototypes, only Array.prototype is an array, and Function.prototype a function.
        if class_name == "ArrayPrototype" {
            return b"Array".to_vec();
        }
        return b"Object".to_vec();
    }
    class_name.as_bytes().to_vec()
}

/// The value of a property as reading it produces, but without running any script: A getter written in script, or a
/// proxy along the way, leaves the property unread.
fn read_property_without_running_script(vm: &Vm, object: Gc<Object>, key: &PropertyKey) -> Option<Value> {
    let mut holder = Some(object);
    while let Some(current) = holder {
        if is_proxy(current) {
            return None;
        }

        let descriptor = current.internal_get_own_property(vm, key).ok()?;
        if let Some(property) = descriptor {
            if property.is_data_descriptor() {
                return Some(property.value.unwrap_or(Value::UNDEFINED));
            }

            let getter = Value::from_object(property.get.flatten()?);
            getter.as_object().downcast::<NativeFunction>()?;

            return call(vm, getter, Value::from_object(object), &[]).ok();
        }

        holder = current.internal_get_prototype_of(vm).ok()?;
    }

    Some(Value::UNDEFINED)
}

fn read_named_property_without_running_script(vm: &Vm, object: Gc<Object>, name: &str) -> Option<Value> {
    read_property_without_running_script(vm, object, &PropertyKey::from(&Utf16String::from_utf8(name)))
}

/// The length of an array, or of a list of nodes, whose items a preview lists by index.
fn array_like_length(vm: &Vm, object: Gc<Object>) -> Option<u32> {
    if object.downcast::<Array>().is_none() && !is_node_list(object) && !is_html_collection(object) {
        return None;
    }

    let length = read_named_property_without_running_script(vm, object, "length")?;
    if !length.is_number() {
        return None;
    }
    Some(length.as_f64() as u32)
}

/// The text that a console prints for a value, compactly.
pub(crate) fn compact_text(vm: &Vm, value: Value) -> Vec<u8> {
    let mut text = Vec::new();
    let mut context = PrintContext {
        vm,
        stream: &mut text,
        strip_ansi: true,
        raw_strings: false,
        compact: true,
    };
    print(value, &mut context).expect("printing to memory does not fail");
    text
}

/// The name and the message of an error, if the object is one.
pub(crate) fn error_summary(vm: &Vm, object: Gc<Object>) -> Option<Vec<u8>> {
    object.downcast::<Error>()?;
    let text_of = |name| {
        read_named_property_without_running_script(vm, object, name)
            .filter(|value| value.is_string())
            .map(|value| preview_text(Utf16View::of_string(&value.as_string().utf16_string())))
            .filter(|text| !text.is_empty())
    };
    let mut summary = text_of("name").unwrap_or_else(|| b"Error".to_vec());
    if let Some(message) = text_of("message") {
        summary.extend_from_slice(b": ");
        summary.extend_from_slice(&message);
    }
    Some(summary)
}

fn length_json(length: usize) -> Json {
    Json::Integer(i64::try_from(length).expect("a length fits in an i64"))
}

/// A table of the objects that DevTools refers to by ID, which names each object it is given by an ID it keeps.
trait ObjectTable {
    /// The ID of the object in the table, which the table keeps from then on.
    fn id_for_object(&self, object: Gc<Object>) -> u64;

    fn serialize_value(&self, vm: &Vm, value: Value, depth: u8) -> Serialized {
        if value.is_empty() {
            return Serialized::Uninitialized;
        }
        if value.is_undefined() {
            return Serialized::Undefined;
        }
        if value.is_null() {
            return Serialized::Null;
        }
        if value.is_boolean() {
            return Serialized::Boolean(value.as_bool());
        }
        if value.is_number() {
            return Serialized::Number(value.as_f64());
        }
        if value.is_string() {
            return Serialized::String(value.as_string().utf16_string());
        }
        if value.is_bigint() {
            return Serialized::BigInt(value.as_bigint().to_utf16_string());
        }
        if value.is_symbol() {
            // FIXME: Represent symbols with dedicated SymbolActors instead of converting them to strings.
            return Serialized::String(value.to_utf16_string_without_side_effects());
        }

        assert!(value.is_object());
        let object = value.as_object();
        let object_id = self.id_for_object(object);
        let object_class = class_name_of(object);
        let grip_fields = (depth <= MAX_PREVIEW_DEPTH).then(|| self.grip_fields_for_object(vm, object, depth));
        Serialized::Object {
            object_id,
            object_class,
            grip_fields,
        }
    }

    /// A value as a grip inside another grip's fields. An object is named by its ID, which the DevTools server swaps
    /// for an object actor.
    fn grip_value(&self, vm: &Vm, value: Value, depth: u8) -> Json {
        if value.is_bigint() || value.is_symbol() {
            let text = compact_text(vm, value);
            if value.is_symbol() {
                return Json::String(text);
            }
            return Json::Object(object_grip([
                ("type", Json::string("BigInt")),
                ("text", Json::String(text)),
            ]));
        }

        let type_grip = |grip_type: &str| Json::Object(object_grip([("type", Json::string(grip_type))]));
        match self.serialize_value(vm, value, depth) {
            Serialized::Undefined => type_grip("undefined"),
            Serialized::Null | Serialized::Uninitialized => type_grip("null"),
            Serialized::Boolean(boolean) => Json::Boolean(boolean),
            Serialized::Number(number) => {
                if number.is_nan() {
                    return type_grip("NaN");
                }
                if number.is_infinite() {
                    return type_grip(if number < 0.0 { "-Infinity" } else { "Infinity" });
                }
                if number == 0.0 && number.is_sign_negative() {
                    return type_grip("-0");
                }
                Json::Number(number)
            }
            Serialized::String(text) => Json::String(preview_text(Utf16View::of_string(&text))),
            Serialized::BigInt(text) => Json::Object(object_grip([
                ("type", Json::string("BigInt")),
                ("text", Json::String(wtf8_of(&text))),
            ])),
            Serialized::Object {
                object_id,
                object_class,
                grip_fields,
            } => {
                let mut grip = grip_fields.unwrap_or_default();
                grip.set("type", Json::string("object"));
                grip.set(
                    "objectId",
                    Json::Integer(i64::try_from(object_id).expect("an object ID fits in an i64")),
                );
                grip.set("class", Json::String(object_class));
                Json::Object(grip)
            }
        }
    }

    fn grip_value_or_undefined(&self, vm: &Vm, value: Option<Value>, depth: u8) -> Json {
        self.grip_value(vm, value.unwrap_or(Value::UNDEFINED), depth)
    }

    fn grip_fields_for_object(&self, vm: &Vm, object: Gc<Object>, depth: u8) -> JsonObject {
        let mut fields = JsonObject::default();
        let mut preview = JsonObject::default();
        let lists_contents = depth < MAX_PREVIEW_DEPTH;

        if let Some(node) = DomNode::of_wrapper(&object, NodeClassId::Node) {
            let Json::Object(node_fields) = Json::lent_by_cpp(|context, steps| {
                // SAFETY: The node is live, and the context outlives the call.
                unsafe { web_devtools_node_grip_fields(node.as_ptr(), context, steps) };
            }) else {
                unreachable!("C++ lends the grip fields of a node as an object");
            };
            return node_fields;
        }

        if let Some(length) = array_like_length(vm, object) {
            preview.set("kind", Json::string("ArrayLike"));
            preview.set("length", Json::Integer(i64::from(length)));
            if lists_contents {
                let mut items = Vec::new();
                for index in 0..length.min(PREVIEW_ITEM_COUNT as u32) {
                    let item = read_property_without_running_script(vm, object, &PropertyKey::from(index));
                    items.push(self.grip_value_or_undefined(vm, item, depth + 1));
                }
                preview.set("items", Json::Array(items));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(set) = object.downcast::<Set>() {
            preview.set("kind", Json::string("ArrayLike"));
            preview.set("length", length_json(set.set_size()));
            if lists_contents {
                let values = MarkedVec::new(vm);
                set.for_each_value(|value| {
                    if values.len() < PREVIEW_ITEM_COUNT {
                        values.push(value);
                    }
                });
                let items = values
                    .values()
                    .iter()
                    .map(|value| self.grip_value(vm, *value, depth + 1))
                    .collect();
                preview.set("items", Json::Array(items));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(map) = object.downcast::<Map>() {
            preview.set("kind", Json::string("MapLike"));
            preview.set("size", length_json(map.map_size()));
            if lists_contents {
                let keys_and_values = MarkedVec::new(vm);
                map.for_each_entry(|key, value| {
                    if keys_and_values.len() < PREVIEW_ITEM_COUNT * 2 {
                        keys_and_values.push(key);
                        keys_and_values.push(value);
                    }
                });
                let mut entries = Vec::new();
                for index in (0..keys_and_values.len()).step_by(2) {
                    let key = self.grip_value_or_undefined(vm, keys_and_values.get(index), depth + 1);
                    let value = self.grip_value_or_undefined(vm, keys_and_values.get(index + 1), depth + 1);
                    entries.push(Json::Array(vec![key, value]));
                }
                preview.set("entries", Json::Array(entries));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if object.is_function() {
            let name = read_named_property_without_running_script(vm, object, "name");
            if let Some(name) = name.filter(|name| name.is_string()) {
                let function_name = preview_text(Utf16View::of_string(&name.as_string().utf16_string()));
                fields.set("name", Json::String(function_name.clone()));
                fields.set("displayName", Json::String(function_name));
            }
            return fields;
        }

        if let Some(date) = object.downcast::<Date>() {
            preview.set("timestamp", Json::Number(date.date_value()));
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(regexp) = object.downcast::<RegExpObject>() {
            let mut display_string = b"/".to_vec();
            display_string.extend(preview_text(Utf16View::of_string(&regexp.pattern())));
            display_string.push(b'/');
            display_string.extend(wtf8_of(&regexp.flags()));
            fields.set("displayString", Json::String(display_string));
            return fields;
        }

        if object.downcast::<Error>().is_some() {
            preview.set("kind", Json::string("Error"));
            for name in ["name", "message", "stack", "fileName", "lineNumber", "columnNumber"] {
                let value = read_named_property_without_running_script(vm, object, name);
                preview.set(name, self.grip_value_or_undefined(vm, value, depth + 1));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if is_proxy(object) {
            return fields;
        }

        let Ok(keys) = object.internal_own_property_keys(vm) else {
            return fields;
        };

        let mut own_properties = JsonObject::default();
        let mut own_properties_length = 0;
        let mut previewed_properties = 0;
        for key in keys.values().iter().copied() {
            if !key.is_string() {
                continue;
            }
            own_properties_length += 1;
            if !lists_contents || previewed_properties >= PREVIEW_ITEM_COUNT {
                continue;
            }
            previewed_properties += 1;

            let name = key.as_string().utf16_string();
            let Ok(Some(property)) = object.internal_get_own_property(vm, &PropertyKey::from(&name)) else {
                continue;
            };

            let mut serialized = JsonObject::default();
            if let Some(value) = property.value {
                serialized.set("value", self.grip_value(vm, value, depth + 1));
                serialized.set("writable", Json::Boolean(property.writable.unwrap_or(false)));
            } else {
                let accessor =
                    |function: Option<Option<Gc<FunctionObject>>>| function.flatten().map(Value::from_object);
                let getter = accessor(property.get);
                serialized.set("get", self.grip_value_or_undefined(vm, getter, depth + 1));
                let setter = accessor(property.set);
                serialized.set("set", self.grip_value_or_undefined(vm, setter, depth + 1));
            }
            serialized.set("configurable", Json::Boolean(property.configurable.unwrap_or(false)));
            serialized.set("enumerable", Json::Boolean(property.enumerable.unwrap_or(false)));
            own_properties.set_key(preview_text(Utf16View::of_string(&name)), Json::Object(serialized));
        }

        preview.set("kind", Json::string("Object"));
        preview.set("ownPropertiesLength", length_json(own_properties_length));
        if lists_contents {
            preview.set("ownProperties", Json::Object(own_properties));
            preview.set("ownSymbols", Json::Array(Vec::new()));
            preview.set("ownSymbolsLength", Json::Integer(0));
            preview.set("safeGetterValues", Json::Object(JsonObject::default()));
        }
        fields.set("ownPropertyLength", length_json(own_properties_length));
        fields.set("preview", Json::Object(preview));
        fields
    }

    /// The arguments of a console.table() message, in the shape a client builds its table from: The console's rows go
    /// in an ownProperties field of the first argument's grip, keyed by each row's index, with each row's own cells in
    /// an ownProperties field of its grip.
    /// https://console.spec.whatwg.org/#table
    fn console_table_arguments(&self, vm: &Vm, table_data: Gc<Object>) -> Vec<Json> {
        // The value of an own data property, read without running any script.
        let own_data_property = |object: Gc<Object>, key: &PropertyKey| -> Option<Value> {
            let property = object.internal_get_own_property(vm, key).ok()??;
            if !property.is_data_descriptor() {
                return None;
            }
            Some(property.value.unwrap_or(Value::UNDEFINED))
        };

        let rows_value = own_data_property(table_data, &PropertyKey::from(&Utf16String::from_utf8("rows")));
        let Some(rows_value) = rows_value.filter(|rows| rows.is_object()) else {
            return Vec::new();
        };
        let rows = rows_value.as_object();

        let mut table_rows = JsonObject::default();
        for row_index in 0..MAX_CONSOLE_TABLE_ROWS {
            let row_value = own_data_property(rows, &PropertyKey::from(row_index));
            let Some(row_value) = row_value.filter(|row| row.is_object()) else {
                break;
            };
            let row = row_value.as_object();

            let Ok(keys) = row.internal_own_property_keys(vm) else {
                continue;
            };

            // NB: A row can have thousands of cells, so the names seen so far say whether a cell replaces an earlier one.
            let mut cells = JsonObject::default();
            let mut cell_names = std::collections::HashSet::new();
            let mut index = Vec::new();
            for key_value in keys.values().iter().copied() {
                let Ok(key) = PropertyKey::from_value(vm, key_value) else {
                    continue;
                };
                let Some(cell) = own_data_property(row, &key) else {
                    continue;
                };

                let name = wtf8_of(&key_value.to_utf16_string_without_side_effects());
                if name == b"(index)" {
                    index = wtf8_of(&cell.to_utf16_string_without_side_effects());
                    continue;
                }

                let mut descriptor = JsonObject::default();
                descriptor.set("value", self.grip_value(vm, cell, 0));
                if cell_names.insert(name.clone()) {
                    cells.0.push((name, Json::Object(descriptor)));
                } else {
                    cells.set_key(name, Json::Object(descriptor));
                }
            }

            // A row's preview would repeat its cells, along with its index.
            let Json::Object(mut row_grip) = self.grip_value(vm, row_value, 0) else {
                unreachable!("the grip of an object is an object");
            };
            row_grip.remove("preview");
            row_grip.set("ownPropertyLength", length_json(cells.0.len()));
            row_grip.set("ownProperties", Json::Object(cells));

            let mut descriptor = JsonObject::default();
            descriptor.set("value", Json::Object(row_grip));
            table_rows.set_key(index, Json::Object(descriptor));
        }

        let Json::Object(mut table_grip) = self.grip_value(vm, rows_value, 0) else {
            unreachable!("the grip of an object is an object");
        };
        table_grip.set("ownProperties", Json::Object(table_rows));
        table_grip.set("preview", Json::Null);
        vec![Json::Object(table_grip)]
    }
}

fn set_value(result: &DebuggerValue, serialized: Serialized) {
    let set = |value_type: DebuggerValueType,
               boolean_value: bool,
               number_value: f64,
               text: Option<&Utf16String>,
               object_id: u64,
               object_class: &[u8],
               grip_fields: Option<JsonObject>| {
        let text_identity = text.map_or(0, Utf16String::raw_identity);
        let has_grip_fields = grip_fields.is_some();
        let mut grip_fields = grip_fields.map(Json::Object);
        let mut append_grip_fields = |builder: &JsonBuilder, _: &ErrorSlot| {
            if let Some(grip_fields) = grip_fields.take() {
                grip_fields.append_to(builder);
            }
            true
        };
        let (context, steps) = json_clone_steps(&mut append_grip_fields);
        // SAFETY: The value is live, the text and the class are lent for the call, and the steps outlive the call.
        unsafe {
            web_devtools_set_value(
                result,
                value_type,
                boolean_value,
                number_value,
                text.is_some(),
                text_identity,
                object_id,
                Span::new(object_class),
                context,
                has_grip_fields.then_some(steps),
            );
        }
    };
    match serialized {
        Serialized::Undefined => set(DebuggerValueType::Undefined, false, 0.0, None, 0, &[], None),
        Serialized::Null => set(DebuggerValueType::Null, false, 0.0, None, 0, &[], None),
        Serialized::Uninitialized => set(DebuggerValueType::Uninitialized, false, 0.0, None, 0, &[], None),
        Serialized::Boolean(boolean) => set(DebuggerValueType::Boolean, boolean, 0.0, None, 0, &[], None),
        Serialized::Number(number) => set(DebuggerValueType::Number, false, number, None, 0, &[], None),
        Serialized::String(text) => set(DebuggerValueType::String, false, 0.0, Some(&text), 0, &[], None),
        Serialized::BigInt(text) => set(DebuggerValueType::BigInt, false, 0.0, Some(&text), 0, &[], None),
        Serialized::Object {
            object_id,
            object_class,
            grip_fields,
        } => set(
            DebuggerValueType::Object,
            false,
            0.0,
            None,
            object_id,
            &object_class,
            grip_fields,
        ),
    }
}

/// Lists the prototype and the own properties of the object, which the table keeps, into the result.
fn properties_for_object(
    table: &impl ObjectTable,
    vm: &Vm,
    object: Gc<Object>,
    result: &DebuggerObjectProperties,
) -> PropertiesError {
    // Reading the prototype or the properties of a proxy runs its traps, which can be page script.
    if is_proxy(object) {
        return PropertiesError::None;
    }

    let Ok(prototype) = object.internal_get_prototype_of(vm) else {
        return PropertiesError::Prototype;
    };
    let serialized_prototype = match prototype {
        Some(prototype) => table.serialize_value(vm, Value::from_object(prototype), 0),
        None => Serialized::Null,
    };
    // SAFETY: The result is live, and C++ gives a slot of it.
    set_value(unsafe { &*web_devtools_set_prototype(result) }, serialized_prototype);

    let Ok(own_property_keys) = object.internal_own_property_keys(vm) else {
        return PropertiesError::Properties;
    };

    for key in own_property_keys.values().iter().copied() {
        // FIXME: Expose symbol properties through a symbol iterator actor.
        if !key.is_string() {
            continue;
        }

        let name = key.as_string().utf16_string();
        let Ok(descriptor) = object.internal_get_own_property(vm, &PropertyKey::from(&name)) else {
            return PropertiesError::Property;
        };
        let Some(property_descriptor) = descriptor else {
            continue;
        };

        let accessor = |function: Option<Option<Gc<FunctionObject>>>| {
            function.map(|function| function.map_or(Value::UNDEFINED, Value::from_object))
        };
        let serialize = |value: Value| table.serialize_value(vm, value, 0);
        let value = property_descriptor.value.map(serialize);
        let (getter, setter) = if value.is_some() {
            (None, None)
        } else {
            (
                accessor(property_descriptor.get).map(serialize),
                accessor(property_descriptor.set).map(serialize),
            )
        };

        // SAFETY: The result is live, and the name is lent for the call.
        let property = unsafe {
            &*web_devtools_append_property(
                result,
                name.raw_identity(),
                property_descriptor.writable.unwrap_or(false),
                property_descriptor.enumerable.unwrap_or(false),
                property_descriptor.configurable.unwrap_or(false),
            )
        };
        for (which, serialized) in [
            (PropertyValue::Value, value),
            (PropertyValue::Getter, getter),
            (PropertyValue::Setter, setter),
        ] {
            if let Some(serialized) = serialized {
                // SAFETY: The property is live, and C++ gives a slot of it.
                set_value(
                    unsafe { &*web_devtools_set_property_value(property, which) },
                    serialized,
                );
            }
        }
    }

    PropertiesError::None
}

/// What a Map or a Set holds, from the entry at the index `start` on, as `{ count, entries }`: each value of a Set, and the
/// key and the value of each entry of a Map. Another object has none.
fn entries_of_object(
    table: &impl ObjectTable,
    vm: &Vm,
    object: Gc<Object>,
    start: usize,
    maximum_count: usize,
) -> Json {
    let values = MarkedVec::new(vm);
    let mut index = 0;
    let mut is_wanted = || {
        let is_wanted = index >= start && index - start < maximum_count;
        index += 1;
        is_wanted
    };
    let (count, values_per_entry) = if let Some(set) = object.downcast::<Set>() {
        set.for_each_value(|value| {
            if is_wanted() {
                values.push(value);
            }
        });
        (set.set_size(), 1)
    } else if let Some(map) = object.downcast::<Map>() {
        map.for_each_entry(|key, value| {
            if is_wanted() {
                values.push(key);
                values.push(value);
            }
        });
        (map.map_size(), 2)
    } else {
        (0, 1)
    };
    let mut grips = (0..values.len()).map(|index| table.grip_value_or_undefined(vm, values.get(index), 0));
    let mut entries = Vec::new();
    while let Some(first) = grips.next() {
        entries.push(match values_per_entry {
            1 => first,
            _ => Json::Array(vec![first, grips.next().expect("a key has a value")]),
        });
    }
    let mut result = JsonObject::default();
    result.set("count", length_json(count));
    result.set("entries", Json::Array(entries));
    Json::Object(result)
}

/// A table of the objects that DevTools refers to by ID, which the cell that holds it keeps alive.
#[derive(Default, Trace)]
pub(crate) struct OwnedObjectTable {
    objects: GcRefCell<HashMap<u64, Gc<Object>>>,
    #[gc(untraced = "the objects are the ones that the map above holds")]
    object_ids: RefCell<HashMap<usize, u64>>,
}

thread_local! {
    // NB: Every table takes its IDs from one count, so an ID never names a different object: The table of a document's
    //     console starts over when the next document replaces it, and DevTools may still hold IDs from the last.
    static NEXT_OBJECT_ID: Cell<u64> = const { Cell::new(1) };
}

impl ObjectTable for OwnedObjectTable {
    fn id_for_object(&self, object: Gc<Object>) -> u64 {
        let address = object.as_ptr() as usize;
        if let Some(object_id) = self.object_ids.borrow().get(&address) {
            return *object_id;
        }
        let object_id = NEXT_OBJECT_ID.with(|next_object_id| {
            let object_id = next_object_id.get();
            next_object_id.set(object_id + 1);
            object_id
        });
        self.object_ids.borrow_mut().insert(address, object_id);
        self.objects.borrow_mut(Vm::of_this_thread()).insert(object_id, object);
        object_id
    }
}

impl OwnedObjectTable {
    pub(crate) fn contains(&self, object_id: u64) -> bool {
        self.objects.borrow().contains_key(&object_id)
    }

    pub(crate) fn clear(&self) {
        self.objects.borrow_mut(Vm::of_this_thread()).clear();
        self.object_ids.borrow_mut().clear();
    }

    /// The grip of the value, as a DevTools console shows it.
    pub(crate) fn grip(&self, vm: &Vm, value: Value) -> Json {
        self.grip_value(vm, value, 0)
    }

    /// Lists the prototype and the own properties of the object into the result, which the table keeps from then on.
    pub(crate) fn properties_for_new_object(
        &self,
        vm: &Vm,
        object: Gc<Object>,
        result: &DebuggerObjectProperties,
    ) -> PropertiesError {
        self.id_for_object(object);
        properties_for_object(self, vm, object, result)
    }

    /// Serializes the value as DevTools shows it into the result.
    pub(crate) fn serialize_value_into(&self, vm: &Vm, value: Value, result: &DebuggerValue) {
        set_value(result, self.serialize_value(vm, value, 0));
    }

    /// Lists the prototype and the own properties of the object of the ID into the result.
    pub(crate) fn properties_for_object(
        &self,
        vm: &Vm,
        object_id: u64,
        result: &DebuggerObjectProperties,
    ) -> Option<PropertiesError> {
        // NB: Serializing the properties may add objects to the table.
        let object = *self.objects.borrow().get(&object_id)?;
        Some(properties_for_object(self, vm, object, result))
    }

    /// What the object of the ID holds, see [`entries_of_object`].
    pub(crate) fn entries_of_object(
        &self,
        vm: &Vm,
        object_id: u64,
        start: usize,
        maximum_count: usize,
    ) -> Option<Json> {
        // NB: Serializing the entries may add objects to the table.
        let object = *self.objects.borrow().get(&object_id)?;
        Some(entries_of_object(self, vm, object, start, maximum_count))
    }
}

/// How many messages the objects of one table of the logged objects belong to.
const MESSAGES_PER_TABLE: usize = 500;

/// The objects of the messages that a page logs to its console, which DevTools may expand. Only the latest messages keep
/// theirs, so a page that logs in a loop doesn't keep alive everything it ever logged: A message's objects go into the
/// current table, and once that holds MESSAGES_PER_TABLE messages, it replaces the previous table.
#[derive(Default, Trace)]
pub(crate) struct LoggedObjects {
    current_table: OwnedObjectTable,
    previous_table: OwnedObjectTable,
    #[gc(untraced)]
    messages_in_current_table: Cell<usize>,
}

impl LoggedObjects {
    fn start_message(&self) {
        if self.messages_in_current_table.get() == MESSAGES_PER_TABLE {
            // NB: The previous table takes the objects of the current one, which starts over.
            let vm = Vm::of_this_thread();
            core::mem::swap(
                &mut *self.current_table.objects.borrow_mut(vm),
                &mut *self.previous_table.objects.borrow_mut(vm),
            );
            self.current_table.object_ids.swap(&self.previous_table.object_ids);
            self.current_table.clear();
            self.messages_in_current_table.set(0);
        }
        self.messages_in_current_table
            .set(self.messages_in_current_table.get() + 1);
    }

    /// The grips of the arguments of a message, of which a client is given the first 100.
    pub(crate) fn serialize_message_arguments(&self, vm: &Vm, arguments: &[Value]) -> Vec<Json> {
        self.start_message();
        let preview_arguments = &arguments[..arguments.len().min(100)];
        let mut serialized_arguments: Vec<Json> = preview_arguments
            .iter()
            .map(|argument| self.current_table.grip_value(vm, *argument, 0))
            .collect();
        if preview_arguments.len() < arguments.len() {
            serialized_arguments.push(Json::string("..."));
        }
        serialized_arguments
    }

    // https://console.spec.whatwg.org/#table
    /// The arguments of a console.table() message, given the data that the console made of the table.
    pub(crate) fn serialize_console_table_arguments(&self, vm: &Vm, table_data: Gc<Object>) -> Vec<Json> {
        self.start_message();
        self.current_table.console_table_arguments(vm, table_data)
    }

    pub(crate) fn contains(&self, object_id: u64) -> bool {
        self.current_table.contains(object_id) || self.previous_table.contains(object_id)
    }

    pub(crate) fn properties_for_object(
        &self,
        vm: &Vm,
        object_id: u64,
        result: &DebuggerObjectProperties,
    ) -> Option<PropertiesError> {
        if self.previous_table.contains(object_id) {
            return self.previous_table.properties_for_object(vm, object_id, result);
        }
        self.current_table.properties_for_object(vm, object_id, result)
    }

    pub(crate) fn entries_of_object(
        &self,
        vm: &Vm,
        object_id: u64,
        start: usize,
        maximum_count: usize,
    ) -> Option<Json> {
        [&self.previous_table, &self.current_table]
            .into_iter()
            .find_map(|table| table.entries_of_object(vm, object_id, start, maximum_count))
    }

    pub(crate) fn clear(&self) {
        self.current_table.clear();
        self.previous_table.clear();
        self.messages_in_current_table.set(0);
    }
}
