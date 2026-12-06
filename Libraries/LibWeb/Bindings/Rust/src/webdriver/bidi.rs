/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The remote values and the script evaluation of WebDriver BiDi, https://w3c.github.io/webdriver-bidi/

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use ak::Span;
use libjs_rust::api::{
    Array, ArrayBuffer, AsyncGenerator, BigInt, Date, EmbedderCell, EmbedderClass, EmbedderValue, ErrorData, ErrorKind,
    Gc, GeneratorObject, Map, MarkedVec, NativeFunction, Object, PrimitiveString, Promise, PropertyKey, PropertyKind,
    ProxyObject, Realm, RegExpObject, Root, Set, ThrowCompletionOr, Trace, Utf16View, Value, Vm, WeakMap, WeakSet,
    call, make_date, make_day, make_time, regexp_create, string_to_bigint, time_clip, wrappable_of,
};
use libweb_rust::dom::bindings::{self as dom_bindings, TreeLink};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::{window_proxy_cell, window_proxy_from_object};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, current_settings_object};
use crate::bindings::interface::{with_temporary_execution_context, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{WebIdlPromise, create_resolved_promise, react_to_promise};
use crate::crypto::crypto::generate_random_uuid;
use crate::dom::node::node_of;
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};
use crate::html::exception_reporting::{OmitError, report_an_exception};
use crate::html::running_scripts::run_a_classic_script;
use crate::infra::json::utf16_string_of_utf8;
use crate::webdriver::json::{
    ErrorCode, ErrorSlot, JsonBuilder, JsonCloneSteps, JsonNode, JsonNodeSteps, JsonPart, NODE_ARRAY, NODE_BOOLEAN,
    NODE_INTEGER, NODE_NULL, NODE_NUMBER, NODE_OBJECT, NODE_STRING, json_clone_steps, json_node_steps,
    web_webdriver_json_append, web_webdriver_set_error,
};

/// The steps that C++ gives a string to given their context, for the call.
type StringSteps = unsafe extern "C" fn(*mut c_void, Span<'_, u8>);

unsafe extern "C" {
    /// Sets the entry of the handle id in the handle object map of the realm of the settings object to the handle
    /// target cell.
    fn web_bidi_set_handle(settings: *mut c_void, handle_id: Span<'_, u8>, target: *mut c_void);

    /// The handle target cell of the handle id in the handle object map of the realm of the settings object, or null.
    fn web_bidi_get_handle(settings: *mut c_void, handle_id: Span<'_, u8>) -> *mut c_void;

    /// Gives the realm id of the realm of the settings object to the steps.
    fn web_bidi_realm_id(settings: *mut c_void, context: *mut c_void, steps: StringSteps);

    /// Gives the shared id of the node to the steps, or returns false if it has none.
    fn web_bidi_get_shared_id_for_a_node(node: *mut c_void, context: *mut c_void, steps: StringSteps) -> bool;

    /// Gives the navigable id of the navigable of the window of the WindowProxy to the steps, or returns false if it
    /// has none.
    fn web_bidi_window_proxy_navigable_id(window_proxy: *mut c_void, context: *mut c_void, steps: StringSteps) -> bool;

    /// Whether the wrappable is a NodeList (1), an HTMLCollection (2), or neither (0).
    fn web_bidi_collection_kind(wrappable: *mut c_void) -> u8;

    /// Lends the properties of the serialized node that are not remote values to the steps, and returns whether the
    /// node is a shadow root (1), and whether its mode is closed (2).
    fn web_bidi_node_properties(node: *mut c_void, context: *mut c_void, steps: JsonNodeSteps) -> u8;

    /// The shadow root of the element, or null.
    fn web_bidi_shadow_root_of(element: *mut c_void) -> *mut c_void;

    /// The node that the shared id names for the realm of the settings object, or null and the error in the slot.
    fn web_bidi_deserialize_shared_reference(
        error: &ErrorSlot,
        settings: *mut c_void,
        shared_id: Span<'_, u8>,
    ) -> *mut c_void;

    /// Runs the completion steps of a command with the result of the JSON clone steps.
    fn web_bidi_complete_command(on_complete: *mut c_void, context: *mut c_void, steps: JsonCloneSteps);

    /// Keeps the completion steps of a command whose evaluation awaits a promise, and the state of the evaluation,
    /// until the evaluation completes or its realm is destroyed, and returns the id of the evaluation.
    fn web_bidi_add_pending_evaluation(settings: *mut c_void, on_complete: *mut c_void, state: *mut c_void) -> u64;

    /// Completes the evaluation of the id, unless it completed already, with the result of the JSON clone steps.
    fn web_bidi_complete_pending_evaluation(id: u64, context: *mut c_void, steps: JsonCloneSteps);

    /// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
    fn web_bidi_run_activation_notification_steps(settings: *mut c_void);

    /// Emits a script message with the channel and the data that the JSON clone steps append, if the session enables
    /// the event for the current realm.
    fn web_bidi_emit_script_message(channel: Span<'_, u8>, context: *mut c_void, steps: JsonCloneSteps);

    /// Whether a BiDi session is active.
    fn web_bidi_is_active() -> bool;

    /// The error reporting steps of log.entryAdded given the text of the error, and the JSON clone steps that append
    /// its stack trace.
    fn web_bidi_error_reporting_steps(
        settings: *mut c_void,
        text: Span<'_, u8>,
        context: *mut c_void,
        steps: JsonCloneSteps,
    );
}

/// A JSON value of WebDriver BiDi, which this appends to a JSON builder of C++.
pub(crate) enum Json {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    String(Vec<u8>),
    Array(Vec<Json>),
    Object(JsonObject),
}

/// A JSON object, whose members keep the order they were added in.
#[derive(Default)]
pub(crate) struct JsonObject(Vec<(Vec<u8>, Json)>);

impl JsonObject {
    fn set(&mut self, key: &str, value: Json) {
        if let Some(member) = self.0.iter_mut().find(|(member_key, _)| member_key == key.as_bytes()) {
            member.1 = value;
        } else {
            self.0.push((key.as_bytes().to_vec(), value));
        }
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(member_key, _)| member_key != key.as_bytes());
    }

    fn get(&self, key: &str) -> Option<&Json> {
        self.0
            .iter()
            .find(|(member_key, _)| member_key == key.as_bytes())
            .map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        self.0
            .iter_mut()
            .find(|(member_key, _)| member_key == key.as_bytes())
            .map(|(_, value)| value)
    }

    fn get_string(&self, key: &str) -> Option<&[u8]> {
        match self.get(key) {
            Some(Json::String(string)) => Some(string),
            _ => None,
        }
    }

    fn get_object(&self, key: &str) -> Option<&JsonObject> {
        match self.get(key) {
            Some(Json::Object(object)) => Some(object),
            _ => None,
        }
    }
}

fn append_part(builder: &JsonBuilder, part: JsonPart, boolean: bool, number: f64, length: u32, string: &[u8]) {
    // SAFETY: The builder is live for the call.
    unsafe { web_webdriver_json_append(builder, part, boolean, number, length, Span::new(string)) };
}

fn length_of(length: usize) -> u32 {
    u32::try_from(length).expect("a JSON value has fewer than 2^32 items")
}

impl Json {
    fn string(string: &str) -> Self {
        Self::String(string.as_bytes().to_vec())
    }

    /// Appends the parts of the value to the builder in preorder.
    pub(crate) fn append_to(&self, builder: &JsonBuilder) {
        match self {
            Self::Null => append_part(builder, JsonPart::Null, false, 0.0, 0, &[]),
            Self::Boolean(boolean) => append_part(builder, JsonPart::Boolean, *boolean, 0.0, 0, &[]),
            Self::Integer(integer) => append_part(builder, JsonPart::Integer, false, *integer as f64, 0, &[]),
            Self::Number(number) => append_part(builder, JsonPart::Number, false, *number, 0, &[]),
            Self::String(string) => append_part(builder, JsonPart::String, false, 0.0, 0, string),
            Self::Array(items) => {
                append_part(builder, JsonPart::BeginArray, false, 0.0, length_of(items.len()), &[]);
                for (index, item) in items.iter().enumerate() {
                    append_part(builder, JsonPart::Index, false, 0.0, length_of(index), &[]);
                    item.append_to(builder);
                }
                append_part(builder, JsonPart::End, false, 0.0, 0, &[]);
            }
            Self::Object(object) => {
                append_part(builder, JsonPart::BeginObject, false, 0.0, 0, &[]);
                for (key, value) in &object.0 {
                    append_part(builder, JsonPart::Key, false, 0.0, 0, key);
                    value.append_to(builder);
                }
                append_part(builder, JsonPart::End, false, 0.0, 0, &[]);
            }
        }
    }

    /// The JSON value of the nodes that C++ lends, given the nodes of the value at their front, which this takes off
    /// the front along with every node of its items.
    fn of_nodes(nodes: &mut core::slice::Iter<'_, JsonNode<'_>>) -> Self {
        let node = nodes.next().expect("C++ lends every item");
        match node.kind {
            NODE_NULL => Self::Null,
            NODE_BOOLEAN => Self::Boolean(node.boolean),
            NODE_NUMBER => Self::Number(node.number),
            NODE_INTEGER => Self::Integer(node.number as i64),
            NODE_STRING => Self::String(node.string.as_slice().to_vec()),
            NODE_ARRAY => Self::Array((0..node.length).map(|_| Self::of_nodes(nodes)).collect()),
            kind => {
                assert_eq!(kind, NODE_OBJECT);
                let mut object = JsonObject::default();
                for _ in 0..node.length {
                    let key = nodes.as_slice().first().expect("C++ lends every property").key;
                    let value = Self::of_nodes(nodes);
                    object.0.push((key.as_slice().to_vec(), value));
                }
                Self::Object(object)
            }
        }
    }

    /// The JSON value that C++ lends to the steps that it is given.
    fn lent_by_cpp(lend: impl FnOnce(*mut c_void, JsonNodeSteps)) -> Self {
        let mut result = None;
        {
            let mut steps = |nodes: &[JsonNode<'_>]| result = Some(Self::of_nodes(&mut nodes.iter()));
            let (context, steps) = json_node_steps(&mut steps);
            lend(context, steps);
        }
        result.expect("C++ lends a JSON value")
    }

    fn as_number(&self) -> Option<f64> {
        match self {
            Self::Integer(integer) => Some(*integer as f64),
            Self::Number(number) => Some(*number),
            _ => None,
        }
    }
}

/// The string that C++ gives to the steps that it is given, if it gives one.
fn string_given_by_cpp(give: impl FnOnce(*mut c_void, StringSteps)) -> Option<Vec<u8>> {
    unsafe extern "C" fn on_string(context: *mut c_void, string: Span<'_, u8>) {
        // SAFETY: The context is the string of the caller, and C++ lends the string for the call.
        unsafe { *context.cast::<Option<Vec<u8>>>() = Some(string.as_slice().to_vec()) };
    }
    let mut string: Option<Vec<u8>> = None;
    give(core::ptr::from_mut(&mut string).cast(), on_string);
    string
}

fn wtf8_of_string_value(value: Value) -> Vec<u8> {
    value.as_string().utf16_string_view().to_wtf8()
}

fn random_uuid() -> Vec<u8> {
    Utf16View::of_string(&generate_random_uuid()).to_wtf8()
}

/// https://w3c.github.io/webdriver-bidi/#realm-id
fn realm_id(settings: &CppEnvironmentSettingsObject) -> Vec<u8> {
    string_given_by_cpp(|context, steps| {
        // SAFETY: The settings object is live, and the context outlives the call.
        unsafe { web_bidi_realm_id(settings.as_ptr(), context, steps) };
    })
    .expect("a realm has an id")
}

/// https://w3c.github.io/webdriver-bidi/#type-script-ResultOwnership
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultOwnership {
    Root,
    None,
}

/// https://w3c.github.io/webdriver-bidi/#type-script-SerializationOptions
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum IncludeShadowTree {
    None,
    Open,
    All,
}

/// The serialization options as C++ passes them, WebDriver::BiDi::RemoteValueSerializationOptions in
/// Libraries/LibWeb/WebDriver/BiDi/RemoteValue.h.
#[repr(C)]
pub(crate) struct FfiSerializationOptions {
    has_max_dom_depth: bool,
    max_dom_depth: u64,
    has_max_object_depth: bool,
    max_object_depth: u64,
    include_shadow_tree: IncludeShadowTree,
}

/// https://w3c.github.io/webdriver-bidi/#type-script-SerializationOptions
/// NB: An empty depth is null, which does not limit the depth.
#[derive(Clone, Copy)]
struct SerializationOptions {
    max_dom_depth: Option<u64>,
    max_object_depth: Option<u64>,
    include_shadow_tree: IncludeShadowTree,
}

impl Default for SerializationOptions {
    fn default() -> Self {
        Self {
            max_dom_depth: Some(0),
            max_object_depth: None,
            include_shadow_tree: IncludeShadowTree::None,
        }
    }
}

impl From<&FfiSerializationOptions> for SerializationOptions {
    fn from(options: &FfiSerializationOptions) -> Self {
        Self {
            max_dom_depth: options.has_max_dom_depth.then_some(options.max_dom_depth),
            max_object_depth: options.has_max_object_depth.then_some(options.max_object_depth),
            include_shadow_tree: options.include_shadow_tree,
        }
    }
}

/// https://w3c.github.io/webdriver-bidi/#protocol-definition
fn as_js_uint(value: &Json) -> Option<u64> {
    const MAXIMUM_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    let number = value.as_number()?;
    if number.is_nan() || number < 0.0 || number > MAXIMUM_SAFE_INTEGER || number.trunc() != number {
        return None;
    }
    Some(number as u64)
}

/// https://w3c.github.io/webdriver-bidi/#type-script-SerializationOptions
fn parse_serialization_options(value: &Json) -> Result<SerializationOptions, &'static str> {
    // script.SerializationOptions = {
    //   ? maxDomDepth: (js-uint / null) .default 0,
    //   ? maxObjectDepth: (js-uint / null) .default null,
    //   ? includeShadowTree: ("none" / "open" / "all") .default "none",
    // }
    let Json::Object(object) = value else {
        return Err("Serialization options must be an object");
    };
    let mut options = SerializationOptions::default();

    if let Some(max_dom_depth) = object.get("maxDomDepth") {
        options.max_dom_depth = match max_dom_depth {
            Json::Null => None,
            _ => Some(as_js_uint(max_dom_depth).ok_or("maxDomDepth must be an unsigned integer or null")?),
        };
    }

    if let Some(max_object_depth) = object.get("maxObjectDepth")
        && !matches!(max_object_depth, Json::Null)
    {
        options.max_object_depth =
            Some(as_js_uint(max_object_depth).ok_or("maxObjectDepth must be an unsigned integer or null")?);
    }

    if let Some(include_shadow_tree) = object.get("includeShadowTree") {
        options.include_shadow_tree = match include_shadow_tree {
            Json::String(string) if string == b"none" => IncludeShadowTree::None,
            Json::String(string) if string == b"open" => IncludeShadowTree::Open,
            Json::String(string) if string == b"all" => IncludeShadowTree::All,
            _ => return Err("includeShadowTree must be \"none\", \"open\" or \"all\""),
        };
    }

    Ok(options)
}

/// https://w3c.github.io/webdriver-bidi/#type-script-ResultOwnership
fn parse_result_ownership(value: &Json) -> Result<ResultOwnership, &'static str> {
    // script.ResultOwnership = "root" / "none"
    match value {
        Json::String(string) if string == b"root" => Ok(ResultOwnership::Root),
        Json::String(string) if string == b"none" => Ok(ResultOwnership::None),
        _ => Err("Result ownership must be \"root\" or \"none\""),
    }
}

/// The value that a handle names, which the handle object map of C++ keeps alive.
#[derive(Trace)]
struct HandleTarget {
    value: Value,
}

static HANDLE_TARGET_CLASS: EmbedderClass<HandleTarget> = EmbedderClass::new("WebDriverBiDiHandleTarget");

impl EmbedderValue for HandleTarget {
    const CLASS: &'static EmbedderClass<Self> = &HANDLE_TARGET_CLASS;
}

/// https://w3c.github.io/webdriver-bidi/#serialize-primitive-protocol-value
fn serialize_primitive_protocol_value(value: Value) -> Option<Json> {
    // 1. Let remote value be undefined.
    let mut remote_value = JsonObject::default();

    // 2. In the following list of conditions and associated steps, run the first set of steps for which the associated
    //    condition is true, if any:
    // -> Type(value) is undefined
    if value.is_undefined() {
        // Let remote value be a map matching the script.UndefinedValue production in the local end definition.
        remote_value.set("type", Json::string("undefined"));
    }
    // -> Type(value) is Null
    else if value.is_null() {
        // Let remote value be a map matching the script.NullValue production in the local end definition.
        remote_value.set("type", Json::string("null"));
    }
    // -> Type(value) is String
    else if value.is_string() {
        // Let remote value be a map matching the script.StringValue production in the local end definition, with the
        // value property set to value.
        remote_value.set("type", Json::string("string"));
        remote_value.set("value", Json::String(wtf8_of_string_value(value)));
    }
    // -> Type(value) is Number
    else if value.is_number() {
        // 1. Switch on the value of value:
        // NaN
        let serialized = if value.is_nan() {
            Json::string("NaN")
        }
        // -0
        else if value.is_negative_zero() {
            Json::string("-0")
        }
        // Infinity
        else if value.is_positive_infinity() {
            Json::string("Infinity")
        }
        // -Infinity
        else if value.is_negative_infinity() {
            Json::string("-Infinity")
        }
        // Otherwise:
        else if value.is_int32() {
            Json::Integer(i64::from(value.as_i32()))
        } else {
            Json::Number(value.as_f64())
        };

        // 2. Let remote value be a map matching the script.NumberValue production in the local end definition, with the
        //    value property set to serialized.
        remote_value.set("type", Json::string("number"));
        remote_value.set("value", serialized);
    }
    // -> Type(value) is Boolean
    else if value.is_boolean() {
        // Let remote value be a map matching the script.BooleanValue production in the local end definition, with the
        // value property set to value.
        remote_value.set("type", Json::string("boolean"));
        remote_value.set("value", Json::Boolean(value.as_bool()));
    }
    // -> Type(value) is BigInt
    else if value.is_bigint() {
        // Let remote value be a map matching the script.BigIntValue production in the local end definition, with the
        // value property set to the result of running the ToString operation on value.
        remote_value.set("type", Json::string("bigint"));
        // NB: BigInt::to_utf16_string() gives the source text, with the n suffix that ToString does not give.
        remote_value.set(
            "value",
            Json::String(value.as_bigint().big_integer().to_string().into_bytes()),
        );
    } else {
        return None;
    }

    // 3. Return remote value
    Some(Json::Object(remote_value))
}

fn child_serialization_options_for_object_depth(options: SerializationOptions) -> SerializationOptions {
    // 1. Let child serialization options be a clone of serialization options.
    let mut child_serialization_options = options;

    // 2. If child serialization options["maxObjectDepth"] is not null, set child serialization options["maxObjectDepth"]
    //    to child serialization options["maxObjectDepth"] - 1.
    if let Some(max_object_depth) = child_serialization_options.max_object_depth {
        child_serialization_options.max_object_depth = Some(max_object_depth - 1);
    }

    child_serialization_options
}

/// NB: A serialization gives every object it may name twice a marker as its internalId, and then the internalId of each
///     object it named twice, or removes the marker of one it named once. The internal id of a remote value is known
///     only once the value is serialized again.
struct Serializer<'a> {
    vm: &'a Vm,
    settings: &'a CppEnvironmentSettingsObject,
    realm: Gc<Realm>,

    /// NB: The depth of the remote value being serialized, which an object graph of web content decides.
    depth: usize,

    /// https://w3c.github.io/webdriver-bidi/#serialization-internal-map
    /// NB: The objects of the map are kept alive, as serializing may run script that drops them, so that the address
    ///     of an object is not reused for another one while the map names it.
    serialization_internal_map_objects: MarkedVec<'a, Gc<Object>>,
    serialization_internal_map: HashMap<usize, u64>,
    duplicated_markers: HashSet<u64>,
    next_marker: u64,
    internal_ids: HashMap<u64, Vec<u8>>,
}

fn marker_string(marker: u64) -> Vec<u8> {
    marker.to_string().into_bytes()
}

fn address_of(object: Gc<Object>) -> usize {
    object.as_ptr().addr()
}

impl<'a> Serializer<'a> {
    fn new(vm: &'a Vm, settings: &'a CppEnvironmentSettingsObject) -> Self {
        Self {
            vm,
            settings,
            realm: settings.realm(),
            depth: 0,
            serialization_internal_map_objects: MarkedVec::new(vm),
            serialization_internal_map: HashMap::new(),
            duplicated_markers: HashSet::new(),
            next_marker: 0,
            internal_ids: HashMap::new(),
        }
    }

    /// https://w3c.github.io/webdriver-bidi/#handle-for-an-object
    fn handle_for_an_object(&self, ownership_type: ResultOwnership, object: Value) -> Option<Vec<u8>> {
        // 1. If ownership type is equal "none", return null.
        if ownership_type == ResultOwnership::None {
            return None;
        }

        // 2. Let handle id be a new, unique, string handle for object.
        let handle_id = random_uuid();

        // 3. Let handle map be realm's handle object map
        // 4. Set handle map[handle id] to object.
        let target = HANDLE_TARGET_CLASS.allocate(self.vm, |_| HandleTarget { value: object });
        // SAFETY: The settings object and the target are live.
        unsafe { web_bidi_set_handle(self.settings.as_ptr(), Span::new(&handle_id), target.as_ptr().cast()) };

        // 5. Return handle id as a result.
        Some(handle_id)
    }

    /// https://w3c.github.io/webdriver-bidi/#set-internal-ids-if-needed
    fn set_internal_ids_if_needed(&mut self, remote_value: &mut JsonObject, object: Gc<Object>) {
        // 1. If the serialization internal map does not contain object, set serialization internal map[object] to remote
        //    value.
        let Some(&marker) = self.serialization_internal_map.get(&address_of(object)) else {
            let marker = self.next_marker;
            self.next_marker += 1;
            self.serialization_internal_map_objects.push(object);
            self.serialization_internal_map.insert(address_of(object), marker);
            remote_value.set("internalId", Json::String(marker_string(marker)));
            return;
        };

        // 2. Otherwise, run the following steps:
        //     1. Let previously serialized remote value be serialization internal map[object].
        //     2. If previously serialized remote value does not have a field internalId, run the following steps:
        //         1. Let internal id be the string representation of a UUID based on truly random, or pseudo-random
        //            numbers.
        //         2. Set the internalId field of previously serialized remote value to internal id.
        //     3. Set the internalId field of remote value to a field internalId in previously serialized remote value.
        self.duplicated_markers.insert(marker);
        remote_value.set("internalId", Json::String(marker_string(marker)));
    }

    fn assign_internal_ids(&mut self, value: &mut Json) {
        let Json::Object(remote_value) = value else {
            return;
        };

        if let Some(Json::String(marker)) = remote_value.get("internalId") {
            let marker: u64 = core::str::from_utf8(marker)
                .ok()
                .and_then(|marker| marker.parse().ok())
                .expect("an internalId is a marker");
            if self.duplicated_markers.contains(&marker) {
                let internal_id = self.internal_ids.entry(marker).or_insert_with(random_uuid).clone();
                remote_value.set("internalId", Json::String(internal_id));
            } else {
                remote_value.remove("internalId");
            }
        }

        for_each_child_remote_value(remote_value, &mut |child| self.assign_internal_ids(child));
    }

    /// https://w3c.github.io/webdriver-bidi/#serialize-as-a-list
    fn serialize_as_a_list(
        &mut self,
        values: &MarkedVec<'_, Value>,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        // 1. If serialization options["maxObjectDepth"] is not null, assert: serialization options["maxObjectDepth"] is
        //    greater than 0.
        assert!(serialization_options.max_object_depth != Some(0));

        // 2. Let serialized be a new list.
        let mut serialized = Vec::with_capacity(values.len());

        // 3. For each child value in IteratorToList(GetIterator(iterable, sync)):
        for index in 0..values.len() {
            let child_value = values.get(index).expect("the index is in range");

            // 1. Let child serialization options be a clone of serialization options.
            // 2. If child serialization options["maxObjectDepth"] is not null, set child serialization
            //    options["maxObjectDepth"] to child serialization options["maxObjectDepth"] - 1.
            let child_serialization_options = child_serialization_options_for_object_depth(serialization_options);

            // 3. Let serialized child be the result of serialize as a remote value with child value, child
            //    serialization options, ownership type, serialization internal map, realm, and session.
            // 4. Append serialized child to serialized.
            serialized.push(self.serialize_as_a_remote_value(child_value, child_serialization_options, ownership_type));
        }

        // 4. Return serialized
        Json::Array(serialized)
    }

    /// https://w3c.github.io/webdriver-bidi/#serialize-as-a-mapping, given the keys and the values of the items one
    /// after the other.
    fn serialize_as_a_mapping(
        &mut self,
        items: &MarkedVec<'_, Value>,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        // 1. If serialization options["maxObjectDepth"] is not null, assert: serialization options["maxObjectDepth"] is
        //    greater than 0.
        assert!(serialization_options.max_object_depth != Some(0));

        // 2. Let serialized be a new list.
        let mut serialized = Vec::with_capacity(items.len() / 2);

        // 3. For item in IteratorToList(GetIterator(iterable, sync)):
        for index in (0..items.len()).step_by(2) {
            // 1. Assert: IsArray(item)
            // 2. Let property be CreateListFromArrayLike(item)
            // 3. Assert: property is a list of size 2
            // 4. Let key be property[0] and let value be property[1]
            let key = items.get(index).expect("an item has a key");
            let value = items.get(index + 1).expect("an item has a value");

            // 5. Let child serialization options be a clone of serialization options.
            // 6. If child serialization options["maxObjectDepth"] is not null, set child serialization
            //    options["maxObjectDepth"] to child serialization options["maxObjectDepth"] - 1.
            let child_serialization_options = child_serialization_options_for_object_depth(serialization_options);

            // 7. If Type(key) is String, let serialized key be child key, otherwise let serialized key be the result of
            //    serialize as a remote value with child key, child serialization options, ownership type,
            //    serialization internal map, realm, and session.
            let serialized_key = if key.is_string() {
                Json::String(wtf8_of_string_value(key))
            } else {
                self.serialize_as_a_remote_value(key, child_serialization_options, ownership_type)
            };

            // 8. Let serialized value be the result of serialize as a remote value with value, child serialization
            //    options, ownership type, serialization internal map, realm, and session.
            let serialized_value = self.serialize_as_a_remote_value(value, child_serialization_options, ownership_type);

            // 9. Let serialized child be («serialized key, serialized value»).
            // 10. Append serialized child to serialized.
            serialized.push(Json::Array(vec![serialized_key, serialized_value]));
        }

        // 4. Return serialized
        Json::Array(serialized)
    }

    /// https://w3c.github.io/webdriver-bidi/#serialize-an-array-like
    #[allow(clippy::too_many_arguments)]
    fn serialize_an_array_like(
        &mut self,
        production: &str,
        handle_id: Option<Vec<u8>>,
        known_object: bool,
        value: Gc<Object>,
        items: &MarkedVec<'_, Value>,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        // 1. Let remote value be a map matching production, with the handle property set to handle id if it's not
        //    null, or omitted otherwise.
        let mut remote_value = JsonObject::default();
        remote_value.set("type", Json::string(production));
        if let Some(handle_id) = handle_id {
            remote_value.set("handle", Json::String(handle_id));
        }

        // 2. Set internal ids if needed with serialization internal map, remote value and value.
        self.set_internal_ids_if_needed(&mut remote_value, value);

        // 3. If known object is false, and serialization options["maxObjectDepth"] is not 0:
        if !known_object && serialization_options.max_object_depth != Some(0) {
            // 1. Let serialized be the result of serialize as a list with CreateArrayIterator(value, value),
            //    serialization options, ownership type, serialization internal map, realm, and session.
            // 2. If serialized is not null, set field value of remote value to serialized.
            let serialized = self.serialize_as_a_list(items, serialization_options, ownership_type);
            remote_value.set("value", serialized);
        }

        // 4. Return remote value
        Json::Object(remote_value)
    }

    /// NB: The elements of an Array-like that CreateArrayIterator visits.
    fn array_like_items(&self, object: Gc<Object>) -> MarkedVec<'a, Value> {
        // AD-HOC: The length of an Array-like does not need to match the elements it has, so the remote value of one
        //         lists this many elements at most.
        const MAXIMUM_ITEMS: u64 = 1 << 16;

        let vm = self.vm;
        let items = MarkedVec::new(vm);
        let Ok(length_value) = object.get(vm, &vm.names.length) else {
            return items;
        };
        let Ok(length) = length_value.to_length(vm) else {
            return items;
        };
        for index in 0..length.min(MAXIMUM_ITEMS) {
            let item = object.get(vm, &PropertyKey::from_number(index));
            items.push(item.unwrap_or(Value::UNDEFINED));
        }
        items
    }

    /// The items of an Array-like that serialize an Array-like serializes, if it serializes them.
    fn array_like_items_if_serialized(
        &self,
        known_object: bool,
        serialization_options: SerializationOptions,
        object: Gc<Object>,
    ) -> MarkedVec<'a, Value> {
        if !known_object && serialization_options.max_object_depth != Some(0) {
            self.array_like_items(object)
        } else {
            MarkedVec::new(self.vm)
        }
    }

    /// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
    fn serialize_as_a_remote_value(
        &mut self,
        value: Value,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        // AD-HOC: A remote value deeper than this is serialized as if the serialization options allowed no deeper
        //         objects and nodes, so that serializing it does not exhaust the stack, and its JSON can be parsed.
        const MAXIMUM_DEPTH: usize = 100;
        self.depth += 1;
        let remote_value = if self.depth > MAXIMUM_DEPTH
            && (serialization_options.max_object_depth != Some(0) || serialization_options.max_dom_depth != Some(0))
        {
            let limited_serialization_options = SerializationOptions {
                max_object_depth: Some(0),
                max_dom_depth: Some(0),
                ..serialization_options
            };
            self.serialize_as_a_remote_value(value, limited_serialization_options, ownership_type)
        } else {
            let value = Root::new(self.vm, value);
            self.serialize_value(value.value(), serialization_options, ownership_type)
        };
        self.depth -= 1;
        remote_value
    }

    fn serialize_value(
        &mut self,
        value: Value,
        serialization_options: SerializationOptions,
        mut ownership_type: ResultOwnership,
    ) -> Json {
        let vm = self.vm;

        // 1. Let remote value be a result of serialize primitive protocol value given a value.
        // 2. If remote value is not undefined, return remote value.
        if let Some(remote_value) = serialize_primitive_protocol_value(value) {
            return remote_value;
        }

        // 3. Let handle id be the handle for an object with realm, ownership type and value.
        let handle_id = self.handle_for_an_object(ownership_type, value);

        let simple = |r#type: &str| {
            let mut remote_value = JsonObject::default();
            remote_value.set("type", Json::string(r#type));
            if let Some(handle_id) = &handle_id {
                remote_value.set("handle", Json::String(handle_id.clone()));
            }
            remote_value
        };

        // -> Type(value) is Symbol
        if value.is_symbol() {
            // Let remote value be a map matching the script.SymbolRemoteValue production in the local end definition,
            // with the handle property set to handle id if it's not null, or omitted otherwise.
            return Json::Object(simple("symbol"));
        }

        assert!(value.is_object());
        let object = value.as_object();

        // 4. Set ownership type to "none".
        ownership_type = ResultOwnership::None;

        // 5. Let known object be true, if value is in the serialization internal map, otherwise false.
        let known_object = self.serialization_internal_map.contains_key(&address_of(object));

        // 6. In the following list of conditions and associated steps, run the first set of steps for which the
        //    associated condition is true:
        // -> IsArray(value)
        if value.is_array(vm).unwrap_or(false) {
            // Let remote value be serialize an Array-like with session, script.ArrayRemoteValue, handle id, known
            // object, value, serialization options, ownership type, serialization internal map, realm, and session.
            let items = self.array_like_items_if_serialized(known_object, serialization_options, object);
            return self.serialize_an_array_like(
                "array",
                handle_id,
                known_object,
                object,
                &items,
                serialization_options,
                ownership_type,
            );
        }

        // -> IsRegExp(value)
        // NB: This does not get @@match, which would run script.
        if let Some(regexp) = object.downcast::<RegExpObject>() {
            // 1. Let pattern be ToString(Get(value, "source")).
            // 2. Let flags be ToString(Get(value, "flags")).
            // NB: These are the source and flags the RegExp object has, without running script.
            let pattern = Utf16View::of_string(&regexp.pattern()).to_wtf8();
            let flags = Utf16View::of_string(&regexp.flags()).to_wtf8();

            // 3. Let serialized be a map matching the script.RegExpValue production in the local end definition, with
            //    the pattern property set to the pattern and the the flags property set to the flags.
            let mut serialized = JsonObject::default();
            serialized.set("pattern", Json::String(pattern));
            serialized.set("flags", Json::String(flags));

            // 4. Let remote value be a map matching the script.RegExpRemoteValue production in the local end
            //    definition, with the handle property set to handle id if it's not null, or omitted otherwise, and the
            //    value property set to serialized.
            let mut remote_value = simple("regexp");
            remote_value.set("value", Json::Object(serialized));
            return Json::Object(remote_value);
        }

        // -> value has a [[DateValue]] internal slot.
        if let Some(date) = object.downcast::<Date>() {
            // 1. Set serialized to Call(Date.prototype.toISOString, value).
            // 2. Assert: serialized is not a throw completion.
            // NB: toISOString throws a RangeError for an invalid date.
            let mut remote_value = simple("date");
            if date.date_value().is_finite() {
                remote_value.set(
                    "value",
                    Json::String(Utf16View::of_string(&date.iso_date_string()).to_wtf8()),
                );
            } else {
                remote_value.set("value", Json::string("Invalid Date"));
            }

            // 3. Let remote value be a map matching the script.DateRemoteValue production in the local end definition,
            //    with the handle property set to handle id if it's not null, or omitted otherwise, and the value set to
            //    serialized.
            return Json::Object(remote_value);
        }

        // -> value has a [[MapData]] internal slot
        if let Some(map) = object.downcast::<Map>() {
            // 1. Let remote value be a map matching the script.MapRemoteValue production in the local end definition,
            //    with the handle property set to handle id if it's not null, or omitted otherwise.
            let mut remote_value = simple("map");

            // 2. Set internal ids if needed with serialization internal map, remote value and value.
            self.set_internal_ids_if_needed(&mut remote_value, object);

            // 3. Let serialized be null.
            // 4. If known object is false, and serialization options["maxObjectDepth"] is not 0, run the following
            //    steps:
            if !known_object && serialization_options.max_object_depth != Some(0) {
                // 1. Let serialized be the result of serialize as a mapping with CreateMapIterator(value, key+value),
                //    serialization options, ownership type, serialization internal map, realm, and session.
                let entries = MarkedVec::new(vm);
                map.for_each_entry(|key, entry_value| {
                    entries.push(key);
                    entries.push(entry_value);
                });

                // 5. If serialized is not null, set field value of remote value to serialized.
                let serialized = self.serialize_as_a_mapping(&entries, serialization_options, ownership_type);
                remote_value.set("value", serialized);
            }
            return Json::Object(remote_value);
        }

        // -> value has a [[SetData]] internal slot
        if let Some(set) = object.downcast::<Set>() {
            // 1. Let remote value be a map matching the script.SetRemoteValue production in the local end definition,
            //    with the handle property set to handle id if it's not null, or omitted otherwise.
            let mut remote_value = simple("set");

            // 2. Set internal ids if needed with serialization internal map, remote value and value.
            self.set_internal_ids_if_needed(&mut remote_value, object);

            // 3. Let serialized be null.
            // 4. If known object is false, and serialization options["maxObjectDepth"] is not 0, run the following
            //    steps:
            if !known_object && serialization_options.max_object_depth != Some(0) {
                // 1. Let serialized be the result of serialize as a list with CreateSetIterator(value, value),
                //    serialization options, ownership type, serialization internal map, realm, and session.
                let values = MarkedVec::new(vm);
                set.for_each_value(|entry| values.push(entry));

                // 5. If serialized is not null, set field value of remote value to serialized.
                let serialized = self.serialize_as_a_list(&values, serialization_options, ownership_type);
                remote_value.set("value", serialized);
            }
            return Json::Object(remote_value);
        }

        // -> value has a [[WeakMapData]] internal slot
        if object.downcast::<WeakMap>().is_some() {
            return Json::Object(simple("weakmap"));
        }

        // -> value has a [[WeakSetData]] internal slot
        if object.downcast::<WeakSet>().is_some() {
            return Json::Object(simple("weakset"));
        }

        // -> value has a [[GeneratorState]] internal slot or [[AsyncGeneratorState]] internal slot
        if object.downcast::<GeneratorObject>().is_some() || object.downcast::<AsyncGenerator>().is_some() {
            return Json::Object(simple("generator"));
        }

        // -> value has an [[ErrorData]] internal slot
        // NB: A platform object such as a DOMException exposes error data too, but has no [[ErrorData]] internal slot.
        if !object.is_platform_object() && object.has_error_data() {
            return Json::Object(simple("error"));
        }

        // -> value has a [[ProxyHandler]] internal slot and a [[ProxyTarget]] internal slot
        if object.downcast::<ProxyObject>().is_some() {
            return Json::Object(simple("proxy"));
        }

        // -> IsPromise(value)
        if object.downcast::<Promise>().is_some() {
            return Json::Object(simple("promise"));
        }

        // -> value has a [[TypedArrayName]] internal slot
        if object.is_typed_array() {
            return Json::Object(simple("typedarray"));
        }

        // -> value has an [[ArrayBufferData]] internal slot
        if object.downcast::<ArrayBuffer>().is_some() {
            return Json::Object(simple("arraybuffer"));
        }

        // SAFETY: The wrapper keeps its live wrappable alive.
        let collection_kind =
            wrappable_of(&object).map_or(0, |wrappable| unsafe { web_bidi_collection_kind(wrappable.as_ptr()) });

        // -> value is a platform object that implements NodeList
        // -> value is a platform object that implements HTMLCollection
        if collection_kind != 0 {
            // Let remote value be serialize an Array-like with script.NodeListRemoteValue, handle id, known object,
            // value, serialization options, ownership type, serialization internal map, realm, and session.
            // Let remote value be serialize an Array-like with script.HTMLCollectionRemoteValue, handle id, known
            // object, value, serialization options, ownership type, known object, serialization internal map, realm,
            // and session.
            let production = if collection_kind == 1 {
                "nodelist"
            } else {
                "htmlcollection"
            };
            let items = self.array_like_items_if_serialized(known_object, serialization_options, object);
            return self.serialize_an_array_like(
                production,
                handle_id,
                known_object,
                object,
                &items,
                serialization_options,
                ownership_type,
            );
        }

        // -> value is a platform object that implements Node
        if let Some(node) = DomNode::of_wrapper(&object, NodeClassId::Node) {
            let remote_value = simple("node");
            return self.serialize_a_node(
                remote_value,
                node,
                object,
                known_object,
                serialization_options,
                ownership_type,
            );
        }

        // -> value is a platform object that implements WindowProxy
        if let Some(window_proxy) = window_proxy_from_object(object) {
            // 1. Let window be the value of value's [[WindowProxy]] internal slot.
            // 2. Let navigable be window's navigable.
            // 3. Let navigable id be the navigable id for navigable.
            let navigable_id = string_given_by_cpp(|context, steps| {
                // SAFETY: The WindowProxy is live, and the context outlives the call.
                unsafe { web_bidi_window_proxy_navigable_id(window_proxy_cell(window_proxy), context, steps) };
            });

            // 4. Let serialized be a map matching the script.WindowProxyProperties production in the local end
            //    definition with the context property set to navigable id.
            let mut serialized = JsonObject::default();
            serialized.set("context", navigable_id.map_or(Json::Null, Json::String));

            // 5. Let remote value be a map matching the script.WindowProxyRemoteValue production in the local end
            //    definition, with the handle property set to handle id if it's not null, or omitted otherwise, and the
            //    value property set to serialized.
            let mut remote_value = simple("window");
            remote_value.set("value", Json::Object(serialized));
            return Json::Object(remote_value);
        }

        // -> value is a platform object
        if object.is_platform_object() {
            // Let remote value be a map matching the script.ObjectRemoteValue production in the local end definition,
            // with the handle property set to handle id if it's not null, or omitted otherwise.
            return Json::Object(simple("object"));
        }

        // -> IsCallable(value)
        if object.is_function() {
            // Let remote value be a map matching the script.FunctionRemoteValue production in the local end
            // definition, with the handle property set to handle id if it's not null, or omitted otherwise.
            return Json::Object(simple("function"));
        }

        // -> Otherwise:
        // 1. Assert: Type(value) is Object
        // 2. Let remote value be a map matching the script.ObjectRemoteValue production in the local end definition,
        //    with the handle property set to handle id if it's not null, or omitted otherwise.
        let mut remote_value = simple("object");

        // 3. Set internal ids if needed with serialization internal map, remote value and value.
        self.set_internal_ids_if_needed(&mut remote_value, object);

        // 4. Let serialized be null.
        // 5. If known object is false, and serialization options["maxObjectDepth"] is not 0, run the following steps:
        if !known_object && serialization_options.max_object_depth != Some(0) {
            // 1. Let serialized be the result of serialize as a mapping with EnumerableOwnPropertyNames(value,
            //    key+value), serialization options, ownership type, serialization internal map, realm, and session.
            let entries = MarkedVec::new(vm);
            if let Ok(properties) = object.enumerable_own_property_names(vm, PropertyKind::KeyAndValue) {
                for property in properties.values().iter() {
                    let entry = property.as_object();
                    let key = entry.get(vm, &PropertyKey::from_number(0));
                    let entry_value = entry.get(vm, &PropertyKey::from_number(1));
                    let (Ok(key), Ok(entry_value)) = (key, entry_value) else {
                        continue;
                    };
                    entries.push(key);
                    entries.push(entry_value);
                }
            }

            // 6. If serialized is not null, set field value of remote value to serialized.
            let serialized = self.serialize_as_a_mapping(&entries, serialization_options, ownership_type);
            remote_value.set("value", serialized);
        }

        // 7. Return remote value
        Json::Object(remote_value)
    }

    /// The steps of serialize as a remote value for a platform object that implements Node, given the remote value
    /// that matches the script.NodeRemoteValue production with the handle property,
    /// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
    fn serialize_a_node(
        &mut self,
        mut remote_value: JsonObject,
        node: DomNode,
        object: Gc<Object>,
        known_object: bool,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        // 1. Let shared id be get shared id for a node with value and session.
        let shared_id = string_given_by_cpp(|context, steps| {
            // SAFETY: The node is live, and the context outlives the call.
            unsafe { web_bidi_get_shared_id_for_a_node(node.as_ptr(), context, steps) };
        });

        // 2. Let remote value be a map matching the script.NodeRemoteValue production in the local end definition,
        //    with the sharedId property set to shared id if it's not null, or omitted otherwise, and the handle
        //    property set to handle id if it's not null, or omitted otherwise.
        if let Some(shared_id) = shared_id {
            remote_value.set("sharedId", Json::String(shared_id));
        }

        // 3. Set internal ids if needed with serialization internal map, remote value and value.
        self.set_internal_ids_if_needed(&mut remote_value, object);

        // 4. Let serialized be null.
        // 5. If known object is false, run the following steps:
        if !known_object {
            // 1. Let serialized be a map.
            // NB: LibWeb gives the members of serialized that are not remote values, in their order.
            let mut kind = 0;
            let Json::Object(properties) = Json::lent_by_cpp(|context, steps| {
                // SAFETY: The node is live, and the context outlives the call.
                kind = unsafe { web_bidi_node_properties(node.as_ptr(), context, steps) };
            }) else {
                unreachable!("the properties of a node are an object");
            };
            let is_shadow_root = kind & 1 != 0;
            let is_closed = kind & 2 != 0;

            let mut serialized = JsonObject::default();
            for (key, value) in properties.0 {
                let is_child_node_count = key == b"childNodeCount";
                let is_attributes = key == b"attributes";
                serialized.0.push((key, value));

                // 8. If serialization options["maxDomDepth"] is equal to 0, or if value implements ShadowRoot and
                //    serialization options["includeShadowTree"] is "none", or if serialization
                //    options["includeShadowTree"] is "open" and value's mode is "closed", let children be null.
                if is_child_node_count {
                    let children_are_null = serialization_options.max_dom_depth == Some(0)
                        || (is_shadow_root && serialization_options.include_shadow_tree == IncludeShadowTree::None)
                        || (is_shadow_root
                            && serialization_options.include_shadow_tree == IncludeShadowTree::Open
                            && is_closed);

                    // Otherwise, let children be an empty list and, for each node child in the children of value:
                    if !children_are_null {
                        let children = self.serialize_children(node, serialization_options, ownership_type);

                        // 9. If children is not null, set serialized["children"] to children.
                        serialized.set("children", Json::Array(children));
                    }
                }

                // 10. If value implements Element:
                //     4. Let shadow root be value's shadow root.
                //     5. If shadow root is null, let serialized shadow be null. Otherwise run the following substeps:
                if is_attributes {
                    // SAFETY: The node is a live element.
                    let shadow_root = unsafe { DomNode::from_ptr(web_bidi_shadow_root_of(node.as_ptr())) };
                    let serialized_shadow = shadow_root.map_or(Json::Null, |shadow_root| {
                        // 1. Let serialized shadow be the result of serialize as a remote value with shadow root,
                        //    serialization options, ownership type, serialization internal map, realm, and session.
                        let shadow_root_value = Root::new(
                            self.vm,
                            Value::from_object(wrap_node_in_realm(self.realm, shadow_root.cell())),
                        );
                        self.serialize_as_a_remote_value(
                            shadow_root_value.value(),
                            serialization_options,
                            ownership_type,
                        )
                    });

                    // 6. Set serialized["shadowRoot"] to serialized shadow.
                    serialized.set("shadowRoot", serialized_shadow);
                }
            }

            // 6. If serialized is not null, set field value of remote value to serialized.
            remote_value.set("value", Json::Object(serialized));
        }

        Json::Object(remote_value)
    }

    /// The children of step 8 of serializing a node, https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
    fn serialize_children(
        &mut self,
        node: DomNode,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Vec<Json> {
        let mut children = Vec::new();
        // SAFETY: The node is live, and this runs on the main thread.
        let mut child = unsafe { dom_bindings::tree_link(node.cell(), TreeLink::FirstChild) }.map(node_of);
        while let Some(current) = child {
            // 1. Let child serialization options be a clone of serialization options.
            let mut child_serialization_options = serialization_options;

            // 2. If child serialization options["maxDomDepth"] is not null, set child serialization
            //    options["maxDomDepth"] to child serialization options["maxDomDepth"] - 1.
            if let Some(max_dom_depth) = child_serialization_options.max_dom_depth {
                child_serialization_options.max_dom_depth = Some(max_dom_depth - 1);
            }

            // 3. Let serialized be the result of serialize as a remote value with child, child serialization options,
            //    ownership type, serialization internal map, realm, and session.
            // 4. Append serialized to children.
            let child_value = Root::new(
                self.vm,
                Value::from_object(wrap_node_in_realm(self.realm, current.cell())),
            );
            children.push(self.serialize_as_a_remote_value(
                child_value.value(),
                child_serialization_options,
                ownership_type,
            ));

            // SAFETY: The node is live, and this runs on the main thread.
            child = unsafe { dom_bindings::tree_link(current.cell(), TreeLink::NextSibling) }.map(node_of);
        }
        children
    }

    /// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
    /// NB: The serialization internal map is internal to the serialization, which takes a value and returns its remote
    ///     value.
    fn serialize(
        vm: &Vm,
        settings: &CppEnvironmentSettingsObject,
        value: Value,
        serialization_options: SerializationOptions,
        ownership_type: ResultOwnership,
    ) -> Json {
        let mut serializer = Serializer::new(vm, settings);
        let mut remote_value = serializer.serialize_as_a_remote_value(value, serialization_options, ownership_type);
        serializer.assign_internal_ids(&mut remote_value);
        remote_value
    }
}

fn for_each_child_remote_value(remote_value: &mut JsonObject, callback: &mut dyn FnMut(&mut Json)) {
    let Some(r#type) = remote_value.get_string("type").map(<[u8]>::to_vec) else {
        return;
    };

    match r#type.as_slice() {
        b"array" | b"set" | b"nodelist" | b"htmlcollection" => {
            if let Some(Json::Array(list)) = remote_value.get_mut("value") {
                list.iter_mut().for_each(callback);
            }
        }
        b"map" | b"object" => {
            if let Some(Json::Array(mapping)) = remote_value.get_mut("value") {
                for entry in mapping {
                    let Json::Array(entry) = entry else {
                        continue;
                    };
                    for key_or_value in entry {
                        if matches!(key_or_value, Json::Object(_)) {
                            callback(key_or_value);
                        }
                    }
                }
            }
        }
        b"node" => {
            if let Some(Json::Object(properties)) = remote_value.get_mut("value") {
                if let Some(Json::Array(children)) = properties.get_mut("children") {
                    children.iter_mut().for_each(&mut *callback);
                }
                if let Some(shadow_root @ Json::Object(_)) = properties.get_mut("shadowRoot") {
                    callback(shadow_root);
                }
            }
        }
        _ => {}
    }
}

fn stack_frame(function_name: Utf16View<'_>, url: Utf16View<'_>, line: u32, column: u32) -> Json {
    // script.StackFrame = {
    //   columnNumber: js-uint,
    //   functionName: text,
    //   lineNumber: js-uint,
    //   url: text,
    // }
    // NB: The line and column numbers of a stack frame are zero-based, while those the engine keeps are one-based.
    let mut frame_info = JsonObject::default();
    frame_info.set("columnNumber", Json::Integer(i64::from(column.saturating_sub(1))));
    frame_info.set("functionName", Json::String(function_name.to_wtf8()));
    frame_info.set("lineNumber", Json::Integer(i64::from(line.saturating_sub(1))));
    frame_info.set("url", Json::String(url.to_wtf8()));
    Json::Object(frame_info)
}

/// https://w3c.github.io/webdriver-bidi/#construct-a-stack-trace
fn construct_a_stack_trace(stack: &ErrorData) -> Json {
    // 1. Let call frames be a new list.
    let mut call_frames = Vec::new();

    // 2. For each stack frame frame in stack, starting from the most recently executed frame, run the following steps:
    for frame in stack.traceback() {
        // 1. Let url be the result of running the URL serializer, given the URL of frame's script url.
        // 2. Let frame info be a new map matching the script.StackFrame production, with the url field set to url, the
        //    functionName field set to frame's function, the lineNumber field set to frame's line number and the
        //    columnNumber field set to frame's column number.
        let (filename, line, column) = frame.source_position();

        // NB: A frame of native code has no script.
        if filename.is_empty() {
            continue;
        }

        // 3. Append frame info to call frames.
        call_frames.push(stack_frame(
            Utf16View::of_string(&frame.function_name),
            filename,
            line,
            column,
        ));
    }

    // 4. Let stack trace be a new map matching the script.StackTrace production, with the callFrames property set to
    //    call frames.
    let mut stack_trace = JsonObject::default();
    stack_trace.set("callFrames", Json::Array(call_frames));

    // 5. Return stack trace.
    Json::Object(stack_trace)
}

/// https://w3c.github.io/webdriver-bidi/#stack-trace-for-an-exception
fn stack_trace_for_an_exception(exception: Value) -> Json {
    // 1. If exception is a value that has been thrown as an exception, let record be the Completion Record created to
    //    throw exception. Otherwise let record be exception.
    // 2. Let stack be the list of stack frames corresponding to execution at the point record was created.
    // NB: An error keeps the stack it was created on.
    let error_data = exception.is_object().then(|| exception.as_object()).and_then(|object| {
        // NB: The error data lives as long as the object, which the exception keeps alive.
        object.error_data().map(construct_a_stack_trace)
    });

    // 3. Return construct a stack trace given stack.
    error_data.unwrap_or_else(|| {
        let mut stack_trace = JsonObject::default();
        stack_trace.set("callFrames", Json::Array(Vec::new()));
        Json::Object(stack_trace)
    })
}

/// https://w3c.github.io/webdriver-bidi/#current-stack-trace
pub(crate) fn current_stack_trace(vm: &Vm) -> Json {
    // The current stack trace is the result of construct a stack trace given a list of stack frames representing the
    // callstack of the running execution context.
    construct_a_stack_trace(&ErrorData::with_whole_stack(vm))
}

/// https://w3c.github.io/webdriver-bidi/#get-exception-details
/// NB: The implementation-defined textual description of an exception that get the exception details gives.
fn textual_description_of_an_exception(vm: &Vm, exception: Value) -> Vec<u8> {
    if exception.is_object() && exception.as_object().has_error_data() {
        let object = exception.as_object();
        let name = object.get_without_side_effects(vm, &vm.names.name);
        let message = object.get_without_side_effects(vm, &vm.names.message);
        let mut text = if name.is_string() {
            wtf8_of_string_value(name)
        } else {
            b"Error".to_vec()
        };
        let message = if message.is_string() {
            wtf8_of_string_value(message)
        } else {
            Vec::new()
        };
        if !message.is_empty() {
            text.extend_from_slice(b": ");
            text.extend_from_slice(&message);
        }
        return text;
    }
    Utf16View::of_string(&exception.to_utf16_string_without_side_effects()).to_wtf8()
}

/// https://w3c.github.io/webdriver-bidi/#get-exception-details
fn get_exception_details(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    exception: Value,
    ownership_type: ResultOwnership,
) -> Json {
    // 1. Assert: record.[[Type]] is throw.

    // 2. Let text be an implementation-defined textual description of the error represented by record.
    let text = textual_description_of_an_exception(vm, exception);

    // 3. Let serialization options be a map matching the script.SerializationOptions production with the fields set to
    //    their default values.
    let serialization_options = SerializationOptions::default();

    // 4. Let exception be the result of serialize as a remote value with record.[[Value]], serialization options,
    //    ownership type, a new map as serialization internal map, realm and session.
    let serialized_exception = Serializer::serialize(vm, settings, exception, serialization_options, ownership_type);

    // 5. Let stack trace be the stack trace for an exception given record.
    let stack_trace = stack_trace_for_an_exception(exception);

    // 6. If stack trace has size of 1 or greater, let line number be value of the lineNumber field in stack trace[0],
    //    and let column number be the value of the columnNumber field stack trace[0]. Otherwise let line number and
    //    column number be 0.
    let mut line_number = Json::Integer(0);
    let mut column_number = Json::Integer(0);
    if let Json::Object(stack_trace) = &stack_trace
        && let Some(Json::Array(call_frames)) = stack_trace.get("callFrames")
        && let Some(Json::Object(first_frame)) = call_frames.first()
    {
        if let Some(Json::Integer(line)) = first_frame.get("lineNumber") {
            line_number = Json::Integer(*line);
        }
        if let Some(Json::Integer(column)) = first_frame.get("columnNumber") {
            column_number = Json::Integer(*column);
        }
    }

    // 7. Let exception details be a map matching the script.ExceptionDetails production, with the text field set to
    //    text, the exception field set to exception, the lineNumber field set to line number, the columnNumber field
    //    set to column number, and the stackTrace field set to stack trace.
    let mut exception_details = JsonObject::default();
    exception_details.set("columnNumber", column_number);
    exception_details.set("exception", serialized_exception);
    exception_details.set("lineNumber", line_number);
    exception_details.set("stackTrace", stack_trace);
    exception_details.set("text", Json::String(text));

    // 8. Return exception details.
    Json::Object(exception_details)
}

fn evaluation_result_exception(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    exception: Value,
    result_ownership: ResultOwnership,
) -> Json {
    // 1. Let exception details be the result of get exception details given realm, evaluation status, result ownership
    //    and session.
    // 2. Return a new map matching the script.EvaluationResultException production, with the realm field set to realm
    //    id, and the exceptionDetails field set to exception details.
    let mut result = JsonObject::default();
    result.set("type", Json::string("exception"));
    result.set(
        "exceptionDetails",
        get_exception_details(vm, settings, exception, result_ownership),
    );
    result.set("realm", Json::String(realm_id(settings)));
    Json::Object(result)
}

fn evaluation_result_success(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    value: Value,
    serialization_options: SerializationOptions,
    result_ownership: ResultOwnership,
) -> Json {
    // 1. Let result be the result of serialize as a remote value with evaluation status.[[Value]], serialization
    //    options, result ownership, a new map as serialization internal map, realm and session.
    let result = Serializer::serialize(vm, settings, value, serialization_options, result_ownership);

    // 2. Return a new map matching the script.EvaluationResultSuccess production, with the realm field set to realm
    //    id, and the result field set to result.
    let mut body = JsonObject::default();
    body.set("type", Json::string("success"));
    body.set("result", result);
    body.set("realm", Json::String(realm_id(settings)));
    Json::Object(body)
}

/// Runs the completion steps of a command with the result of the steps, which append it to a builder or fail.
fn complete_command(on_complete: *mut c_void, mut steps: impl FnMut(&JsonBuilder, &ErrorSlot) -> bool) {
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The caller keeps the completion steps alive, and the context outlives the call.
    unsafe { web_bidi_complete_command(on_complete, context, steps) };
}

/// The state of an evaluation that awaits a promise, which its reactions share.
#[derive(Trace)]
struct PendingEvaluation {
    promise: WebIdlPromise,
    settings: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    serialization_options: SerializationOptions,
    #[gc(untraced)]
    result_ownership: ResultOwnership,
    #[gc(untraced)]
    id: Cell<u64>,
}

static PENDING_EVALUATION_CLASS: EmbedderClass<PendingEvaluation> =
    EmbedderClass::new("WebDriverBiDiPendingEvaluation");

impl EmbedderValue for PendingEvaluation {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_EVALUATION_CLASS;
}

/// Completes the evaluation with the value that its promise settled with, which is the reason it was rejected with
/// where `rejected`.
fn complete_pending_evaluation(vm: &Vm, state: Gc<EmbedderCell<PendingEvaluation>>, value: Value, rejected: bool) {
    let value = Root::new(vm, value);
    let mut steps = |builder: &JsonBuilder, _: &ErrorSlot| {
        with_temporary_execution_context_and_callbacks(state.settings.realm(), || {
            let result = if rejected {
                evaluation_result_exception(vm, &state.settings, value.value(), state.result_ownership)
            } else {
                evaluation_result_success(
                    vm,
                    &state.settings,
                    value.value(),
                    state.serialization_options,
                    state.result_ownership,
                )
            };
            result.append_to(builder);
        });
        true
    };
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The context outlives the call.
    unsafe { web_bidi_complete_pending_evaluation(state.id.get(), context, steps) };
}

/// NB: The steps of evaluate and callFunction once their evaluation status is known: they await a promise if asked to,
///     and complete with the evaluation result.
fn complete_evaluation(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    evaluation_status: ThrowCompletionOr<Value>,
    await_promise: bool,
    serialization_options: SerializationOptions,
    result_ownership: ResultOwnership,
    on_complete: *mut c_void,
) {
    let realm = settings.realm();
    let (value, is_throw) = match evaluation_status {
        Ok(value) => (value, false),
        Err(throw) => (throw.value(), true),
    };
    let value = Root::new(vm, value);

    // If evaluation status.[[Type]] is normal, await promise is true, and IsPromise(evaluation status.[[Value]]):
    if !is_throw
        && await_promise
        && value.value().is_object()
        && value.value().as_object().downcast::<Promise>().is_some()
    {
        // Set evaluation status to Await(evaluation status.[[Value]]).
        with_temporary_execution_context_and_callbacks(realm, || {
            let promise = create_resolved_promise(vm, realm, value.value());

            // NB: The session keeps an awaited promise and its evaluation alive until it settles or its environment is
            //     destroyed.
            let state = PENDING_EVALUATION_CLASS.allocate(vm, |_| PendingEvaluation {
                promise,
                settings: settings.clone(),
                serialization_options,
                result_ownership,
                id: Cell::new(0),
            });
            // SAFETY: The settings object, the completion steps and the state are live.
            let id = unsafe { web_bidi_add_pending_evaluation(settings.as_ptr(), on_complete, state.as_ptr().cast()) };
            state.id.set(id);

            react_to_promise(
                vm,
                promise,
                state,
                Some(|cx, state, value| {
                    complete_pending_evaluation(cx.vm(), state, value, false);
                    Ok(Value::UNDEFINED)
                }),
                Some(|cx, state, reason| {
                    complete_pending_evaluation(cx.vm(), state, reason, true);
                    Ok(Value::UNDEFINED)
                }),
            );
        });
        return;
    }

    with_temporary_execution_context(realm, || {
        complete_command(on_complete, |builder, _| {
            // If evaluation status.[[Type]] is throw:
            let result = if is_throw {
                evaluation_result_exception(vm, settings, value.value(), result_ownership)
            }
            // Assert: evaluation status.[[Type]] is normal.
            else {
                evaluation_result_success(vm, settings, value.value(), serialization_options, result_ownership)
            };
            result.append_to(builder);
            true
        });
    });
}

fn classic_script(script: &LentCppCell<cpp_class::Cell>) -> NonNull<c_void> {
    NonNull::from(script).cast()
}

/// Steps 14 to 20 of script.evaluate, given the script of the expression, which runs it and completes with the
/// evaluation result, https://w3c.github.io/webdriver-bidi/#command-script-evaluate
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_evaluate(
    on_complete: &LentCppCell<cpp_class::Cell>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    script: &LentCppCell<cpp_class::Cell>,
    await_promise: bool,
    serialization_options: &FfiSerializationOptions,
    result_ownership: ResultOwnership,
) {
    let vm = settings.vm();
    let settings = CppEnvironmentSettingsObject::from_lent(settings);

    // 13. Prepare to run script with environment settings.
    // 14. Set evaluation status to ScriptEvaluation(script's record).
    // 16. Clean up after running script with environment settings.
    // NB: Running the script prepares to run it and cleans up after running it.
    let evaluation_status = run_a_classic_script(vm, classic_script(script), true, None);

    // 15. If evaluation status.[[Type]] is normal, await promise is true, and IsPromise(evaluation status.[[Value]]):
    //     1. Set evaluation status to Await(evaluation status.[[Value]]).
    // 17. If evaluation status.[[Type]] is throw:
    //     1. Let exception details be the result of get exception details with realm, evaluation status, result
    //        ownership and session.
    //     2. Return a new map matching the script.EvaluationResultException production, with the realm field set to
    //        realm id, and the exceptionDetails field set to exception details.
    // 18. Assert: evaluation status.[[Type]] is normal.
    // 19. Let result be the result of serialize as a remote value with evaluation status.[[Value]], serialization
    //     options, result ownership, a new map as serialization internal map, realm and session.
    // 20. Return a new map matching the script.EvaluationResultSuccess production, with the with the realm field set
    //     to realm id, and the result field set to result.
    complete_evaluation(
        vm,
        &settings,
        evaluation_status,
        await_promise,
        serialization_options.into(),
        result_ownership,
        NonNull::from(on_complete).as_ptr().cast(),
    );
}

/// The arguments and the this object of script.callFunction, which deserializing its parameters made.
#[derive(Trace)]
struct CallFunctionArguments {
    this_object: Value,
    arguments: Box<[Value]>,
}

static CALL_FUNCTION_ARGUMENTS_CLASS: EmbedderClass<CallFunctionArguments> =
    EmbedderClass::new("WebDriverBiDiCallFunctionArguments");

impl EmbedderValue for CallFunctionArguments {
    const CLASS: &'static EmbedderClass<Self> = &CALL_FUNCTION_ARGUMENTS_CLASS;
}

/// Steps 4 to 9 of script.callFunction, given the command parameters that C++ lends, which return the cell that keeps
/// the deserialized arguments and the this object, or null and the error in the slot,
/// https://w3c.github.io/webdriver-bidi/#command-script-callFunction
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_deserialize_call_function_arguments(
    error: &ErrorSlot,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    nodes: Span<'_, JsonNode<'_>>,
) -> *mut c_void {
    let vm = settings.vm();
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    let Json::Object(params) = Json::of_nodes(&mut nodes.as_slice().iter()) else {
        unreachable!("the command parameters are an object");
    };
    let deserializer = Deserializer::new(vm, &settings, error);

    with_temporary_execution_context(deserializer.realm, || {
        // 4. Let command arguments be the value of the arguments field of command parameters.
        // 5. Let deserialized arguments be an empty list.
        let deserialized_arguments = MarkedVec::new(vm);

        // 6. If command arguments is not null, set deserialized arguments to the result of trying to deserialize
        //    arguments given realm, command arguments and session.
        // https://w3c.github.io/webdriver-bidi/#deserialize-arguments
        if let Some(Json::Array(command_arguments)) = params.get("arguments") {
            for serialized_argument in command_arguments {
                let Ok(argument) = deserializer.deserialize_local_value(serialized_argument) else {
                    return core::ptr::null_mut();
                };
                deserialized_arguments.push(argument);
            }
        }

        // 7. Let this parameter be the value of the this field of command parameters.
        // 8. Let this object be null.
        // 9. If this parameter is not null, set this object to the result of trying to deserialize local value given
        //    this parameter, realm and session.
        let this_object = match params.get("this") {
            Some(this_parameter) => match deserializer.deserialize_local_value(this_parameter) {
                Ok(this_object) => this_object,
                Err(Failed) => return core::ptr::null_mut(),
            },
            None => Value::NULL,
        };

        CALL_FUNCTION_ARGUMENTS_CLASS
            .allocate(vm, |_| CallFunctionArguments {
                this_object,
                arguments: deserialized_arguments.to_vec().into_boxed_slice(),
            })
            .as_ptr()
            .cast()
    })
}

/// Steps 16 to 28 of script.callFunction, given the script of the function declaration and the cell of the
/// arguments, which run the function and complete with the evaluation result,
/// https://w3c.github.io/webdriver-bidi/#command-script-callFunction
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn web_bidi_call_function(
    on_complete: &LentCppCell<cpp_class::Cell>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    script: &LentCppCell<cpp_class::Cell>,
    arguments: &LentCppCell<cpp_class::Cell>,
    await_promise: bool,
    serialization_options: &FfiSerializationOptions,
    result_ownership: ResultOwnership,
    user_activation: bool,
) {
    let vm = settings.vm();
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    let realm = settings.realm();
    let on_complete = NonNull::from(on_complete).as_ptr().cast();
    // SAFETY: C++ passes the cell that web_bidi_deserialize_call_function_arguments() returned.
    let arguments: Gc<EmbedderCell<CallFunctionArguments>> =
        unsafe { Gc::from_non_null(NonNull::from(arguments).cast()) };
    let serialization_options = SerializationOptions::from(serialization_options);

    with_temporary_execution_context(realm, || {
        // 16. Let function body evaluation status be the result of evaluate function body with function declaration,
        //     environment settings, base URL, and options.
        // https://w3c.github.io/webdriver-bidi/#evaluate-function-body
        // NB: Running the script prepares to run it and cleans up after running it.
        let function_body_evaluation_status = run_a_classic_script(vm, classic_script(script), true, None);

        // 17. If function body evaluation status.[[Type]] is throw:
        let function_object = match function_body_evaluation_status {
            Ok(function_object) => function_object,
            Err(throw) => {
                // 1. Let exception details be the result of get exception details given realm, function body
                //    evaluation status, result ownership and session.
                // 2. Return a new map matching the script.EvaluationResultException production, with the
                //    exceptionDetails field set to exception details.
                let exception = Root::new(vm, throw.value());
                complete_command(on_complete, |builder, _| {
                    evaluation_result_exception(vm, &settings, exception.value(), result_ownership).append_to(builder);
                    true
                });
                return;
            }
        };

        // 18. Let function object be function body evaluation status.[[Value]].
        let function_object = Root::new(vm, function_object);

        // 19. If IsCallable(function object) is false:
        if !function_object.value().is_function() {
            // 1. Return an error with error code invalid argument
            complete_command(on_complete, |_, error| {
                let message = "Function declaration is not a function";
                // SAFETY: The slot is live for the call.
                unsafe { web_webdriver_set_error(error, ErrorCode::InvalidArgument, Span::new(message.as_bytes())) };
                false
            });
            return;
        }

        // 20. If command parameters["userActivation"] is true, run activation notification steps.
        if user_activation {
            // SAFETY: The settings object is live.
            unsafe { web_bidi_run_activation_notification_steps(settings.as_ptr()) };
        }

        // 21. Prepare to run script with environment settings.
        prepare_to_run_script(vm, &settings);

        // 22. Set evaluation status to Call(function object, this object, deserialized arguments).
        let evaluation_status = call(vm, function_object.value(), arguments.this_object, &arguments.arguments);

        // 23. If evaluation status.[[Type]] is normal, and await promise is true, and IsPromise(evaluation
        //     status.[[Value]]):
        //     1. Set evaluation status to Await(evaluation status.[[Value]]).
        // 24. Clean up after running script with environment settings.
        clean_up_after_running_script(vm, &settings);

        // 25. If evaluation status.[[Type]] is throw:
        //     1. Let exception details be the result of get exception details given realm, evaluation status, result
        //        ownership and session.
        //     2. Return a new map matching the script.EvaluationResultException production, with the exceptionDetails
        //        field set to exception details.
        // 26. Assert: evaluation status.[[Type]] is normal.
        // 27. Let result be the result of serialize as a remote value with evaluation status.[[Value]], serialization
        //     options, result ownership, a new map as serialization internal map, realm and session.
        // 28. Return a new map matching the script.EvaluationResultSuccess production, with the realm field set to
        //     realm id, and the result field set to result.
        complete_evaluation(
            vm,
            &settings,
            evaluation_status,
            await_promise,
            serialization_options,
            result_ownership,
            on_complete,
        );
    });
}

/// Steps 4 to 18 of running the WebDriver BiDi preload scripts for one preload script, given the script of its
/// function declaration and its arguments, which C++ lends,
/// https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_run_preload_script(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    script: &LentCppCell<cpp_class::Cell>,
    arguments: Span<'_, JsonNode<'_>>,
) {
    let vm = settings.vm();
    let environment_settings = CppEnvironmentSettingsObject::from_lent(settings);
    let realm = environment_settings.realm();
    let arguments = Json::of_nodes(&mut arguments.as_slice().iter());

    // 4. Let exception reporting global be be environment settings' realm execution context's Realm component's global
    //    object.
    let exception_reporting_global = environment_settings.global_object();
    let report = |exception: Value| {
        report_an_exception(vm, exception_reporting_global, exception, None, OmitError::No, None);
    };

    with_temporary_execution_context(realm, || {
        // 5. Let arguments be preload script's arguments.
        // 6. Let deserialized arguments be an empty list.
        let deserialized_arguments = MarkedVec::new(vm);

        // 7. For each argument in arguments:
        if let Json::Array(arguments) = &arguments {
            for argument in arguments {
                // 1. Let channel be create a channel with session, realm and argument.
                // 2. Append channel to deserialized arguments.
                if let Json::Object(argument) = argument {
                    deserialized_arguments.push(create_a_channel(vm, realm, argument));
                }
            }
        }

        // 8. Let base URL be the API base URL of environment settings.
        // 9. Let options be the default script fetch options.
        // 10. Let function declaration be preload script's function declaration.
        // 11. Let function body evaluation status be the result of evaluate function body with function declaration,
        //     environment settings, base URL, and options.
        let function_body_evaluation_status = run_a_classic_script(vm, classic_script(script), true, None);

        // 12. If function body evaluation status is an abrupt completion, then report an exception given by function
        //     body evaluation status.[[Value]] for exception reporting global.
        let function_object = match function_body_evaluation_status {
            Ok(function_object) => function_object,
            Err(throw) => {
                report(throw.value());
                return;
            }
        };

        // 13. Let function object be function body evaluation status.[[Value]].
        let function_object = Root::new(vm, function_object);

        // 14. If IsCallable(function object) is false:
        if !function_object.value().is_function() {
            // 1. Let error be a new TypeError object in realm.
            let error = ErrorKind::TypeError.create(
                vm,
                realm,
                ak::Utf16String::from_utf8("Preload script is not a function"),
            );

            // 2. Report an exception error for exception reporting global.
            report(Value::from_object(error));
            return;
        }

        // 15. Prepare to run script with environment settings.
        prepare_to_run_script(vm, &environment_settings);

        // 16. Set evaluation status to Call(function object, null, deserialized arguments).
        let evaluation_status = call(
            vm,
            function_object.value(),
            Value::NULL,
            &deserialized_arguments.values(),
        );

        // 17. Clean up after running script with environment settings.
        clean_up_after_running_script(vm, &environment_settings);

        // 18. If evaluation status is an abrupt completion, then report an exception given by evaluation
        //     status.[[Value]] for exception reporting global.
        if let Err(throw) = evaluation_status {
            report(throw.value());
        }
    });
}

/// The properties of a channel, which its function keeps.
#[derive(Trace)]
struct ChannelProperties {
    #[gc(untraced)]
    channel: Vec<u8>,
    #[gc(untraced)]
    serialization_options: SerializationOptions,
    #[gc(untraced)]
    ownership_type: ResultOwnership,
}

/// https://w3c.github.io/webdriver-bidi/#create-a-channel
fn create_a_channel(vm: &Vm, realm: Gc<Realm>, protocol_value: &JsonObject) -> Value {
    // 1. Let channel properties be protocol value["value"].
    let channel_properties = protocol_value.get_object("value");

    // NB: These are the parts of the channel properties that emitting a script message reads.
    let channel = channel_properties
        .and_then(|properties| properties.get_string("channel"))
        .map(<[u8]>::to_vec)
        .unwrap_or_default();

    // If channel properties contains "serializationOptions", let serialization options be the value of the
    // serializationOptions field of channel properties. Otherwise let serialization options be a map matching the
    // script.SerializationOptions production with the fields set to their default values.
    let serialization_options = channel_properties
        .and_then(|properties| properties.get("serializationOptions"))
        .and_then(|options| parse_serialization_options(options).ok())
        .unwrap_or_default();

    // Let if channel properties contains "ownership", let ownership type be channel properties["ownership"].
    // Otherwise let ownership type be "none".
    let ownership_type = channel_properties
        .and_then(|properties| properties.get("ownership"))
        .and_then(|ownership| parse_result_ownership(ownership).ok())
        .unwrap_or(ResultOwnership::None);

    // 2. Let steps be the following steps given the argument message:
    // 3. Return CreateBuiltinFunction(steps, 1, "", « », realm).
    let function = NativeFunction::create(
        vm,
        ChannelProperties {
            channel,
            serialization_options,
            ownership_type,
        },
        |vm, channel_properties| {
            let message = Root::new(vm, vm.argument(0));

            // 1. Let current realm be the current Realm Record.
            // 2. Emit a script message with session, current realm, channel properties and message.
            // https://w3c.github.io/webdriver-bidi/#emit-a-script-message
            let mut steps = |builder: &JsonBuilder, _: &ErrorSlot| {
                // 3. Let data be the result of serialize as a remote value given message, serialization options,
                //    ownership type, a new map as serialization internal map and realm.
                let current_settings = current_settings_object(vm);
                Serializer::serialize(
                    vm,
                    &current_settings,
                    message.value(),
                    channel_properties.serialization_options,
                    channel_properties.ownership_type,
                )
                .append_to(builder);
                true
            };
            let (context, steps) = json_clone_steps(&mut steps);
            // SAFETY: The function keeps the channel alive, and the context outlives the call.
            unsafe { web_bidi_emit_script_message(Span::new(&channel_properties.channel), context, steps) };
            Ok(Value::UNDEFINED)
        },
        1,
        &PropertyKey::from_utf8(""),
        Some(realm),
        None,
        None,
    );
    Value::from_object(function)
}

/// An algorithm that failed, whose error is in the error slot.
struct Failed;

/// The deserialization of local values into a realm, https://w3c.github.io/webdriver-bidi/#deserialize-local-value
struct Deserializer<'a> {
    vm: &'a Vm,
    settings: &'a CppEnvironmentSettingsObject,
    realm: Gc<Realm>,
    error: &'a ErrorSlot,
}

impl<'a> Deserializer<'a> {
    fn new(vm: &'a Vm, settings: &'a CppEnvironmentSettingsObject, error: &'a ErrorSlot) -> Self {
        Self {
            vm,
            settings,
            realm: settings.realm(),
            error,
        }
    }

    fn fail(&self, code: ErrorCode, message: &str) -> Failed {
        // SAFETY: The slot is live for the call.
        unsafe { web_webdriver_set_error(self.error, code, Span::new(message.as_bytes())) };
        Failed
    }

    fn invalid_argument(&self, message: &str) -> Failed {
        self.fail(ErrorCode::InvalidArgument, message)
    }

    fn string(&self, string: &[u8]) -> Value {
        Value::from_string(PrimitiveString::create(
            self.vm,
            utf16_string_of_utf8(Span::new(string)),
        ))
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-primitive-protocol-value
    fn deserialize_primitive_protocol_value(
        &self,
        primitive_protocol_value: &JsonObject,
    ) -> Option<Result<Value, Failed>> {
        // 1. Let type be the value of the type field of primitive protocol value.
        let r#type = primitive_protocol_value.get_string("type")?;

        // 2. Let value be undefined.
        // 3. If primitive protocol value has field value:
        //     1. Let value be the value of the value field of primitive protocol value.
        let value = primitive_protocol_value.get("value");

        // 4. In the following list of conditions and associated steps, run the first set of steps for which the
        //    associated condition is true:
        Some(match r#type {
            // -> type is the string "undefined"
            //    Return success with data undefined.
            b"undefined" => Ok(Value::UNDEFINED),

            // -> type is the string "null"
            //    Return success with data null.
            b"null" => Ok(Value::NULL),

            // -> type is the string "string"
            //    Return success with data value.
            b"string" => match value {
                Some(Json::String(string)) => Ok(self.string(string)),
                _ => Err(self.invalid_argument("A string value must have a string value")),
            },

            // -> type is the string "number"
            b"number" => match value {
                None => Err(self.invalid_argument("A number value must have a value")),

                // 1. If Type(value) is Number, return success with data value.
                Some(value @ (Json::Integer(_) | Json::Number(_))) => {
                    Ok(Value::from_f64(value.as_number().expect("the value is a number")))
                }

                // 2. Assert: Type(value) is String.
                // 3. If value is the string "NaN", return success with data NaN.
                Some(Json::String(string)) if string == b"NaN" => Ok(Value::from_f64(f64::NAN)),

                // 4. Let number_result be StringToNumber(value).
                // 5. If number_result is NaN, return error with error code invalid argument
                // 6. Return success with data number_result.
                // NB: The special numbers other than NaN are the strings StringToNumber gives a number for that JSON
                //     has no representation of.
                Some(Json::String(string)) if string == b"-0" => Ok(Value::from_f64(-0.0)),
                Some(Json::String(string)) if string == b"Infinity" => Ok(Value::from_f64(f64::INFINITY)),
                Some(Json::String(string)) if string == b"-Infinity" => Ok(Value::from_f64(f64::NEG_INFINITY)),
                Some(_) => Err(self.invalid_argument("A number value must be a number or a special number")),
            },

            // -> type is the string "boolean"
            //    Return success with data value.
            b"boolean" => match value {
                Some(Json::Boolean(boolean)) => Ok(Value::from_bool(*boolean)),
                _ => Err(self.invalid_argument("A boolean value must have a boolean value")),
            },

            // -> type is the string "bigint"
            b"bigint" => {
                // 1. Let bigint_result be StringToBigInt(value).
                // 2. If bigint_result is undefined, return error with error code invalid argument
                // 3. Return success with data bigint_result.
                let Some(Json::String(string)) = value else {
                    return Some(Err(self.invalid_argument("A bigint value must have a string value")));
                };
                let string = utf16_string_of_utf8(Span::new(string));
                let code_units = string.to_utf16();
                match string_to_bigint(&code_units) {
                    Some(bigint) => Ok(Value::from_bigint(BigInt::create(self.vm, bigint))),
                    None => Err(self.invalid_argument("A bigint value must be a valid BigInt")),
                }
            }

            _ => return None,
        })
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
    fn deserialize_shared_reference(&self, shared_id: &[u8]) -> Result<Value, Failed> {
        // SAFETY: The slot and the settings object are live, and LibWeb returns null or a live node.
        let node = unsafe {
            DomNode::from_ptr(web_bidi_deserialize_shared_reference(
                self.error,
                self.settings.as_ptr(),
                Span::new(shared_id),
            ))
        }
        .ok_or(Failed)?;
        Ok(Value::from_object(wrap_node_in_realm(self.realm, node.cell())))
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-remote-object-reference
    fn deserialize_remote_object_reference(&self, handle_id: &[u8]) -> Result<Value, Failed> {
        // 1. Let handle id be the value of the handle field of remote object reference.
        // 2. Let handle map be realm's handle object map
        // 3. If handle map does not contain handle id, then return error with error code no such handle.
        // SAFETY: The settings object is live, and LibWeb returns null or a live handle target.
        let target = unsafe { web_bidi_get_handle(self.settings.as_ptr(), Span::new(handle_id)) };
        let Some(target) = NonNull::new(target.cast::<EmbedderCell<HandleTarget>>()) else {
            return Err(self.fail(ErrorCode::NoSuchHandle, "Handle not found"));
        };

        // 4. Return success with data handle map[handle id].
        // SAFETY: The handle object map keeps the target alive.
        let target: Gc<EmbedderCell<HandleTarget>> = unsafe { Gc::from_non_null(target) };
        Ok(target.value)
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-value-list
    fn deserialize_value_list(&self, serialized_value_list: Option<&Json>) -> Result<MarkedVec<'a, Value>, Failed> {
        let Some(Json::Array(serialized_value_list)) = serialized_value_list else {
            return Err(self.invalid_argument("Expected a list of local values"));
        };

        // 1. Let deserialized values be a new list.
        let deserialized_values = MarkedVec::with_capacity(self.vm, serialized_value_list.len());

        // 2. For each serialized value in the serialized value list:
        for serialized_value in serialized_value_list {
            // 1. Let deserialized value be result of trying to deserialize local value given serialized value, realm
            //    and session.
            // 2. Append deserialized value to deserialized values;
            deserialized_values.push(self.deserialize_local_value(serialized_value)?);
        }

        // 3. Return success with data deserialized values.
        Ok(deserialized_values)
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-key-value-list, which gives the key and the value of each
    /// item one after the other.
    fn deserialize_key_value_list(
        &self,
        serialized_key_value_list: Option<&Json>,
    ) -> Result<MarkedVec<'a, Value>, Failed> {
        let Some(Json::Array(serialized_key_value_list)) = serialized_key_value_list else {
            return Err(self.invalid_argument("Expected a list of key-value pairs"));
        };

        // 1. Let deserialized key-value list be a new list.
        let deserialized_key_value_list = MarkedVec::with_capacity(self.vm, serialized_key_value_list.len() * 2);

        // 2. For each serialized key-value in the serialized key-value list:
        for serialized_key_value in serialized_key_value_list {
            // 1. If size of serialized key-value is not 2, return error with error code invalid argument.
            let Json::Array(serialized_key_value) = serialized_key_value else {
                return Err(self.invalid_argument("A key-value pair must be a list of 2 values"));
            };
            let [serialized_key, serialized_value] = serialized_key_value.as_slice() else {
                return Err(self.invalid_argument("A key-value pair must be a list of 2 values"));
            };

            // 2. Let serialized key be serialized key-value[0].
            // 3. If serialized key is a string, let deserialized key be serialized key.
            let deserialized_key = if let Json::String(serialized_key) = serialized_key {
                self.string(serialized_key)
            }
            // 4. Otherwise let deserialized key be result of trying to given deserialize local value with serialized
            //    key, realm and session.
            else {
                self.deserialize_local_value(serialized_key)?
            };
            deserialized_key_value_list.push(deserialized_key);

            // 5. Let serialized value be serialized key-value[1].
            // 6. Let deserialized value be result of trying to deserialize local value given serialized value, realm
            //    and session.
            let deserialized_value = self.deserialize_local_value(serialized_value)?;

            // 7. Append CreateArrayFromList(«deserialized key, deserialized value») to deserialized key-value list.
            deserialized_key_value_list.push(deserialized_value);
        }

        // 3. Return success with data deserialized key-value list.
        Ok(deserialized_key_value_list)
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-local-value
    fn deserialize_local_value(&self, local_protocol_value: &Json) -> Result<Value, Failed> {
        let vm = self.vm;
        let realm = self.realm;

        let Json::Object(local_protocol_value) = local_protocol_value else {
            return Err(self.invalid_argument("A local value must be an object"));
        };

        // 1. If local protocol value matches the script.RemoteReference production, return deserialize remote
        //    reference of given local protocol value, realm and session.
        // https://w3c.github.io/webdriver-bidi/#deserialize-remote-reference
        // NB: If the provided reference has both handle and sharedId, the algorithm will ignore handle and respect only
        //     sharedId.
        if let Some(shared_id) = local_protocol_value.get("sharedId") {
            let Json::String(shared_id) = shared_id else {
                return Err(self.invalid_argument("sharedId must be a string"));
            };
            if let Some(handle) = local_protocol_value.get("handle")
                && !matches!(handle, Json::String(_))
            {
                return Err(self.invalid_argument("handle must be a string"));
            }
            return self.deserialize_shared_reference(shared_id);
        }
        if let Some(handle) = local_protocol_value.get("handle") {
            let Json::String(handle) = handle else {
                return Err(self.invalid_argument("handle must be a string"));
            };
            return self.deserialize_remote_object_reference(handle);
        }

        // 2. If local protocol value matches the script.PrimitiveProtocolValue production, return deserialize
        //    primitive protocol value with local protocol value.
        if let Some(primitive) = self.deserialize_primitive_protocol_value(local_protocol_value) {
            return primitive;
        }

        // 4. Let type be the value of the type field of local protocol value or undefined if no such a field.
        let Some(r#type) = local_protocol_value.get_string("type") else {
            return Err(self.invalid_argument("A local value must have a type"));
        };

        // 3. If local protocol value matches the script.ChannelValue production, return create a channel with session,
        //    realm and local protocol value.
        if r#type == b"channel" {
            // script.ChannelValue = {
            //   type: "channel",
            //   value: script.ChannelProperties,
            // }
            // script.ChannelProperties = {
            //   channel: script.Channel,
            //   ? serializationOptions: script.SerializationOptions,
            //   ? ownership: script.ResultOwnership,
            // }
            let properties = local_protocol_value
                .get_object("value")
                .filter(|properties| properties.get_string("channel").is_some());
            let Some(properties) = properties else {
                return Err(self.invalid_argument("A channel value must have channel properties with a channel"));
            };
            if let Some(options) = properties.get("serializationOptions") {
                parse_serialization_options(options).map_err(|message| self.invalid_argument(message))?;
            }
            if let Some(ownership) = properties.get("ownership") {
                parse_result_ownership(ownership).map_err(|message| self.invalid_argument(message))?;
            }
            return Ok(create_a_channel(vm, realm, local_protocol_value));
        }

        // 5. Let value be the value of the value field of local protocol value or undefined if no such a field.
        let value = local_protocol_value.get("value");

        // 6. In the following list of conditions and associated steps, run the first set of steps for which the
        //    associated condition is true:
        match r#type {
            // -> type is the string "array"
            b"array" => {
                // 1. Let deserialized value list be a result of trying to deserialize value list given value, realm
                //    and session.
                let deserialized_value_list = self.deserialize_value_list(value)?;

                // 2. Return success with data CreateArrayFromList(deserialized value list).
                Ok(Value::from_object(Array::create_from_list(
                    vm,
                    realm,
                    &deserialized_value_list,
                )))
            }

            // -> type is the string "date"
            b"date" => {
                // 1. If value does not match Date Time String Format, return error with error code invalid argument.
                let Some(Json::String(string)) = value else {
                    return Err(self.invalid_argument("A date value must be a string"));
                };
                let Some(date_value) = parse_date_time_string(string) else {
                    return Err(self.invalid_argument("A date value must match the Date Time String Format"));
                };

                // 2. Let date result be Construct(Date, value).
                // 3. Assert: date result is not an abrupt completion.
                // 4. Return success with data date result.
                Ok(Value::from_object(Date::create(vm, realm, time_clip(date_value))))
            }

            // -> type is the string "map"
            b"map" => {
                // 1. Let deserialized key-value list be a result of trying to deserialize key-value list with value,
                //    realm and session.
                let deserialized_key_value_list = self.deserialize_key_value_list(value)?;

                // 2. Let iterable be CreateArrayFromList(deserialized key-value list)
                // 3. Return success with data Map(iterable).
                let map = Map::create(vm, realm);
                for index in (0..deserialized_key_value_list.len()).step_by(2) {
                    map.map_set(
                        vm,
                        deserialized_key_value_list.get(index).expect("an entry has a key"),
                        deserialized_key_value_list
                            .get(index + 1)
                            .expect("an entry has a value"),
                    );
                }
                Ok(Value::from_object(map))
            }

            // -> type is the string "object"
            b"object" => {
                // 1. Let deserialized key-value list be a result of trying to deserialize key-value list with value,
                //    realm and session.
                let deserialized_key_value_list = self.deserialize_key_value_list(value)?;

                // 2. Let iterable be CreateArrayFromList(deserialized key-value list)
                // 3. Return success with data Object.fromEntries(iterable).
                let object = Root::new(
                    vm,
                    Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm))),
                );
                for index in (0..deserialized_key_value_list.len()).step_by(2) {
                    let key = deserialized_key_value_list.get(index).expect("an entry has a key");
                    let Ok(property_key) = PropertyKey::from_value(vm, key) else {
                        return Err(self.invalid_argument("An object key must be a property key"));
                    };
                    object
                        .value()
                        .create_data_property_or_throw(
                            vm,
                            &property_key,
                            deserialized_key_value_list
                                .get(index + 1)
                                .expect("an entry has a value"),
                        )
                        .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
                }
                Ok(Value::from_object(object.value()))
            }

            // -> type is the string "regexp"
            b"regexp" => {
                let Some(Json::Object(regexp)) = value else {
                    return Err(self.invalid_argument("A regexp value must be an object"));
                };

                // 1. Let pattern be the value of the pattern field of local protocol value.
                let Some(pattern) = regexp.get_string("pattern") else {
                    return Err(self.invalid_argument("A regexp value must have a string pattern"));
                };

                // 2. Let flags be the value of the flags field of local protocol value or undefined if no such a
                //    field.
                let flags = match regexp.get("flags") {
                    None => Value::UNDEFINED,
                    Some(Json::String(flags)) => self.string(flags),
                    Some(_) => return Err(self.invalid_argument("The flags of a regexp value must be a string")),
                };
                let flags = Root::new(vm, flags);

                // 3. Let regex_result be Regexp(pattern, flags). If this throws exception, return error with error
                //    code invalid argument.
                let pattern = self.string(pattern);
                let Ok(regex_result) = regexp_create(vm, pattern, flags.value()) else {
                    return Err(self.invalid_argument("The regexp value is not a valid regular expression"));
                };

                // 4. Return success with data regex_result.
                Ok(Value::from_object(regex_result))
            }

            // -> type is the string "set"
            b"set" => {
                // 1. Let deserialized value list be a result of trying to deserialize value list given value, realm
                //    and session.
                let deserialized_value_list = self.deserialize_value_list(value)?;

                // 2. Let iterable be CreateArrayFromList(deserialized key-value list)
                // 3. Return success with data Set object(iterable).
                let set = Set::create(vm, realm);
                for item in deserialized_value_list.values().iter() {
                    set.set_add(vm, *item);
                }
                Ok(Value::from_object(set))
            }

            // -> otherwise
            //    Return error with error code invalid argument.
            _ => Err(self.invalid_argument("Unknown local value type")),
        }
    }
}

/// https://tc39.es/ecma262/#sec-date-time-string-format
fn parse_date_time_string(string: &[u8]) -> Option<f64> {
    let mut position = 0;
    let parse_digits = |position: &mut usize, count: usize| -> Option<i64> {
        let mut value = 0;
        for _ in 0..count {
            let digit = *string.get(*position).filter(|byte| byte.is_ascii_digit())?;
            value = value * 10 + i64::from(digit - b'0');
            *position += 1;
        }
        Some(value)
    };
    let next_is = |position: usize, byte: u8| string.get(position) == Some(&byte);
    let consume_specific = |position: &mut usize, byte: u8| {
        if string.get(*position) == Some(&byte) {
            *position += 1;
            true
        } else {
            false
        }
    };

    // YYYY, or ±YYYYYY for an expanded year.
    let year = if next_is(position, b'+') || next_is(position, b'-') {
        let sign = if string[position] == b'-' { -1 } else { 1 };
        position += 1;
        let digits = parse_digits(&mut position, 6)?;
        if sign == -1 && digits == 0 {
            return None;
        }
        sign * digits
    } else {
        parse_digits(&mut position, 4)?
    };

    let mut month = 1;
    let mut day = 1;
    if consume_specific(&mut position, b'-') {
        month = parse_digits(&mut position, 2).filter(|digits| (1..=12).contains(digits))?;
        if consume_specific(&mut position, b'-') {
            day = parse_digits(&mut position, 2).filter(|digits| (1..=31).contains(digits))?;
        }
    }

    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    let mut millisecond = 0;
    let mut offset_minutes = 0;
    if consume_specific(&mut position, b'T') {
        hour = parse_digits(&mut position, 2).filter(|digits| *digits <= 24)?;
        if !consume_specific(&mut position, b':') {
            return None;
        }
        minute = parse_digits(&mut position, 2).filter(|digits| *digits <= 59)?;
        if consume_specific(&mut position, b':') {
            second = parse_digits(&mut position, 2).filter(|digits| *digits <= 59)?;
            if consume_specific(&mut position, b'.') {
                millisecond = parse_digits(&mut position, 3)?;
            }
        }
        if hour == 24 && (minute != 0 || second != 0 || millisecond != 0) {
            return None;
        }

        // FIXME: A date-time form without a UTC offset is a local time, which this treats as UTC.
        if consume_specific(&mut position, b'Z') {
        } else if next_is(position, b'+') || next_is(position, b'-') {
            let sign = if string[position] == b'-' { -1 } else { 1 };
            position += 1;
            let offset_hours = parse_digits(&mut position, 2).filter(|digits| *digits <= 23)?;
            if !consume_specific(&mut position, b':') {
                return None;
            }
            let offset_minutes_part = parse_digits(&mut position, 2).filter(|digits| *digits <= 59)?;
            offset_minutes = sign * (offset_hours * 60 + offset_minutes_part);
        }
    }

    if position != string.len() {
        return None;
    }
    let (year, month, day, hour, minute, second, millisecond, offset_minutes) = (
        year as f64,
        month as f64,
        day as f64,
        hour as f64,
        minute as f64,
        second as f64,
        millisecond as f64,
        offset_minutes as f64,
    );
    let date = make_day(year, month - 1.0, day);
    let time = make_time(hour, minute, second, millisecond);
    Some(make_date(date, time) - offset_minutes * 60_000.0)
}

/// Appends the remote value of the node, which serialize as a remote value gives, to the builder,
/// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_serialize_node(
    builder: &JsonBuilder,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    node: &LentCppCell<cpp_class::Node>,
    serialization_options: &FfiSerializationOptions,
    result_ownership: ResultOwnership,
) {
    let vm = settings.vm();
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    // SAFETY: The node is live for the call.
    let node = unsafe { DomNode::from_ptr(NonNull::from(node).as_ptr().cast()) }.expect("C++ passes the node");
    let value = Root::new(
        vm,
        Value::from_object(wrap_node_in_realm(settings.realm(), node.cell())),
    );
    Serializer::serialize(
        vm,
        &settings,
        value.value(),
        serialization_options.into(),
        result_ownership,
    )
    .append_to(builder);
}

/// The error reporting steps of log.entryAdded, for an exception that is not handled, given the settings object of
/// its realm, https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
pub(crate) fn error_reporting_steps(vm: &Vm, settings: &CppEnvironmentSettingsObject, exception: Value) {
    // SAFETY: This runs on the thread of the VM.
    if !unsafe { web_bidi_is_active() } {
        return;
    }

    // 4. Let stack be the stack trace for an exception with the exception corresponding to the error being reported.
    let stack = stack_trace_for_an_exception(exception);

    // NB: The message of an error is its name and message, as the error's toString() gives them.
    let message = textual_description_of_an_exception(vm, exception);

    let mut steps = |builder: &JsonBuilder, _: &ErrorSlot| {
        stack.append_to(builder);
        true
    };
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The settings object is live, and the context outlives the call.
    unsafe { web_bidi_error_reporting_steps(settings.as_ptr(), Span::new(&message), context, steps) };
}

/// Appends the text of the arguments of a console method and their serialized args, which the console steps of
/// log.entryAdded give, to the builder as an array, followed by the current stack trace unless `has_stack`,
/// https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
///
/// # Safety
///
/// `arguments` must point to `count` live values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bidi_console_arguments(
    builder: &JsonBuilder,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    arguments: *const u64,
    count: usize,
    has_stack: bool,
) {
    let vm = settings.vm();
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    let args = MarkedVec::with_capacity(vm, count);
    for index in 0..count {
        // SAFETY: Guaranteed by the caller.
        args.push(unsafe { Value::from_raw(*arguments.add(index)) });
    }

    // 3. Let text be an empty string.
    let mut text = Vec::new();

    // 4. If Type(args[0]) is String, and args[0] contains a formatting specifier, let formatted args be Formatter(args).
    //    Otherwise let formatted args be args.
    // NB: The console runs the formatter before it gives the arguments to its client.

    // 5. For each arg in formatted args:
    for (index, arg) in args.values().iter().enumerate() {
        // 1. If arg is not the first entry in args, append a U+0020 SPACE to text.
        if index > 0 {
            text.push(b' ');
        }

        // 2. If arg is a primitive ECMAScript value, append ToString(arg) to text. Otherwise append an
        //    implementation-defined string to text.
        if arg.is_symbol() || !arg.is_object() {
            text.extend_from_slice(&Utf16View::of_string(&arg.to_utf16_string_without_side_effects()).to_wtf8());
        } else if arg.as_object().is_function() {
            text.extend_from_slice(b"function");
        } else {
            text.extend_from_slice(b"Object");
        }
    }

    // 7. Let serialized args be a new list.
    // 8. Let serialization options be a map matching the script.SerializationOptions production with the fields set to
    //    their default values.
    // 9. For each arg of args:
    //     1. Let serialized arg be the result of serialize as a remote value with arg as value, serialization options,
    //        none as ownership type, a new map as serialization internal map, realm and session.
    //     2. Add serialized arg to serialized args.
    let serialized_args = (0..args.len())
        .map(|index| {
            let arg = args.get(index).expect("the index is in range");
            Serializer::serialize(
                vm,
                &settings,
                arg,
                SerializationOptions::default(),
                ResultOwnership::None,
            )
        })
        .collect();

    let mut result = vec![Json::String(text), Json::Array(serialized_args)];

    // 11. Let stack be the current stack trace.
    if !has_stack {
        result.push(current_stack_trace(vm));
    }

    Json::Array(result).append_to(builder);
}
