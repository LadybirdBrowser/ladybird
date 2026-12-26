/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The remote values and the script evaluation of WebDriver BiDi, https://w3c.github.io/webdriver-bidi/

use crate::bindings::world::on_main_thread;
use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use ak::{Span, Utf16FlyString, Utf16String};
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Array, ArrayBuffer, AsyncGenerator, BigInt, CellRoot, Console, ConsoleClient, ConsoleClientMethods,
    ConsoleLogLevel, ConsolePrinterArguments, Date, EmbedderCell, EmbedderClass, EmbedderValue, ErrorData, ErrorKind,
    Gc, GeneratorObject, Map, MarkedVec, NativeFunction, Object, PrimitiveString, Promise, PropertyKey, PropertyKind,
    ProxyObject, Realm, RegExpObject, Root, Set, ThrowCompletionOr, Trace, Utf16View, Value, Vm, WeakMap, WeakSet,
    call, make_date, make_day, make_time, regexp_create, string_to_bigint, time_clip,
};
use liburl_rust::{RustUrl, Url};
use libweb_rust::crypto::crypto::generate_random_uuid;
use libweb_rust::dom::bindings::{self as dom_bindings, AttrNamePart, ElementNamePart, TreeLink};
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::xpath::{CompileError, EvaluateError, Expression, ORDERED_NODE_SNAPSHOT_TYPE, Outcome};

use crate::bindings::conversions::{window_proxy_cell, window_proxy_from_object};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, settings_object_of_realm,
};
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::{with_temporary_execution_context, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{WebIdlPromise, create_resolved_promise, react_to_promise};
use crate::dom::collection::{is_html_collection, is_node_list};
use crate::dom::document::document_of;
use crate::dom::document_or_shadow_root::query_selector_all_nodes;
use crate::dom::node::node_of;
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};
use crate::html::exception_reporting::{OmitError, report_an_exception};
use crate::html::html_element::get_the_text;
use crate::html::navigable::CppNavigable;
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::create_a_classic_script;
use crate::infra::json::utf16_string_of_utf8;
use crate::webdriver::element_references::{get_a_node, get_or_create_a_node_reference};
use crate::webdriver::json::{
    ErrorCode, ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonNode, JsonNodeSteps, JsonObject, WebDriverError,
    json_clone_steps, web_webdriver_set_error,
};

/// The steps that C++ gives a string to given their context, for the call.
type StringSteps = unsafe extern "C" fn(*mut c_void, Span<'_, u8>);

unsafe extern "C" {
    /// Gives the realm id of the realm of the settings object to the steps.
    fn web_bidi_realm_id(settings: *mut c_void, context: *mut c_void, steps: StringSteps);

    /// Gives the navigable id of the navigable of the window of the WindowProxy to the steps, or returns false if it
    /// has none.
    fn web_bidi_window_proxy_navigable_id(window_proxy: *mut c_void, context: *mut c_void, steps: StringSteps) -> bool;

    /// Gives the navigable id of the node navigable of the associated Document of the Window of the settings object, or
    /// of its top-level traversable, to the steps, if there is such a navigable.
    fn web_bidi_window_navigable_id(
        settings: *mut c_void,
        top_level_traversable: bool,
        context: *mut c_void,
        steps: StringSteps,
    );

    /// The settings object of the active document of the navigable, or null, and whether its execution ready flag is
    /// set.
    fn web_bidi_active_document_settings(navigable: *mut c_void, execution_ready: &mut bool) -> *mut c_void;

    /// Whether the document and the navigable are of the same browsing context group.
    fn web_bidi_are_in_the_same_browsing_context_group(document: *mut c_void, navigable: *mut c_void) -> bool;

    /// Runs the completion steps of a command with the result of the JSON clone steps.
    fn web_bidi_complete_command(on_complete: *mut c_void, context: *mut c_void, steps: JsonCloneSteps);

    /// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
    fn web_bidi_run_activation_notification_steps(settings: *mut c_void);

    /// Emits the event with the params that the JSON clone steps append, for the node navigable of the associated
    /// Document of the Window of the settings object, if there is one.
    fn web_bidi_emit_event(settings: *mut c_void, name: Span<'_, u8>, context: *mut c_void, steps: JsonCloneSteps);

    /// Reports a navigation of the navigable, whose id is the raw word of a string or 0, if a BiDi session is active.
    fn web_bidi_navigation_event(navigable: *mut c_void, event_name: Span<'_, u8>, navigation_id: usize, url: &RustUrl);

    /// Lends the preload scripts of the session to the steps.
    fn web_bidi_lend_preload_scripts(context: *mut c_void, steps: JsonNodeSteps);

    /// Whether a BiDi session is active, and enables the event if one is named.
    fn web_bidi_is_active(event_name: Span<'_, u8>) -> bool;

    /// Gives the navigable id of the content navigable of the node to the steps, or returns false if the node is no
    /// navigable container or has none.
    fn web_bidi_content_navigable_id(node: *mut c_void, context: *mut c_void, steps: StringSteps) -> bool;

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

fn json_of_utf16(string: Utf16View<'_>) -> Json {
    Json::String(string.to_wtf8())
}

fn wtf8_of_string_value(value: Value) -> Vec<u8> {
    value.as_string().utf16_string_view().to_wtf8()
}

/// The text in uppercase, with any lone surrogate kept as it is.
fn wtf8_to_uppercase(text: &[u8]) -> Vec<u8> {
    let mut uppercase = Vec::with_capacity(text.len());
    for chunk in text.utf8_chunks() {
        uppercase.extend_from_slice(chunk.valid().to_uppercase().as_bytes());
        uppercase.extend_from_slice(chunk.invalid());
    }
    uppercase
}

/// Mirrors AK::StringUtils::contains, which finds no needle, not even an empty one, in an empty haystack.
pub(crate) fn wtf8_contains(haystack: &[u8], needle: &[u8]) -> bool {
    !haystack.is_empty() && (needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle))
}

fn random_uuid() -> Vec<u8> {
    Utf16View::of_string(&generate_random_uuid()).to_wtf8()
}

/// https://w3c.github.io/webdriver-bidi/#get-shared-id-for-a-node
fn get_shared_id_for_a_node(vm: &Vm, node: DomNode) -> Option<String> {
    // 1. Let node be unwrapped node.
    // 2. If node does not implement Node, return null.
    // 3. Let navigable be node's node navigable.
    // 4. If navigable is null, return null.
    let navigable = document_of(vm, node.cell()).navigable()?;

    // 5. Return get or create a node reference with session, navigable and node.
    get_or_create_a_node_reference(vm, node, || Some(navigable))
}

/// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
pub(super) fn deserialize_shared_reference(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    shared_id: &[u8],
) -> Result<DomNode, WebDriverError> {
    let no_such_node = |message| WebDriverError::new(ErrorCode::NoSuchNode, message);

    // 1. Assert shared reference matches the script.SharedReference production.
    // 2. Let navigable be get the navigable with realm.
    // https://w3c.github.io/webdriver-bidi/#get-the-navigable
    // SAFETY: LibWeb returns the live associated Document of the realm's Window, or null.
    let document = unsafe { DomNode::from_ptr(realm_window_associated_document(settings.realm())) };
    let navigable = document.and_then(|document| document_of(vm, document.cell()).navigable());

    // 3. If navigable is null, return error with error code no such node.
    let navigable = navigable.ok_or_else(|| no_such_node("Realm is not the realm of a window"))?;

    // 4. Let shared id be the value of the sharedId field of shared reference.
    // 5. Let node be result of trying to get a node with session, navigable and shared id.
    // NB: Getting a node looks it up in the node id map of navigable's browsing context group, so a node of another
    //     browsing context group is not found.
    let node = get_a_node(vm, shared_id).filter(|node| {
        let document = document_of(vm, node.cell());
        // SAFETY: The document and the navigable are live.
        unsafe { web_bidi_are_in_the_same_browsing_context_group(document.as_ptr(), navigable.as_ptr()) }
    });

    // 6. If node is null, return error with error code no such node.
    let node = node.ok_or_else(|| no_such_node("Node not found"))?;

    // 7. Let environment settings be the environment settings object whose realm execution context's Realm component
    //    is realm.
    // 8. If node's node document's origin is not same origin domain with environment settings's origin then return
    //    error with error code no such node.
    let origin = document_of(vm, node.cell()).origin();
    if !origin.is_same_origin_domain(&settings.origin()) {
        return Err(no_such_node("Node is not accessible from the realm"));
    }

    // 9. Let realm global object be the global object of the realm.
    // 10. If the realm global object is SandboxWindowProxy object, set node to the SandboxProxy wrapping node in the
    //     realm.
    // NB: The callers that need a JS object wrap the node in the realm.

    // 11. Return success with data node.
    Ok(node)
}

/// The node that the shared id names for the realm of the settings object, or null and the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_deserialize_shared_reference(
    error: &ErrorSlot,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    shared_id: Span<'_, u8>,
) -> *mut c_void {
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    match deserialize_shared_reference(Vm::of_this_thread(), &settings, shared_id.as_slice()) {
        Ok(node) => node.as_ptr(),
        Err(failure) => {
            failure.set_in(error);
            core::ptr::null_mut()
        }
    }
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
#[derive(Clone, Copy, PartialEq, Eq)]
enum IncludeShadowTree {
    None,
    Open,
    All,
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

/// The value that a handle names, which the handle object map keeps alive.
#[derive(Trace)]
struct HandleTarget {
    value: Value,
}

static HANDLE_TARGET_CLASS: EmbedderClass<HandleTarget> = EmbedderClass::new("WebDriverBiDiHandleTarget");

impl EmbedderValue for HandleTarget {
    const CLASS: &'static EmbedderClass<Self> = &HANDLE_TARGET_CLASS;
}

/// https://w3c.github.io/webdriver-bidi/#handle-object-map
/// Each ECMAScript Realm has a corresponding handle object map. This is a strong map from handle ids to their
/// corresponding objects.
type HandleObjectMap = HashMap<Vec<u8>, CellRoot<EmbedderCell<HandleTarget>>>;

thread_local! {
    // NB: Keyed by realm id. The map of a window realm is cleared when its document is unloaded. The roots are not
    //     dropped when the thread exits, after its heap.
    static HANDLE_OBJECT_MAPS: ManuallyDrop<RefCell<HashMap<Vec<u8>, HandleObjectMap>>> =
        ManuallyDrop::new(RefCell::new(HashMap::new()));

    // NB: The session keeps an awaited promise and its evaluation alive until it settles or its realm is destroyed,
    //     in the order the evaluations began.
    static PENDING_EVALUATIONS: ManuallyDrop<RefCell<Vec<CellRoot<EmbedderCell<PendingEvaluation>>>>> =
        const { ManuallyDrop::new(RefCell::new(Vec::new())) };

    static NEXT_PENDING_EVALUATION_ID: Cell<u64> = const { Cell::new(0) };
}

fn with_handle_object_maps<R>(steps: impl FnOnce(&mut HashMap<Vec<u8>, HandleObjectMap>) -> R) -> R {
    HANDLE_OBJECT_MAPS.with(|maps| steps(&mut maps.borrow_mut()))
}

fn with_pending_evaluations<R>(steps: impl FnOnce(&mut Vec<CellRoot<EmbedderCell<PendingEvaluation>>>) -> R) -> R {
    PENDING_EVALUATIONS.with(|evaluations| steps(&mut evaluations.borrow_mut()))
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
        with_handle_object_maps(|maps| {
            maps.entry(realm_id(self.settings))
                .or_default()
                .insert(handle_id.clone(), CellRoot::new(target));
        });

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
        let Ok(length_value) = object.get(vm, &NAMES.length) else {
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

        // -> value is a platform object that implements NodeList
        // -> value is a platform object that implements HTMLCollection
        let is_node_list = is_node_list(object);
        if is_node_list || is_html_collection(object) {
            // Let remote value be serialize an Array-like with script.NodeListRemoteValue, handle id, known object,
            // value, serialization options, ownership type, serialization internal map, realm, and session.
            // Let remote value be serialize an Array-like with script.HTMLCollectionRemoteValue, handle id, known
            // object, value, serialization options, ownership type, known object, serialization internal map, realm,
            // and session.
            let production = if is_node_list { "nodelist" } else { "htmlcollection" };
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
        let shared_id = get_shared_id_for_a_node(self.vm, node);

        // 2. Let remote value be a map matching the script.NodeRemoteValue production in the local end definition,
        //    with the sharedId property set to shared id if it's not null, or omitted otherwise, and the handle
        //    property set to handle id if it's not null, or omitted otherwise.
        if let Some(shared_id) = shared_id {
            remote_value.set("sharedId", Json::string(&shared_id));
        }

        // 3. Set internal ids if needed with serialization internal map, remote value and value.
        self.set_internal_ids_if_needed(&mut remote_value, object);

        // 4. Let serialized be null.
        // 5. If known object is false, run the following steps:
        if !known_object {
            let cx = on_main_thread(self.vm);
            let is_element = is_a(node, NodeClassId::Element);

            // 1. Let serialized be a map.
            let mut serialized = JsonObject::default();

            // 2. Set serialized["nodeType"] to Get(value, "nodeType").
            serialized.set(
                "nodeType",
                Json::Integer(i64::from(dom_bindings::node_type(cx, node.cell()))),
            );

            // 3. Set node value to Get(value, "nodeValue").
            // 4. If node value is not null set serialized["nodeValue"] to node value.
            if let Some(node_value) = dom_bindings::node_value(cx, node.cell()) {
                serialized.set("nodeValue", json_of_utf16(Utf16View::of_string(&node_value)));
            }

            // 5. If value implements Element or Attr:
            let names = if is_element {
                Some(
                    [ElementNamePart::LocalName, ElementNamePart::Namespace]
                        .map(|part| dom_bindings::element_name_part(cx, node.cell(), part)),
                )
            } else if is_a(node, NodeClassId::Attr) {
                Some(
                    [AttrNamePart::LocalName, AttrNamePart::Namespace]
                        .map(|part| dom_bindings::attr_name_part(cx, node.cell(), part)),
                )
            } else {
                None
            };
            if let Some([local_name, namespace_uri]) = names {
                // 1. Set serialized["localName"] to Get(value, "localName").
                // 2. Set serialized["namespaceURI"] to Get(value, "namespaceURI")
                let json_of_name = |name: Option<Utf16FlyString>| {
                    name.map_or(Json::Null, |name| json_of_utf16(Utf16View::of_fly_string(&name)))
                };
                serialized.set("localName", json_of_name(local_name));
                serialized.set("namespaceURI", json_of_name(namespace_uri));
            }

            // 6. Let child node count be the size of value's children.
            // 7. Set serialized["childNodeCount"] to child node count.
            let mut child_node_count = 0;
            let mut child = dom_bindings::tree_link(cx, node.cell(), TreeLink::FirstChild);
            while let Some(current) = child {
                child_node_count += 1;
                child = dom_bindings::tree_link(cx, current.cell(), TreeLink::NextSibling);
            }
            serialized.set("childNodeCount", Json::Integer(child_node_count));

            // 10. If value implements Element:
            //     1. Let attributes be a new map.
            //     2. For each attribute in value's attribute list:
            //         1. Let name be attribute's qualified name
            //         2. Let value be attribute's value.
            //         3. Set attributes[name] to value
            // NB: The attributes are read before the children are serialized, as the shadow root is.
            let attributes = is_element.then(|| {
                let mut attributes = JsonObject::default();
                for (name, value) in dom_bindings::attribute_names_and_values(cx, node.cell()) {
                    attributes.set_key(
                        Utf16View::of_fly_string(&name).to_wtf8(),
                        json_of_utf16(Utf16View::of_string(&value)),
                    );
                }
                attributes
            });
            let shadow_root = is_element
                .then(|| dom_bindings::shadow_root(cx, node.cell()).map(node_of))
                .flatten();
            let is_shadow_root = is_a(node, NodeClassId::ShadowRoot);
            let is_closed = is_shadow_root && dom_bindings::shadow_root_mode_is_closed(cx, node.cell());
            let shadow_root_value = shadow_root.map(|shadow_root| {
                Root::new(
                    self.vm,
                    Value::from_object(wrap_node_in_realm(self.realm, shadow_root.cell())),
                )
            });

            // 8. If serialization options["maxDomDepth"] is equal to 0, or if value implements ShadowRoot and
            //    serialization options["includeShadowTree"] is "none", or if serialization
            //    options["includeShadowTree"] is "open" and value's mode is "closed", let children be null.
            let children_are_null = serialization_options.max_dom_depth == Some(0)
                || (is_shadow_root && serialization_options.include_shadow_tree == IncludeShadowTree::None)
                || (is_closed && serialization_options.include_shadow_tree == IncludeShadowTree::Open);

            // Otherwise, let children be an empty list and, for each node child in the children of value:
            if !children_are_null {
                let children = self.serialize_children(node, serialization_options, ownership_type);

                // 9. If children is not null, set serialized["children"] to children.
                serialized.set("children", Json::Array(children));
            }

            // 10. If value implements Element:
            if let Some(attributes) = attributes {
                // 3. Set serialized["attributes"] to attributes.
                serialized.set("attributes", Json::Object(attributes));

                // 4. Let shadow root be value's shadow root.
                // 5. If shadow root is null, let serialized shadow be null. Otherwise run the following substeps:
                let serialized_shadow = shadow_root_value.map_or(Json::Null, |shadow_root_value| {
                    // 1. Let serialized shadow be the result of serialize as a remote value with shadow root,
                    //    serialization options, ownership type, serialization internal map, realm, and session.
                    self.serialize_as_a_remote_value(shadow_root_value.value(), serialization_options, ownership_type)
                });

                // 6. Set serialized["shadowRoot"] to serialized shadow.
                serialized.set("shadowRoot", serialized_shadow);
            }

            // 11. If value implements ShadowRoot, set serialized["mode"] to value's mode.
            if is_shadow_root {
                serialized.set("mode", Json::string(if is_closed { "closed" } else { "open" }));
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
        let mut child =
            dom_bindings::tree_link(on_main_thread(self.vm), node.cell(), TreeLink::FirstChild).map(node_of);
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

            child =
                dom_bindings::tree_link(on_main_thread(self.vm), current.cell(), TreeLink::NextSibling).map(node_of);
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
        let name = object.get_without_side_effects(vm, &NAMES.name);
        let message = object.get_without_side_effects(vm, &NAMES.message);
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
pub(super) fn complete_command(on_complete: *mut c_void, mut steps: impl FnMut(&JsonBuilder, &ErrorSlot) -> bool) {
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The caller keeps the completion steps alive, and the context outlives the call.
    unsafe { web_bidi_complete_command(on_complete, context, steps) };
}

fn complete_command_with_error(on_complete: *mut c_void, code: ErrorCode, message: &str) {
    complete_command(on_complete, |_, error| {
        // SAFETY: The slot is live for the call.
        unsafe { web_webdriver_set_error(error, code, Span::new(message.as_bytes())) };
        false
    });
}

/// The state of an evaluation that awaits a promise, which its reactions name by id.
#[derive(Trace)]
struct PendingEvaluation {
    promise: WebIdlPromise,
    settings: CppEnvironmentSettingsObject,
    on_complete: CppCell,
    #[gc(untraced)]
    realm_id: Vec<u8>,
    #[gc(untraced)]
    serialization_options: SerializationOptions,
    #[gc(untraced)]
    result_ownership: ResultOwnership,
    #[gc(untraced)]
    id: u64,
}

static PENDING_EVALUATION_CLASS: EmbedderClass<PendingEvaluation> =
    EmbedderClass::new("WebDriverBiDiPendingEvaluation");

impl EmbedderValue for PendingEvaluation {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_EVALUATION_CLASS;
}

fn take_pending_evaluation(id: u64) -> Option<CellRoot<EmbedderCell<PendingEvaluation>>> {
    with_pending_evaluations(|evaluations| {
        let index = evaluations.iter().position(|evaluation| evaluation.cell().id == id)?;
        Some(evaluations.remove(index))
    })
}

/// Completes the evaluation with the value that its promise settled with, which is the reason it was rejected with
/// where `rejected`.
fn complete_pending_evaluation(vm: &Vm, id: u64, value: Value, rejected: bool) {
    let Some(state) =
        with_pending_evaluations(|evaluations| evaluations.iter().map(CellRoot::cell).find(|state| state.id == id))
    else {
        return;
    };
    let state_root = Root::new(vm, state);
    let state = state_root.value();
    let value = Root::new(vm, value);
    let result = with_temporary_execution_context_and_callbacks(state.settings.realm(), || {
        if rejected {
            evaluation_result_exception(vm, &state.settings, value.value(), state.result_ownership)
        } else {
            evaluation_result_success(
                vm,
                &state.settings,
                value.value(),
                state.serialization_options,
                state.result_ownership,
            )
        }
    });

    // NB: The serialization may run script, which may complete the evaluation first. Completion may run more script
    //     or end the session, so the evaluation is removed before calling out.
    let Some(evaluation) = take_pending_evaluation(id) else {
        return;
    };
    complete_command(evaluation.cell().on_complete.as_ptr(), |builder, _| {
        result.append_to(builder);
        true
    });
}

/// NB: The evaluations that await a promise for which the predicate holds complete with an error.
fn fail_pending_evaluations_matching(message: &str, predicate: impl Fn(&PendingEvaluation) -> bool) {
    let ids: Vec<u64> = with_pending_evaluations(|evaluations| {
        evaluations
            .iter()
            .map(CellRoot::cell)
            .filter(|evaluation| predicate(evaluation))
            .map(|evaluation| evaluation.id)
            .collect()
    });
    for id in ids {
        if let Some(evaluation) = take_pending_evaluation(id) {
            complete_command_with_error(evaluation.cell().on_complete.as_ptr(), ErrorCode::UnknownError, message);
        }
    }
}

/// NB: The realm of the settings object is destroyed, and the objects its handles name with it. The evaluations that
///     await a promise of the realm complete with an error.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_forget_realm(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) {
    let id = realm_id(&CppEnvironmentSettingsObject::from_lent(settings));
    with_handle_object_maps(|maps| maps.remove(&id));
    fail_pending_evaluations_matching("The realm was destroyed while awaiting the promise", |evaluation| {
        evaluation.realm_id == id
    });
}

/// NB: The evaluations of a session that ended complete with an error, and the objects its handles name are not kept
///     alive any longer.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_end_session() {
    fail_pending_evaluations_matching("The session ended while awaiting the promise", |_| true);
    with_handle_object_maps(HashMap::clear);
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
            let id = NEXT_PENDING_EVALUATION_ID.get() + 1;
            NEXT_PENDING_EVALUATION_ID.set(id);
            let state = PENDING_EVALUATION_CLASS.allocate(vm, |_| PendingEvaluation {
                promise,
                settings: settings.clone(),
                // SAFETY: The caller passes the live completion steps.
                on_complete: unsafe { CppCell::from_raw(on_complete) },
                realm_id: realm_id(settings),
                serialization_options,
                result_ownership,
                id,
            });
            with_pending_evaluations(|evaluations| evaluations.push(CellRoot::new(state)));

            react_to_promise(
                vm,
                promise,
                id,
                Some(|cx, id, value| {
                    complete_pending_evaluation(cx.vm(), id, value, false);
                    Ok(Value::UNDEFINED)
                }),
                Some(|cx, id, reason| {
                    complete_pending_evaluation(cx.vm(), id, reason, true);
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

/// https://w3c.github.io/webdriver-bidi/#default-user-context
// FIXME: Support user contexts other than the default user context.
const DEFAULT_USER_CONTEXT_ID: &str = "default";

/// The navigable id of the node navigable of the associated Document of the Window of the settings object, or of its
/// top-level traversable.
fn window_navigable_id(settings: &CppEnvironmentSettingsObject, top_level_traversable: bool) -> Option<Vec<u8>> {
    string_given_by_cpp(|context, steps| {
        // SAFETY: The settings object is live, and the context outlives the call.
        unsafe { web_bidi_window_navigable_id(settings.as_ptr(), top_level_traversable, context, steps) };
    })
}

/// https://w3c.github.io/webdriver-bidi/#get-the-realm-info
fn get_the_realm_info(environment_settings: &CppEnvironmentSettingsObject) -> Option<JsonObject> {
    // 1. Let realm be environment settings' realm execution context's Realm component.

    // 2. Let realm id be the realm id for realm.
    let id = realm_id(environment_settings);

    // 3. Let origin be the serialization of an origin given environment settings's origin.
    let origin = environment_settings.origin().serialize();

    // 4. Let global object be the global object specified by environment settings
    // 5. Run the steps under the first matching condition:
    // -> global object is a Window object
    //     1. Let document be environment settings' relevant global object's associated Document.
    //     2. Let navigable be document's node navigable.
    //     3. If navigable is null, return null.
    // FIXME: -> global object is SandboxWindowProxy object
    // FIXME: -> global object is a WorkerGlobalScope or WorkletGlobalScope object
    // -> Otherwise:
    //    1. Let realm info be null.
    let navigable_id = window_navigable_id(environment_settings, false)?;

    //     4. Let navigable id be the navigable id for navigable.
    //     5. Let user context id be the user context id of navigable's associated user context
    //     6. Let realm info be a map matching the script.WindowRealmInfo production, with the realm field set to realm
    //        id, the origin field set to origin, the context field set to navigable id and the userContext field set to
    //        user context id.
    let mut realm_info = JsonObject::default();
    realm_info.set("realm", Json::String(id));
    realm_info.set("origin", Json::String(origin.into_bytes()));
    realm_info.set("type", Json::string("window"));
    realm_info.set("context", Json::String(navigable_id));
    realm_info.set("userContext", Json::string(DEFAULT_USER_CONTEXT_ID));
    Some(realm_info)
}

/// https://w3c.github.io/webdriver-bidi/#get-the-source
fn get_the_source(environment_settings: &CppEnvironmentSettingsObject) -> Json {
    // 1. Let realm be the realm id for source realm.
    // 2. Let environment settings be the environment settings object whose realm execution context's Realm component
    //    is source realm.
    // 3. If environment settings has a associated Document:
    //     1. Let document be environment settings’ associated Document.
    //     2. Let navigable be document’s node navigable.
    //     3. Let navigable id be the navigable id for navigable if navigable is not null.
    //     4. Let user context id be the user context id of navigable's associated user context.
    //    Otherwise let navigable be null.
    // 4. Let source be a map matching the script.Source production with the realm field set to realm, the context field
    //    set to navigable id if navigable is not null, or unset otherwise, and the userContext field set to user context
    //    id if |navigable is not null, or unset otherwise.
    let mut source = JsonObject::default();
    source.set("realm", Json::String(realm_id(environment_settings)));
    if let Some(navigable_id) = window_navigable_id(environment_settings, false) {
        source.set("context", Json::String(navigable_id));
        source.set("userContext", Json::string(DEFAULT_USER_CONTEXT_ID));
    }

    // 5. Return source.
    Json::Object(source)
}

/// Emits the event with the params that the steps give, for the navigable that the settings object relates to.
fn emit_event(settings: &CppEnvironmentSettingsObject, name: &str, params: impl FnOnce() -> Json) {
    let mut params = Some(params);
    let mut steps = |builder: &JsonBuilder, _: &ErrorSlot| {
        params.take().expect("LibWeb runs the steps once")().append_to(builder);
        true
    };
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The settings object is live, and the context outlives the call.
    unsafe { web_bidi_emit_event(settings.as_ptr(), Span::new(name.as_bytes()), context, steps) };
}

pub(crate) fn navigation_event(
    navigable: &CppNavigable,
    event_name: &str,
    navigation_id: Option<&Utf16String>,
    url: &Url,
) {
    // SAFETY: The navigable is live, and the strings and the URL live for the call.
    unsafe {
        web_bidi_navigation_event(
            navigable.as_ptr(),
            Span::new(event_name.as_bytes()),
            navigation_id.map_or(0, Utf16String::raw_identity),
            &RustUrl::from_url(url),
        );
    }
}

pub(crate) fn is_active(event_name: &str) -> bool {
    // SAFETY: This runs on the thread of the VM.
    unsafe { web_bidi_is_active(Span::new(event_name.as_bytes())) }
}

/// The milliseconds since the epoch of the current date and time in UTC.
fn current_timestamp() -> Json {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Json::Integer(i64::try_from(now.as_millis()).unwrap_or(i64::MAX))
}

/// A command that runs in the process hosting the navigable's active document, which completes it, or fails with the
/// error in the slot.
struct Command<'a> {
    vm: &'a Vm,
    navigable: *mut c_void,
    error: &'a ErrorSlot,
    on_complete: *mut c_void,
}

impl Command<'_> {
    fn fail(&self, code: ErrorCode, message: &str) -> Failed {
        // SAFETY: The slot is live for the call.
        unsafe { web_webdriver_set_error(self.error, code, Span::new(message.as_bytes())) };
        Failed
    }

    fn invalid_argument(&self, message: &str) -> Failed {
        self.fail(ErrorCode::InvalidArgument, message)
    }

    fn complete(&self, result: &Json) {
        complete_command(self.on_complete, |builder, _| {
            result.append_to(builder);
            true
        });
    }

    /// The settings object of the navigable's active document, and whether its execution ready flag is set.
    fn active_document_settings(&self) -> Option<(CppEnvironmentSettingsObject, bool)> {
        let mut execution_ready = false;
        // SAFETY: The navigable is live.
        let settings = unsafe { web_bidi_active_document_settings(self.navigable, &mut execution_ready) };
        if settings.is_null() {
            return None;
        }
        // SAFETY: LibWeb returns a live settings object.
        Some((
            unsafe { CppEnvironmentSettingsObject::from_raw(settings) },
            execution_ready,
        ))
    }

    fn get_bool(&self, params: &JsonObject, name: &str) -> Result<bool, Failed> {
        match params.get(name) {
            Some(Json::Boolean(value)) => Ok(*value),
            _ => Err(self.invalid_argument(&format!("Parameter '{name}' must be a boolean"))),
        }
    }

    fn get_optional_bool(&self, params: &JsonObject, name: &str, default_value: bool) -> Result<bool, Failed> {
        if params.get(name).is_none() {
            return Ok(default_value);
        }
        self.get_bool(params, name)
    }

    fn get_string<'p>(&self, params: &'p JsonObject, name: &str) -> Result<&'p [u8], Failed> {
        params
            .get_string(name)
            .ok_or_else(|| self.invalid_argument(&format!("Parameter '{name}' must be a string")))
    }

    fn get_serialization_options(&self, params: &JsonObject) -> Result<SerializationOptions, Failed> {
        // Let serialization options be the value of the serializationOptions field of command parameters, if present,
        // or otherwise a map matching the script.SerializationOptions production with the fields set to their default
        // values.
        params
            .get("serializationOptions")
            .map_or(Ok(SerializationOptions::default()), |value| {
                parse_serialization_options(value).map_err(|message| self.invalid_argument(message))
            })
    }

    fn get_result_ownership(&self, params: &JsonObject) -> Result<ResultOwnership, Failed> {
        // Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
        // otherwise.
        params
            .get("resultOwnership")
            .map_or(Ok(ResultOwnership::None), |value| {
                parse_result_ownership(value).map_err(|message| self.invalid_argument(message))
            })
    }

    /// https://w3c.github.io/webdriver-bidi/#get-a-realm-from-a-target
    /// NB: The browser process routes the command to the process hosting the navigable of the target, which is the
    ///     given navigable.
    fn get_a_realm_from_a_target(&self, params: &JsonObject) -> Result<CppEnvironmentSettingsObject, Failed> {
        let Some(target) = params.get_object("target") else {
            return Err(self.invalid_argument("Parameter 'target' must be an object"));
        };

        // 1. If target matches the script.ContextTarget production:
        if target.get("context").is_some() {
            // 1. Let sandbox be null.
            // 2. If target contains "sandbox", set sandbox to target["sandbox"].
            let sandbox = match target.get("sandbox") {
                None => None,
                Some(Json::String(sandbox)) => Some(sandbox),
                Some(_) => return Err(self.invalid_argument("Parameter 'sandbox' must be a string")),
            };

            // 3. Let realm be get a realm from a navigable with target["context"] and sandbox.
            // https://w3c.github.io/webdriver-bidi/#get-a-realm-from-a-navigable
            // 1. Let navigable be the result of trying to get a navigable with navigable id.
            let Some((settings, _)) = self.active_document_settings() else {
                return Err(self.fail(ErrorCode::NoSuchFrame, "Browsing context not found"));
            };

            // 2. If sandbox is null or is an empty string:
            if sandbox.is_none_or(|sandbox| sandbox.is_empty()) {
                // 1. Let document be navigable's active document.
                // 2. Let environment settings be the environment settings object whose relevant global object's
                //    associated Document is document.
                // 3. Let realm be environment settings' realm execution context's Realm component.
                return Ok(settings);
            }

            // 3. Otherwise: let realm be result of trying to get or create a sandbox realm given sandbox and navigable.
            // FIXME: Implement sandbox realms.
            return Err(self.fail(ErrorCode::UnsupportedOperation, "Sandbox realms are not supported"));
        }

        // 2. Otherwise:
        if let Some(id) = target.get_string("realm") {
            // 1. Assert: target matches the script.RealmTarget production.
            // 2. Let realm id be the value of the realm field of target.
            // 3. Let realm be get a realm given realm id.
            // https://w3c.github.io/webdriver-bidi/#get-a-realm
            // 2. If there is no realm with id realm id return error with error code no such frame
            // 3. Let realm be the realm with id realm id.
            // 4. Return success with data realm
            // NB: The realm is that of the active document of the navigable, if it has the id.
            return self
                .active_document_settings()
                .map(|(settings, _)| settings)
                .filter(|settings| realm_id(settings) == id)
                .ok_or_else(|| self.fail(ErrorCode::NoSuchFrame, "Realm not found"));
        }

        Err(self.invalid_argument("Parameter 'target' must be a context or realm target"))
    }

    /// https://w3c.github.io/webdriver-bidi/#command-script-evaluate
    fn evaluate(&self, params: &JsonObject) -> Result<(), Failed> {
        let source = self.get_string(params, "expression")?;

        // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of
        //    command parameters.
        let settings = self.get_a_realm_from_a_target(params)?;

        // 2. Let realm id be realm's realm id.
        // 3. Let environment settings be the environment settings object whose realm execution context's Realm
        //    component is realm.
        let environment_settings = &settings;

        // 4. Let source be the value of the expression field of command parameters.
        // 5. Let await promise be the value of the awaitPromise field of command parameters.
        let await_promise = self.get_bool(params, "awaitPromise")?;

        // 6. Let serialization options be the value of the serializationOptions field of command parameters, if
        //    present, or otherwise a map matching the script.SerializationOptions production with the fields set to
        //    their default values.
        let serialization_options = self.get_serialization_options(params)?;

        // 7. Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
        //    otherwise.
        let result_ownership = self.get_result_ownership(params)?;

        let user_activation = self.get_optional_bool(params, "userActivation", false)?;

        // 8. Let options be the default script fetch options.
        // 9. Let base URL be the API base URL of environment settings.
        // 10. Let bypassDisabledScripting be true.
        // 11. Let script be the result of create a classic script with source, environment settings, base URL, options
        //     and bypassDisabledScripting.
        let script = create_script(self.vm, utf16_string_of_utf8(Span::new(source)), environment_settings);

        // 12. If command parameters["userActivation"] is true, run activation notification steps.
        if user_activation {
            // SAFETY: The settings object is live.
            unsafe { web_bidi_run_activation_notification_steps(settings.as_ptr()) };
        }

        // 13. Prepare to run script with environment settings.
        // 14. Set evaluation status to ScriptEvaluation(script's record).
        // 16. Clean up after running script with environment settings.
        // NB: Running the script prepares to run it and cleans up after running it.
        let evaluation_status = run_a_classic_script(self.vm, script.non_null(), true, None);

        // 15. If evaluation status.[[Type]] is normal, await promise is true, and IsPromise(evaluation status.[[Value]]):
        //     1. Set evaluation status to Await(evaluation status.[[Value]]).
        // 17. If evaluation status.[[Type]] is throw:
        //     1. Let exception details be the result of get exception details with realm, evaluation status, result
        //        ownership and session.
        //     2. Return a new map matching the script.EvaluationResultException production, with the realm field set
        //        to realm id, and the exceptionDetails field set to exception details.
        // 18. Assert: evaluation status.[[Type]] is normal.
        // 19. Let result be the result of serialize as a remote value with evaluation status.[[Value]], serialization
        //     options, result ownership, a new map as serialization internal map, realm and session.
        // 20. Return a new map matching the script.EvaluationResultSuccess production, with the with the realm field
        //     set to realm id, and the result field set to result.
        complete_evaluation(
            self.vm,
            &settings,
            evaluation_status,
            await_promise,
            serialization_options,
            result_ownership,
            self.on_complete,
        );
        Ok(())
    }

    /// https://w3c.github.io/webdriver-bidi/#command-script-callFunction
    fn call_function(&self, params: &JsonObject) -> Result<(), Failed> {
        let vm = self.vm;
        let function_declaration = self.get_string(params, "functionDeclaration")?;
        let await_promise = self.get_bool(params, "awaitPromise")?;

        // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of
        //    command parameters.
        let settings = self.get_a_realm_from_a_target(params)?;

        // 2. Let realm id be realm's realm id.
        // 3. Let environment settings be the environment settings object whose realm execution context's Realm
        //    component is realm.
        let environment_settings = &settings;
        let realm = settings.realm();

        // 4. Let command arguments be the value of the arguments field of command parameters.
        // 5. Let deserialized arguments be an empty list.
        // 6. If command arguments is not null, set deserialized arguments to the result of trying to deserialize
        //    arguments given realm, command arguments and session.
        if params
            .get("arguments")
            .is_some_and(|arguments| !matches!(arguments, Json::Array(_)))
        {
            return Err(self.invalid_argument("Parameter 'arguments' must be a list"));
        }
        let deserializer = Deserializer::new(vm, &settings, self.error);
        let deserialized_arguments = MarkedVec::new(vm);
        let this_object = with_temporary_execution_context(realm, || {
            // https://w3c.github.io/webdriver-bidi/#deserialize-arguments
            if let Some(Json::Array(command_arguments)) = params.get("arguments") {
                for serialized_argument in command_arguments {
                    deserialized_arguments.push(deserializer.deserialize_local_value(serialized_argument)?);
                }
            }

            // 7. Let this parameter be the value of the this field of command parameters.
            // 8. Let this object be null.
            // 9. If this parameter is not null, set this object to the result of trying to deserialize local value
            //    given this parameter, realm and session.
            params.get("this").map_or(Ok(Value::NULL), |this_parameter| {
                deserializer.deserialize_local_value(this_parameter)
            })
        })?;
        let this_object = Root::new(vm, this_object);

        // 10. Let function declaration be the value of the functionDeclaration field of command parameters.
        // 11. Let await promise be the value of the awaitPromise field of command parameters.

        // 12. Let serialization options be the value of the serializationOptions field of command parameters, if
        //     present, or otherwise a map matching the script.SerializationOptions production with the fields set to
        //     their default values.
        let serialization_options = self.get_serialization_options(params)?;

        // 13. Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
        //     otherwise.
        let result_ownership = self.get_result_ownership(params)?;

        let user_activation = self.get_optional_bool(params, "userActivation", false)?;

        // 14. Let base URL be the API base URL of environment settings.
        // 15. Let options be the default script fetch options.
        // 16. Let function body evaluation status be the result of evaluate function body with function declaration,
        //     environment settings, base URL, and options.
        let function_script = create_function_body_script(vm, function_declaration, environment_settings);
        let on_complete = self.on_complete;

        with_temporary_execution_context(realm, || {
            // NB: Running the script prepares to run it and cleans up after running it.
            let function_body_evaluation_status = run_a_classic_script(vm, function_script.non_null(), true, None);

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
                        evaluation_result_exception(vm, &settings, exception.value(), result_ownership)
                            .append_to(builder);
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
                complete_command_with_error(
                    on_complete,
                    ErrorCode::InvalidArgument,
                    "Function declaration is not a function",
                );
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
            let evaluation_status = call(
                vm,
                function_object.value(),
                this_object.value(),
                &deserialized_arguments.values(),
            );

            // 23. If evaluation status.[[Type]] is normal, and await promise is true, and IsPromise(evaluation
            //     status.[[Value]]):
            //     1. Set evaluation status to Await(evaluation status.[[Value]]).
            // 24. Clean up after running script with environment settings.
            clean_up_after_running_script(vm, &settings);

            // 25. If evaluation status.[[Type]] is throw:
            //     1. Let exception details be the result of get exception details given realm, evaluation status,
            //        result ownership and session.
            //     2. Return a new map matching the script.EvaluationResultException production, with the
            //        exceptionDetails field set to exception details.
            // 26. Assert: evaluation status.[[Type]] is normal.
            // 27. Let result be the result of serialize as a remote value with evaluation status.[[Value]],
            //     serialization options, result ownership, a new map as serialization internal map, realm and session.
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
        Ok(())
    }

    /// https://w3c.github.io/webdriver-bidi/#command-script-disown
    fn disown(&self, params: &JsonObject) -> Result<(), Failed> {
        let handles = match params.get("handles") {
            Some(Json::Array(handles)) if handles.iter().all(|handle| matches!(handle, Json::String(_))) => handles,
            _ => return Err(self.invalid_argument("Parameter 'handles' must be a list of strings")),
        };

        // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of
        //    command parameters.
        let settings = self.get_a_realm_from_a_target(params)?;

        // 2. Let handles the value of the handles field of command parameters.
        // 3. For each handle id of handles:
        //     1. Let handle map be realm's handle object map
        //     2. If handle map contains handle id, remove handle id from the handle map.
        let id = realm_id(&settings);
        with_handle_object_maps(|maps| {
            if let Some(map) = maps.get_mut(&id) {
                for handle_id in handles {
                    if let Json::String(handle_id) = handle_id {
                        map.remove(handle_id);
                    }
                }
            }
        });

        // 4. Return success with data null.
        self.complete(&Json::Null);
        Ok(())
    }

    /// https://w3c.github.io/webdriver-bidi/#command-script-getRealms
    fn get_realms(&self, params: &JsonObject) {
        let type_ = params.get_string("type");

        // 1. Let environment settings be a list of all the environment settings objects that have their execution ready
        //    flag set.
        // 2. If command parameters contains context:
        //     1. Let navigable be the result of trying to get a navigable with command parameters["context"].
        //     2. Let document be navigable's active document.
        //     3. Let navigable environment settings be a list.
        //     4. For each settings of environment settings:
        //         1. If any of the following conditions hold:
        //            - The associated Document of settings' relevant global object is document
        //            - The global object specified by settings is a WorkerGlobalScope with document in its owner set
        //            Append settings to navigable environment settings.
        //     5. Set environment settings to navigable environment settings.
        // NB: The browser process asks the process hosting each navigable's active document for the realms of that
        //     document.
        // FIXME: Include the realms of workers.
        let environment_settings = self
            .active_document_settings()
            .and_then(|(settings, execution_ready)| execution_ready.then_some(settings));

        // 3. Let realms be a list.
        // 4. For each settings of environment settings:
        let realms = environment_settings
            .iter()
            .filter_map(|settings| {
                // 1. Let realm info be the result of get the realm info given settings.
                // 2. If command parameters contains type and realm info["type"] is not equal to command
                //    parameters["type"] then continue.
                // 3. If realm info is not null, append realm info to realms.
                get_the_realm_info(settings)
                    .filter(|realm_info| type_.is_none_or(|type_| realm_info.get_string("type") == Some(type_)))
                    .map(Json::Object)
            })
            .collect();

        // 5. Let body be a map matching the script.GetRealmsResult production, with the realms field set to realms.
        let mut body = JsonObject::default();
        body.set("realms", Json::Array(realms));

        // 6. Return success with data body.
        self.complete(&Json::Object(body));
    }

    /// https://w3c.github.io/webdriver-bidi/#command-browsingContext-locateNodes
    fn locate_nodes(&self, params: &JsonObject) -> Result<(), Failed> {
        // 1. Let navigable id be command parameters["context"].
        // 2. Let navigable be the result of trying to get a navigable with navigable id.
        // 3. Assert: navigable is not null.
        let Some((settings, _)) = self.active_document_settings() else {
            return Err(self.fail(ErrorCode::NoSuchFrame, "Browsing context not found"));
        };

        // 4. Let realm be the result of trying to get a realm from a navigable with navigable id of navigable and null.
        let result =
            with_temporary_execution_context(settings.realm(), || self.locate_nodes_in_realm(params, &settings))?;
        self.complete(&result);
        Ok(())
    }

    fn locate_nodes_in_realm(
        &self,
        params: &JsonObject,
        settings: &CppEnvironmentSettingsObject,
    ) -> Result<Json, Failed> {
        // 5. Let locator be command parameters["locator"].
        let Some(locator) = params.get_object("locator") else {
            return Err(self.invalid_argument("Parameter 'locator' must be an object"));
        };

        // 6. If command parameters contains "startNodes", let start nodes parameter be command parameters["startNodes"].
        //    Otherwise let start nodes parameter be null.
        let invalid_start_nodes =
            || self.invalid_argument("Parameter 'startNodes' must be a non-empty list of shared references");
        let start_nodes_parameter = match params.get("startNodes") {
            None => None,
            Some(Json::Array(start_nodes)) if !start_nodes.is_empty() => Some(start_nodes),
            Some(_) => return Err(invalid_start_nodes()),
        };

        // 7. If command parameters contains "maxNodeCount", let maximum returned node count be
        //    command parameters["maxNodeCount"]. Otherwise, let maximum returned node count be null.
        let maximum_returned_node_count = params
            .get("maxNodeCount")
            .map(|count| {
                as_js_uint(count)
                    .filter(|count| *count >= 1)
                    .and_then(|count| usize::try_from(count).ok())
                    .ok_or_else(|| self.invalid_argument("Parameter 'maxNodeCount' must be an integer greater than 0"))
            })
            .transpose()?;

        // NB: The serialization options are checked before any node is located.
        // 14. If command parameters contains "serializationOptions", let serialization options be
        //     command parameters["serializationOptions"]. Otherwise, let serialization options be a map matching the
        //     script.SerializationOptions production with the fields set to their default values.
        let serialization_options = self.get_serialization_options(params)?;

        // 8. Let context nodes be an empty list.
        let context_nodes = MarkedVec::new(self.vm);

        // 9. If start nodes parameter is null, append the navigable's active document to context nodes. Otherwise, for
        //    each serialized start node in start nodes parameter:
        let Some(start_nodes_parameter) = start_nodes_parameter else {
            // SAFETY: The realm of a document's settings object is a window realm, with a live associated Document.
            context_nodes
                .push(unsafe { DomNode::from_ptr(realm_window_associated_document(settings.realm())) }.unwrap());
            return self.locate_nodes_from(
                locator,
                None,
                &context_nodes,
                maximum_returned_node_count,
                settings,
                serialization_options,
            );
        };
        for serialized_start_node in start_nodes_parameter {
            // script.SharedReference = { sharedId: script.SharedId, ? handle: script.Handle, Extensible }
            let Json::Object(serialized_start_node) = serialized_start_node else {
                return Err(invalid_start_nodes());
            };
            let Some(shared_id) = serialized_start_node.get_string("sharedId") else {
                return Err(invalid_start_nodes());
            };
            if serialized_start_node
                .get("handle")
                .is_some_and(|handle| !matches!(handle, Json::String(_)))
            {
                return Err(invalid_start_nodes());
            }

            // 1. Let start node be the result of trying to deserialize shared reference given serialized start node,
            //    realm and session.
            let start_node = deserialize_shared_reference(self.vm, settings, shared_id).map_err(|error| {
                error.set_in(self.error);
                Failed
            })?;

            // 2. Append start node to context nodes.
            // INTEROP: A start node is a node that can have element children: an element, a document, or a document
            //          fragment.
            if !is_a(start_node, NodeClassId::Element)
                && !is_a(start_node, NodeClassId::Document)
                && !is_a(start_node, NodeClassId::DocumentFragment)
            {
                return Err(self.invalid_argument("A start node must be an element, a document or a document fragment"));
            }
            context_nodes.push(start_node);
        }
        self.locate_nodes_from(
            locator,
            Some(start_nodes_parameter),
            &context_nodes,
            maximum_returned_node_count,
            settings,
            serialization_options,
        )
    }

    fn locate_nodes_from(
        &self,
        locator: &JsonObject,
        start_nodes_parameter: Option<&Vec<Json>>,
        context_nodes: &MarkedVec<'_, DomNode>,
        maximum_returned_node_count: Option<usize>,
        settings: &CppEnvironmentSettingsObject,
        serialization_options: SerializationOptions,
    ) -> Result<Json, Failed> {
        // 10. Assert size of context nodes is greater than 0.
        assert!(!context_nodes.is_empty());

        // 11. Let type be locator["type"].
        let Some(type_) = locator.get_string("type") else {
            return Err(self.invalid_argument("The type of the locator must be a string"));
        };
        let string_value = || {
            locator
                .get_string("value")
                .ok_or_else(|| self.invalid_argument("The value of the locator must be a string"))
        };
        let object_value = || {
            locator
                .get_object("value")
                .ok_or_else(|| self.invalid_argument("The value of the locator must be an object"))
        };

        let result_nodes = MarkedVec::new(self.vm);
        let invalid_selector = |message| self.fail(ErrorCode::InvalidSelector, message);

        // 12. In the following list of conditions and associated steps, run the first set of steps for which the
        //     associated condition is true:
        match type_ {
            // -> type is the string "css"
            b"css" => {
                // 1. Let selector be locator["value"].
                let selector = utf16_string_of_utf8(Span::new(string_value()?));

                // 2. Let result nodes be a result of trying to locate nodes using css given navigable, context nodes,
                //    selector and maximum returned nodes.
                // https://w3c.github.io/webdriver-bidi/#locate-nodes-using-css
                // 1. Let returned nodes be an empty list.
                // 2. Let parse result be the result of parse a selector given selector.
                // 3. If parse result is failure, return error with error code invalid selector.
                // 4. For each context node of context nodes:
                'context_nodes: for context_node in marked_values(context_nodes) {
                    // 1. Let elements be the result of match a selector against a tree with parse result and
                    //    navigable’s active document root using scoping root context node.
                    // NB: This is what querySelectorAll() does with context node as this.
                    let Some(elements) = query_selector_all_nodes(self.vm, context_node, &selector) else {
                        return Err(invalid_selector("The selector is not a valid CSS selector"));
                    };

                    // 2. For each element in elements:
                    for element in marked_values(&elements) {
                        // 1. Append element to returned nodes.
                        result_nodes.push(element);

                        // 2. If maximum returned node count is not null and size of returned nodes is equal to
                        //    maximum returned node count, return success with data returned nodes.
                        if Some(result_nodes.len()) == maximum_returned_node_count {
                            break 'context_nodes;
                        }
                    }
                }

                // 5. Return success with data returned nodes.
            }
            // -> type is the string "xpath"
            b"xpath" => {
                // 1. Let selector be locator["value"].
                let selector = string_value()?;

                // 2. Let result nodes be a result of trying to locate nodes using xpath given navigable, context nodes,
                //    selector and maximum returned nodes.
                // https://w3c.github.io/webdriver-bidi/#locate-nodes-using-xpath
                // 1. Let returned nodes be an empty list.
                // 2. For each context node of context nodes:
                'context_nodes: for context_node in marked_values(context_nodes) {
                    // 1. Let evaluate result be the result of calling evaluate on navigable's active document, with
                    //    arguments selector, context node, null, ORDERED_NODE_SNAPSHOT_TYPE, and null. If this throws a
                    //    "SyntaxError" DOMException, return error with error code invalid selector; otherwise, if this
                    //    throws any other exception return error with error code unknown error.
                    // NB: A prefix has no namespace without a resolver, which throws a "NamespaceError" DOMException.
                    let expression = match Expression::compile_wtf8(selector, |_| Err(())) {
                        Ok(expression) => expression,
                        Err(CompileError::Syntax(_)) => {
                            return Err(invalid_selector("The selector is not a valid XPath expression"));
                        }
                        Err(CompileError::Prefix(..)) => {
                            return Err(self.fail(ErrorCode::UnknownError, "Unable to evaluate the XPath expression"));
                        }
                    };
                    // SAFETY: The context node is live, and its tree keeps the nodes of the outcome alive while they
                    //         are pushed to the marked list.
                    let nodes = match unsafe { expression.evaluate(context_node.cell(), ORDERED_NODE_SNAPSHOT_TYPE) } {
                        Ok(Outcome::Nodes { nodes, .. }) => nodes,
                        Ok(_) => unreachable!("a node result type selects nodes"),
                        Err(EvaluateError::NotANodeSet) => {
                            return Err(invalid_selector("The selector is not a valid XPath expression"));
                        }
                        Err(_) => {
                            return Err(self.fail(ErrorCode::UnknownError, "Unable to evaluate the XPath expression"));
                        }
                    };

                    // 2. Let index be 0.
                    // 3. Let length be the result of getting the snapshotLength property from evaluate result.
                    // 4. Repeat, while index is less than length:
                    for node in nodes {
                        // 1. Let node be the result of calling snapshotItem with evaluate result as this and index as
                        //    the argument.
                        // 2. Append node to returned nodes.
                        // SAFETY: See above.
                        result_nodes.push(DomNode::from(unsafe { node.as_ref() }));

                        // 3. If maximum returned node count not null and size of returned nodes is equal to maximum
                        //    returned node count, return success with data returned nodes.
                        if Some(result_nodes.len()) == maximum_returned_node_count {
                            break 'context_nodes;
                        }

                        // 4. Set index to index + 1.
                    }
                }

                // 3. Return success with data returned nodes.
            }
            // -> type is the string "innerText"
            b"innerText" => {
                // 1. Let selector be locator["value"].
                let selector = string_value()?;

                // 2. If locator contains maxDepth, let max depth be locator["maxDepth"]. Otherwise, let max depth be
                //    null.
                let max_depth = locator
                    .get("maxDepth")
                    .map(|max_depth| {
                        as_js_uint(max_depth).ok_or_else(|| {
                            self.invalid_argument("The maxDepth of the locator must be an unsigned integer")
                        })
                    })
                    .transpose()?;

                // 3. If locator contains ignoreCase, let ignore case be locator["ignoreCase"]. Otherwise, let ignore
                //    case be false.
                let ignore_case = match locator.get("ignoreCase") {
                    None => false,
                    Some(Json::Boolean(ignore_case)) => *ignore_case,
                    Some(_) => return Err(self.invalid_argument("The ignoreCase of the locator must be a boolean")),
                };

                // 4. If locator contains matchType, let match type be locator["matchType"]. Otherwise, let match type
                //    be "full".
                let match_type = match locator.get("matchType") {
                    None => MatchType::Full,
                    Some(Json::String(match_type)) if match_type == b"full" => MatchType::Full,
                    Some(Json::String(match_type)) if match_type == b"partial" => MatchType::Partial,
                    Some(_) => {
                        return Err(
                            self.invalid_argument("The matchType of the locator must be \"full\" or \"partial\"")
                        );
                    }
                };

                // 5. Let result nodes be a result of trying to locate nodes using inner text given context nodes,
                //    selector, max depth, match type, ignore case and maximum returned node count.
                // https://w3c.github.io/webdriver-bidi/#locate-nodes-using-inner-text
                // 1. If selector is the empty string, return error with error code invalid selector.
                if selector.is_empty() {
                    return Err(invalid_selector("The inner text selector is empty"));
                }

                // 3. If ignore case is false, let search text be selector. Otherwise, let search text be the result of
                //    toUppercase with selector according to the Unicode Default Case Conversion algorithm.
                let search = InnerTextSearch {
                    vm: self.vm,
                    text: if ignore_case {
                        wtf8_to_uppercase(selector)
                    } else {
                        selector.to_vec()
                    },
                    match_type,
                    ignore_case,
                    maximum_returned_node_count,
                };
                search.locate_nodes(context_nodes, max_depth, &result_nodes);
            }
            // -> type is the string "accessibility"
            b"accessibility" => {
                // 1. Let selector be locator["value"].
                let selector = object_value()?;
                let string_selector = |name, message| match selector.get(name) {
                    None => Ok(None),
                    Some(Json::String(string)) => Ok(Some(string.as_slice())),
                    Some(_) => Err(self.invalid_argument(message)),
                };
                let role_selector = string_selector("role", "The role of the locator must be a string")?;
                let name_selector = string_selector("name", "The name of the locator must be a string")?;

                // 2. Let result nodes be locate nodes using accessibility attributes given context nodes, selector, and
                //    maximum returned node count.
                // https://w3c.github.io/webdriver-bidi/#locate-nodes-using-accessibility-attributes
                // 1. If selector does not contain "role" and selector does not contain "name", return error with error
                //    code invalid selector.
                if role_selector.is_none() && name_selector.is_none() {
                    return Err(invalid_selector(
                        "The accessibility locator has neither a role nor a name",
                    ));
                }

                // 2. Return the result of collect nodes using accessibility attributes with context nodes, selector,
                //    maximum returned node count, and null.
                collect_nodes_using_accessibility_attributes(
                    self.vm,
                    context_nodes,
                    &[role_selector, name_selector]
                        .map(|selector| selector.map(|selector| utf16_string_of_utf8(Span::new(selector)))),
                    maximum_returned_node_count,
                    &result_nodes,
                );
            }
            // -> type is the string "context"
            b"context" => {
                // 1. If start nodes parameter is not null, return error with error code "invalid argument".
                if start_nodes_parameter.is_some() {
                    return Err(self.invalid_argument("A context locator does not take start nodes"));
                }

                // 2. Let selector be locator["value"].
                // 3. Let context id be selector["context"].
                let Some(context_id) = object_value()?.get_string("context") else {
                    return Err(self.invalid_argument("The context of the locator must be a string"));
                };

                // 4. Let child navigable be the result of trying to get a navigable with context id.
                // 5. If child navigable's parent is not navigable, return error with error code "invalid argument".
                // 6. Let result nodes be locate the container element given child navigable.
                // NB: The children of the navigable are the navigables of the navigable containers in its active
                //     document. The containers of the child navigables can be in shadow trees.
                let document = context_nodes.get(0).expect("the context nodes are the document");
                // SAFETY: The container is pushed to the marked list before anything else calls into C++, which only
                //         reads the live nodes the walk gives it, and the context outlives each call.
                let container = unsafe {
                    dom_bindings::find_shadow_including_descendant(on_main_thread(self.vm), document.cell(), |node| {
                        string_given_by_cpp(|context, steps| {
                            web_bidi_content_navigable_id(NonNull::from(node.cell()).as_ptr().cast(), context, steps);
                        })
                        .is_some_and(|id| id == context_id)
                    })
                };
                let Some(container) = container else {
                    return Err(
                        self.invalid_argument("The context of the locator is not a child of the browsing context")
                    );
                };

                // https://w3c.github.io/webdriver-bidi/#locate-the-container-element
                // 1. Let returned nodes be an empty list.
                // 2. If navigable's container is not null, append navigable's container to returned nodes.
                // 3. Return returned nodes.
                result_nodes.push(node_of(container));

                // 7. Assert: For each node in result nodes, node's node navigable is navigable.
            }
            _ => return Err(self.invalid_argument("Unknown locator type")),
        }

        // 13. Assert: maximum returned node count is null or size of result nodes is less than or equal to maximum
        //     returned node count.
        assert!(maximum_returned_node_count.is_none_or(|count| result_nodes.len() <= count));

        // 15. Let result ownership be "none".
        // 16. Let serialized nodes be an empty list.
        // 17. For each result node in result nodes:
        let serialized_nodes = marked_values(&result_nodes)
            .map(|result_node| {
                // 1. Let serialized node be the result of serialize as a remote value with result node, serialization
                //    options, result ownership, a new map as serialization internal map, realm and session.
                // 2. Append serialized node to serialized nodes.
                let value = Root::new(
                    self.vm,
                    Value::from_object(wrap_node_in_realm(settings.realm(), result_node.cell())),
                );
                Serializer::serialize(
                    self.vm,
                    settings,
                    value.value(),
                    serialization_options,
                    ResultOwnership::None,
                )
            })
            .collect();

        // 18. Let result be a map matching the browsingContext.LocateNodesResult production, with the nodes field set
        //     serialized nodes.
        let mut result = JsonObject::default();
        result.set("nodes", Json::Array(serialized_nodes));

        // 19. Return success with data result.
        Ok(Json::Object(result))
    }
}

/// The values of the marked list, which keeps them alive.
pub(crate) fn marked_values<'a, T: Trace + Clone + 'static>(
    list: &'a MarkedVec<'_, T>,
) -> impl Iterator<Item = T> + 'a {
    (0..list.len()).map_while(|index| list.get(index))
}

/// Whether the node is of the class, or of one that descends from it.
pub(crate) fn is_a(node: DomNode, class: NodeClassId) -> bool {
    // SAFETY: A DomNode holds a live node, which starts with its wrappable prefix.
    unsafe { dom_bindings::node_class_id_of_wrappable(NonNull::from(node.cell()).cast()) }.is_a(class)
}

/// The children of the node that are elements, as the children of a node are for locating nodes.
fn element_children(vm: &Vm, node: DomNode) -> MarkedVec<'_, DomNode> {
    let children = MarkedVec::new(vm);
    let mut child = dom_bindings::tree_link(on_main_thread(vm), node.cell(), TreeLink::FirstChild);
    while let Some(current) = child {
        if is_a(node_of(current), NodeClassId::Element) {
            children.push(node_of(current));
        }
        child = dom_bindings::tree_link(on_main_thread(vm), current.cell(), TreeLink::NextSibling);
    }
    children
}

/// https://w3c.github.io/webdriver-bidi/#locate-nodes-using-inner-text
#[derive(Clone, Copy, PartialEq, Eq)]
enum MatchType {
    Full,
    Partial,
}

/// The parameters of locate nodes using inner text that stay the same for the children of a node.
struct InnerTextSearch<'a> {
    vm: &'a Vm,
    text: Vec<u8>,
    match_type: MatchType,
    ignore_case: bool,
    maximum_returned_node_count: Option<usize>,
}

impl InnerTextSearch<'_> {
    /// https://w3c.github.io/webdriver-bidi/#locate-nodes-using-inner-text
    /// NB: Steps 1 and 3 run once, for the first call, and the returned nodes are appended to the list.
    fn locate_nodes(
        &self,
        context_nodes: &MarkedVec<'_, DomNode>,
        max_depth: Option<u64>,
        returned: &MarkedVec<'_, DomNode>,
    ) {
        // 2. Let returned nodes be an empty list.
        let returned_nodes = MarkedVec::new(self.vm);

        // 4. For each context node in context nodes:
        for context_node in marked_values(context_nodes) {
            // 1. If context node implements Document or DocumentFragment:
            if is_a(context_node, NodeClassId::Document) || is_a(context_node, NodeClassId::DocumentFragment) {
                // 1. Let child nodes be an empty list.
                // 2. For each node child in the children of context node.
                //     1. Append child to child nodes.
                // 3. Extend returned nodes with the result of trying to locate nodes using inner text with child nodes,
                //    selector, max depth, match type, ignore case, and maximum returned node count.
                self.locate_nodes(&element_children(self.vm, context_node), max_depth, &returned_nodes);
            }

            // 2. If context node does not implement HTMLElement then continue.
            if !is_a(context_node, NodeClassId::HTMLElement) {
                continue;
            }

            // 3. Let node inner text be the result of calling the innerText getter steps with context node as the this
            //    value.
            let Ok(node_inner_text) = get_the_text(&context_node) else {
                unreachable!("getting the text of an element does not throw");
            };
            let node_inner_text = Utf16View::of_string(&node_inner_text).to_wtf8();

            // 4. If ignore case is false, let node text be node inner text. Otherwise, let node text be the result of
            //    toUppercase with node inner text according to the Unicode Default Case Conversion algorithm.
            let node_text = if self.ignore_case {
                wtf8_to_uppercase(&node_inner_text)
            } else {
                node_inner_text
            };

            // 5. If search text is a code point substring of node text, perform the following steps:
            if !wtf8_contains(&node_text, &self.text) {
                continue;
            }

            // 1. Let child nodes be an empty list and, for each node child in the children of context node:
            //     1. Append child to child nodes.
            let child_nodes = element_children(self.vm, context_node);

            // 2. If size of child nodes is equal to 0 or max depth is equal to 0, perform the following steps:
            if child_nodes.is_empty() || max_depth == Some(0) {
                // 1. If match type is "full" and node text is search text, append context node to returned nodes.
                // 2. Otherwise, if match type is "partial", append context node to returned nodes.
                if self.match_type == MatchType::Partial || node_text == self.text {
                    returned_nodes.push(context_node);
                }
            }
            // 3. Otherwise, perform the following steps:
            else {
                // 1. Let child max depth be null if max depth is null, or max depth - 1 otherwise.
                // 2. Let child node matches be the result of locate nodes using inner text with child nodes, selector,
                //    child max depth, match type, ignore case, and maximum returned node count.
                let child_node_matches = MarkedVec::new(self.vm);
                self.locate_nodes(
                    &child_nodes,
                    max_depth.map(|max_depth| max_depth - 1),
                    &child_node_matches,
                );

                // 3. If size of child node matches is equal to 0 and match type is "partial", append context node to
                //    returned nodes. Otherwise, extend returned nodes with child node matches.
                if child_node_matches.is_empty() && self.match_type == MatchType::Partial {
                    returned_nodes.push(context_node);
                } else {
                    marked_values(&child_node_matches).for_each(|node| returned_nodes.push(node));
                }
            }
        }

        // 5. If maximum returned node count is not null, remove all entries in returned nodes with an index greater than
        //    or equal to maximum returned node count.
        // 6. Return success with data returned nodes.
        marked_values(&returned_nodes)
            .take(self.maximum_returned_node_count.unwrap_or(usize::MAX))
            .for_each(|node| returned.push(node));
    }
}

/// https://w3c.github.io/webdriver-bidi/#collect-nodes-using-accessibility-attributes
/// NB: The selector is the role and the name, where given.
fn collect_nodes_using_accessibility_attributes(
    vm: &Vm,
    context_nodes: &MarkedVec<'_, DomNode>,
    selector: &[Option<Utf16String>; 2],
    maximum_returned_node_count: Option<usize>,
    returned_nodes: &MarkedVec<'_, DomNode>,
) {
    // 1. If returned nodes is null:
    //     1. Set returned nodes to an empty list.

    // 2. For each context node in context nodes:
    for context_node in marked_values(context_nodes) {
        // 1. Let match be true.
        // 2. If context node implements Element:
        //     1. If selector contains "role":
        //         1. Let role be the computed role of context node.
        //         2. If selector["role"] is not role:
        //             1. Set match to false.
        //     2. If selector contains "name":
        //         1. Let name be the accessible name of context node.
        //         2. If selector["name"] is not name:
        //             1. Set match to false.
        // 3. Otherwise, set match to false.
        let is_match = is_a(context_node, NodeClassId::Element)
            && selector.iter().zip([false, true]).all(|(selector, name)| {
                selector.as_ref().is_none_or(|selector| {
                    let element = context_node.cell();
                    if name {
                        dom_bindings::accessible_name(on_main_thread(vm), element) == *selector
                    } else {
                        dom_bindings::computed_role(on_main_thread(vm), element)
                            .is_some_and(|role| Utf16String::from_ascii(role.as_bytes()) == *selector)
                    }
                })
            });

        // 4. If match is true:
        if is_match {
            // 1. If maximum returned node count is not null and size of returned nodes is equal to maximum returned
            //    node count, break.
            if Some(returned_nodes.len()) == maximum_returned_node_count {
                break;
            }

            // 2. Append context node to returned nodes.
            returned_nodes.push(context_node);
        }

        // 5. Let child nodes be an empty list and, for each node child in the children of context node:
        //     1. If child implements Element, append child to child nodes.
        // 6. Try to collect nodes using accessibility attributes with child nodes, selector, maximum returned node
        //    count, and returned nodes.
        let child_nodes = element_children(vm, context_node);
        collect_nodes_using_accessibility_attributes(
            vm,
            &child_nodes,
            selector,
            maximum_returned_node_count,
            returned_nodes,
        );
    }

    // 3. Return returned nodes.
}

/// The classic script of the source, which WebDriver BiDi creates with the default script fetch options and the API
/// base URL of the environment settings, bypassing disabled scripting.
fn create_script(vm: &Vm, source: Utf16String, environment_settings: &CppEnvironmentSettingsObject) -> CppCell {
    create_a_classic_script(
        vm,
        Utf16String::default(),
        source,
        environment_settings,
        environment_settings.api_base_url(),
        ScriptFetchOptions::default(),
        false,
        1,
        false,
        None,
    )
}

/// https://w3c.github.io/webdriver-bidi/#evaluate-function-body
/// NB: Steps 1 to 3, which create the script that is evaluated.
fn create_function_body_script(
    vm: &Vm,
    function_declaration: &[u8],
    environment_settings: &CppEnvironmentSettingsObject,
) -> CppCell {
    // 1. Let bypassDisabledScripting be true.
    // 2. Let parenthesized function declaration be concatenate «"(", function declaration, ")"»
    let mut parenthesized_function_declaration = b"(".to_vec();
    parenthesized_function_declaration.extend_from_slice(function_declaration);
    parenthesized_function_declaration.push(b')');

    // 3. Let function script be the result of create a classic script with parenthesized function declaration,
    //    environment settings, base URL, options and bypassDisabledScripting.
    create_script(
        vm,
        utf16_string_of_utf8(Span::new(&parenthesized_function_declaration)),
        environment_settings,
    )
}

/// Runs the command of the method, given its parameters that C++ lends, which completes it with the completion steps
/// or returns false with the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_run_command(
    error: &ErrorSlot,
    navigable: &LentCppCell<cpp_class::Cell>,
    method: Span<'_, u8>,
    params: Span<'_, JsonNode<'_>>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) -> bool {
    let Json::Object(params) = Json::of_nodes(&mut params.as_slice().iter()) else {
        unreachable!("the command parameters are an object");
    };
    let command = Command {
        vm: navigable.vm(),
        navigable: NonNull::from(navigable).as_ptr().cast(),
        error,
        on_complete: NonNull::from(on_complete).as_ptr().cast(),
    };
    let result = match method.as_slice() {
        b"script.evaluate" => command.evaluate(&params),
        b"script.callFunction" => command.call_function(&params),
        b"script.disown" => command.disown(&params),
        b"script.getRealms" => {
            command.get_realms(&params);
            Ok(())
        }
        b"browsingContext.locateNodes" => command.locate_nodes(&params),
        _ => unreachable!("C++ runs only the commands that this implements"),
    };
    result.is_ok()
}

/// NB: The realm of the settings object, whose document is active in its navigable, is ready for scripts to run.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_realm_is_ready(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    emit_realm_created: bool,
) {
    let vm = settings.vm();
    let environment_settings = CppEnvironmentSettingsObject::from_lent(settings);

    // https://w3c.github.io/webdriver-bidi/#event-script-realmCreated
    if emit_realm_created {
        // 1. Let environment settings be the newly created environment settings object.
        // 2. Let realm info be the result of get the realm info given environment settings.
        // 3. If realm info is null, return.
        // 4. Let related navigables be the result of get related navigables given environment settings.
        // 5. Let body be a map matching the script.RealmCreated production, with the params field set to realm info.
        // 6. For each session in the set of sessions for which an event is enabled given "script.realmCreated" and
        //    related navigables:
        //     1. Emit an event with session and body.
        if let Some(realm_info) = get_the_realm_info(&environment_settings) {
            emit_event(&environment_settings, "script.realmCreated", || {
                Json::Object(realm_info)
            });
        }
    }

    run_webdriver_bidi_preload_scripts(vm, &environment_settings);
}

/// https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
fn run_webdriver_bidi_preload_scripts(vm: &Vm, environment_settings: &CppEnvironmentSettingsObject) {
    // NB: The preload scripts may spin the event loop, which may replace the session state, so they are copied.
    let Json::Array(preload_scripts) = Json::lent_by_cpp(|context, steps| {
        // SAFETY: The context outlives the call.
        unsafe { web_bidi_lend_preload_scripts(context, steps) };
    }) else {
        unreachable!("the preload scripts are an array");
    };
    if preload_scripts.is_empty() {
        return;
    }

    // 1. Let document be environment settings' relevant global object's associated Document.
    // 2. Let navigable be document's navigable.
    if window_navigable_id(environment_settings, false).is_none() {
        return;
    }

    // 3. Let user context be navigable's associated user context.
    // 4. Let user context id be user context's user context id.
    let user_context_id = Json::string(DEFAULT_USER_CONTEXT_ID);

    // 5. For each session in active BiDi sessions:
    //     1. For each preload script in session's preload script map's values:
    for preload_script in &preload_scripts {
        let Json::Object(preload_script) = preload_script else {
            continue;
        };

        // 1. If preload script's user contexts's size is not zero:
        //     1. If preload script's user contexts does not contain user context id, continue.
        if let Some(Json::Array(user_contexts)) = preload_script.get("userContexts")
            && !user_contexts.is_empty()
            && !user_contexts
                .iter()
                .any(|user_context| json_equals(user_context, &user_context_id))
        {
            continue;
        }

        // 2. If preload script's contexts is not null:
        if let Some(Json::Array(contexts)) = preload_script.get("contexts") {
            // 1. Let navigable id be navigable’s top-level traversable's id.
            let top_level_traversable_id =
                Json::String(window_navigable_id(environment_settings, true).unwrap_or_default());

            // 2. If preload script's contexts does not contain navigable id, continue.
            if !contexts
                .iter()
                .any(|context| json_equals(context, &top_level_traversable_id))
            {
                continue;
            }
        }

        // 3. If preload script's sandbox is not null, let realm be get or create a sandbox realm with preload script's
        //    sandbox and navigable. Otherwise let realm be environment settings' realm execution context's Realm
        //    component.
        // FIXME: Implement sandbox realms.
        if preload_script.get("sandbox").is_some() {
            continue;
        }

        run_preload_script(
            vm,
            environment_settings,
            preload_script.get_string("functionDeclaration").unwrap_or_default(),
            preload_script.get("arguments"),
        );
    }
}

fn json_equals(json: &Json, other: &Json) -> bool {
    match (json, other) {
        (Json::String(string), Json::String(other)) => string == other,
        _ => false,
    }
}

/// Steps 4 to 18 of running the WebDriver BiDi preload scripts for one preload script, given its function declaration
/// and its arguments, https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
fn run_preload_script(
    vm: &Vm,
    environment_settings: &CppEnvironmentSettingsObject,
    function_declaration: &[u8],
    arguments: Option<&Json>,
) {
    let realm = environment_settings.realm();

    // 8. Let base URL be the API base URL of environment settings.
    // 9. Let options be the default script fetch options.
    // 10. Let function declaration be preload script's function declaration.
    // 11. Let function body evaluation status be the result of evaluate function body with function declaration,
    //     environment settings, base URL, and options.
    let function_script = create_function_body_script(vm, function_declaration, environment_settings);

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
        if let Some(Json::Array(arguments)) = arguments {
            for argument in arguments {
                // 1. Let channel be create a channel with session, realm and argument.
                // 2. Append channel to deserialized arguments.
                if let Json::Object(argument) = argument {
                    deserialized_arguments.push(create_a_channel(vm, realm, argument));
                }
            }
        }

        let function_body_evaluation_status = run_a_classic_script(vm, function_script.non_null(), true, None);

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
        prepare_to_run_script(vm, environment_settings);

        // 16. Set evaluation status to Call(function object, null, deserialized arguments).
        let evaluation_status = call(
            vm,
            function_object.value(),
            Value::NULL,
            &deserialized_arguments.values(),
        );

        // 17. Clean up after running script with environment settings.
        clean_up_after_running_script(vm, environment_settings);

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
            if !is_active("script.message") {
                return Ok(Value::UNDEFINED);
            }

            // 1. Let environment settings be the environment settings object whose realm execution context's Realm
            //    component is realm.
            // NB: The current realm is the realm of the channel's function.
            let environment_settings = current_settings_object(vm);

            // 2. Let related navigables be the result of get related navigables given environment settings.
            // 3. If event is enabled given session, "script.message" and related navigables:
            // NB: The browser process emits the event if some subscription enables it.
            emit_event(&environment_settings, "script.message", || {
                // 1. If channel properties contains "serializationOptions", let serialization options be the value of
                //    the serializationOptions field of channel properties. Otherwise let serialization options be a map
                //    matching the script.SerializationOptions production with the fields set to their default values.
                // 2. Let if channel properties contains "ownership", let ownership type be channel
                //    properties["ownership"]. Otherwise let ownership type be "none".
                // 3. Let data be the result of serialize as a remote value given message, serialization options,
                //    ownership type, a new map as serialization internal map and realm.
                let data = Serializer::serialize(
                    vm,
                    &environment_settings,
                    message.value(),
                    channel_properties.serialization_options,
                    channel_properties.ownership_type,
                );

                // 4. Let source be the get the source with realm.
                let source = get_the_source(&environment_settings);

                // 5. Let params be a map matching the script.MessageParameters production, with the channel field set
                //    to channel properties["channel"], the data field set to data, and the source field set to source.
                // 6. Let body be a map matching the script.Message production, with the params field set to params.
                // 7. Emit an event with session and body.
                let mut params = JsonObject::default();
                params.set("channel", Json::String(channel_properties.channel.clone()));
                params.set("data", data);
                params.set("source", source);
                Json::Object(params)
            });
            Ok(Value::UNDEFINED)
        },
        1,
        const { &PropertyKey::from_constant_string("") },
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
        let node = deserialize_shared_reference(self.vm, self.settings, shared_id).map_err(|error| {
            error.set_in(self.error);
            Failed
        })?;
        Ok(Value::from_object(wrap_node_in_realm(self.realm, node.cell())))
    }

    /// https://w3c.github.io/webdriver-bidi/#deserialize-remote-object-reference
    fn deserialize_remote_object_reference(&self, handle_id: &[u8]) -> Result<Value, Failed> {
        // 1. Let handle id be the value of the handle field of remote object reference.
        // 2. Let handle map be realm's handle object map
        // 3. If handle map does not contain handle id, then return error with error code no such handle.
        let realm_id = realm_id(self.settings);
        let target = with_handle_object_maps(|maps| {
            maps.get(&realm_id)
                .and_then(|map| map.get(handle_id))
                .map(CellRoot::cell)
        });
        let Some(target) = target else {
            return Err(self.fail(ErrorCode::NoSuchHandle, "Handle not found"));
        };

        // 4. Return success with data handle map[handle id].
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

/// The error reporting steps of log.entryAdded, for an exception that is not handled, given the settings object of
/// its realm, https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
pub(crate) fn error_reporting_steps(vm: &Vm, settings: &CppEnvironmentSettingsObject, exception: Value) {
    if !is_active("") {
        return;
    }

    // 1. If handled is true return.
    // NB: The caller only runs these steps for an error that is not handled.

    // 4. Let stack be the stack trace for an exception with the exception corresponding to the error being reported.
    let stack = stack_trace_for_an_exception(exception);

    // NB: The message of an error is its name and message, as the error's toString() gives them.
    let message = textual_description_of_an_exception(vm, exception);

    // 2. Let settings be script's settings object.
    emit_event(settings, "log.entryAdded", || {
        // 3. Let timestamp be a time value representing the current date and time in UTC.
        let timestamp = current_timestamp();

        // 5. Let source be the result of get the source given current Realm Record.
        let source = get_the_source(settings);

        // 6. Let entry be a map matching the log.JavascriptLogEntry production, with level set to "error", text set to
        //    message, source set to source, timestamp set to timestamp, and the stackTrace field set to stack.
        // 7. Let body be a map matching the log.EntryAdded production, with the params field set to entry.
        // 8. Let related navigables be the result of get related navigables given settings.
        // 9. For each session in active BiDi sessions:
        //     1. If event is enabled with session, "log.entryAdded" and related navigables, emit an event with session
        //        and body.
        //        Otherwise, buffer a log event with session, related browsing contexts, and body.
        // NB: WebDriver emits the event, or buffers it.
        let mut entry = JsonObject::default();
        entry.set("type", Json::string("javascript"));
        entry.set("level", Json::string("error"));
        entry.set("text", Json::String(message));
        entry.set("source", source);
        entry.set("timestamp", timestamp);
        entry.set("stackTrace", stack);
        Json::Object(entry)
    });
}

fn method_for_log_level(log_level: ConsoleLogLevel) -> &'static str {
    match log_level {
        ConsoleLogLevel::Assert => "assert",
        ConsoleLogLevel::Count => "count",
        ConsoleLogLevel::CountReset => "countReset",
        ConsoleLogLevel::Debug => "debug",
        ConsoleLogLevel::Dir => "dir",
        ConsoleLogLevel::DirXML => "dirxml",
        ConsoleLogLevel::Error => "error",
        ConsoleLogLevel::Group => "group",
        ConsoleLogLevel::GroupCollapsed => "groupCollapsed",
        ConsoleLogLevel::Info => "info",
        ConsoleLogLevel::Log => "log",
        ConsoleLogLevel::TimeEnd => "timeEnd",
        ConsoleLogLevel::TimeLog => "timeLog",
        ConsoleLogLevel::Table => "table",
        ConsoleLogLevel::Trace => "trace",
        ConsoleLogLevel::Warn => "warn",
    }
}

/// https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
/// NB: The console steps, which the VM runs before a client of a console prints what a console method gives it.
pub(crate) fn console_steps(
    vm: &Vm,
    console: Gc<Console>,
    log_level: ConsoleLogLevel,
    arguments: &ConsolePrinterArguments<'_>,
) {
    if !is_active("") {
        return;
    }

    let settings = settings_object_of_realm(vm, console.realm());
    let method = method_for_log_level(log_level);

    // NB: The console groups and traces give their label, which the console formatted from the arguments.
    let args = MarkedVec::new(vm);
    let mut trace_stack = None;
    match arguments {
        ConsolePrinterArguments::Group(group) => {
            args.push(Value::from_string(PrimitiveString::create(vm, group.label.clone())));
        }
        ConsolePrinterArguments::Trace(trace) => {
            if !trace.label.is_empty() {
                args.push(Value::from_string(PrimitiveString::create(vm, trace.label.clone())));
            }

            let call_frames = trace
                .stack
                .iter()
                .filter_map(|frame| {
                    let source_file = frame.source_file.as_ref()?;
                    let mut frame_info = JsonObject::default();
                    frame_info.set("columnNumber", Json::Integer(zero_based(frame.column)));
                    frame_info.set(
                        "functionName",
                        Json::String(Utf16View::of_string(&frame.function_name).to_wtf8()),
                    );
                    frame_info.set("lineNumber", Json::Integer(zero_based(frame.line)));
                    frame_info.set("url", Json::String(Utf16View::of_string(source_file).to_wtf8()));
                    Some(Json::Object(frame_info))
                })
                .collect();
            let mut stack = JsonObject::default();
            stack.set("callFrames", Json::Array(call_frames));
            trace_stack = Some(Json::Object(stack));
        }
        ConsolePrinterArguments::Values(values) => {
            for value in values.values().iter() {
                args.push(*value);
            }
        }
    }

    // 1. For each session in active BiDi sessions:
    emit_event(&settings, "log.entryAdded", || {
        // 1. If method is "error" or "assert", let level be "error". If method is "debug" or "trace" let level be
        //    "debug". If method is "warn", let level be "warn". Otherwise let level be "info".
        let level = match method {
            "error" | "assert" => "error",
            "debug" | "trace" => "debug",
            "warn" => "warn",
            _ => "info",
        };

        // 2. Let timestamp be a time value representing the current date and time in UTC.
        let timestamp = current_timestamp();

        // 3. Let text be an empty string.
        // 4. If Type(args[0]) is String, and args[0] contains a formatting specifier, let formatted args be
        //    Formatter(args). Otherwise let formatted args be args.
        // 5. For each arg in formatted args:
        // 6. Let realm be the realm id of the current Realm Record.
        // 7. Let serialized args be a new list.
        // 8. Let serialization options be a map matching the script.SerializationOptions production with the fields
        //    set to their default values.
        // 9. For each arg of args:
        let (text, serialized_args) = console_arguments(vm, &settings, &args);

        // 10. Let source be the result of get the source given current Realm Record.
        let source = get_the_source(&settings);

        // 11. Let stack be the current stack trace.
        // NB: A trace gives its own stack.
        let stack = trace_stack.unwrap_or_else(|| current_stack_trace(vm));

        // 12. Let entry be a map matching the log.ConsoleLogEntry production, with the the level field set to level,
        //     the text field set to text, the timestamp field set to timestamp, the stackTrace field set to stack, the
        //     method field set to method, the source field set to source, and the args field set to serialized args.
        // 13. Let body be a map matching the log.EntryAdded production, with the params field set to entry.
        // 14. Let settings be the current settings object
        // 15. Let related navigables be the result of get related navigables given settings.
        // 16. If event is enabled with session, "log.entryAdded" and related navigables, emit an event with session and
        //     body. Otherwise, buffer a log event with session, related browsing contexts, and body.
        // NB: WebDriver emits the event, or buffers it.
        let mut entry = JsonObject::default();
        entry.set("type", Json::string("console"));
        entry.set("level", Json::string(level));
        entry.set("text", Json::String(text));
        entry.set("timestamp", timestamp);
        entry.set("stackTrace", stack);
        entry.set("method", Json::string(method));
        entry.set("source", source);
        entry.set("args", serialized_args);
        Json::Object(entry)
    });
}

/// The zero-based number of a one-based line or column of a trace frame, which is 0 if the frame has none.
fn zero_based(number: Option<usize>) -> i64 {
    match number {
        Some(number) if number > 0 => i64::try_from(number - 1).unwrap_or(i64::MAX),
        _ => 0,
    }
}

/// The text of the arguments of a console method and their serialized args, which the console steps of
/// log.entryAdded give, https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
fn console_arguments(vm: &Vm, settings: &CppEnvironmentSettingsObject, args: &MarkedVec<'_, Value>) -> (Vec<u8>, Json) {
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
                settings,
                arg,
                SerializationOptions::default(),
                ResultOwnership::None,
            )
        })
        .collect();

    (text, Json::Array(serialized_args))
}

/// The console client of a realm whose console has none of its own, which prints nothing: the VM runs the console
/// steps before any client prints.
static CONSOLE_STEPS_CLIENT_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer: console_steps_client_printer,
    wants_table: |_| is_active(""),
    add_css_style_to_current_message: |_, _| {},
    report_exception: |_, _, _, _, _| {},
    clear: |_| {},
    end_group: |_| {},
};

#[expect(clippy::unnecessary_wraps, reason = "the printer of a console client can throw")]
fn console_steps_client_printer<'vm>(
    _: &ConsoleClient,
    _: &'vm Vm,
    _: ConsoleLogLevel,
    _: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    Ok(Value::UNDEFINED)
}

/// Gives the console of the realm of the settings object a client that prints nothing, such that the console steps
/// run for what its console methods log.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_install_console_steps_client(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let console = realm.intrinsics().console_object(vm).console();
    console.set_client(ConsoleClient::create(vm, console, &CONSOLE_STEPS_CLIENT_METHODS));
}
