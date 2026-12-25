/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JSON clone and JSON deserialize of WebDriver, https://w3c.github.io/webdriver/#dfn-json-clone

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::{PhantomData, PhantomPinned};

use ak::Span;
use libgc_api::visitor::EdgeStores;
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Object, PrimitiveString, PropertyKey, Realm,
    Root, ShouldThrowExceptions, Trace, Utf16View, Value, Visitor, Vm, call,
};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::window_proxy_of_realm;
use crate::bindings::conversions::{window_proxy_cell, window_proxy_from_object};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{implementation_if_wrapper, with_temporary_execution_context};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::dom::collection::{is_html_collection, is_node_list};
use crate::dom::custom_event::create_trusted_custom_event;
use crate::dom::dom_token_list::DOMTokenList;
use crate::file_api::file_list::FileList;
use crate::html::html_all_collection::HTMLAllCollection;
use crate::html::navigable::CppBrowsingContext;
use crate::infra::json::utf16_string_of_utf8;
use crate::webdriver::commands::active_document;
use crate::webdriver::element_references::{
    SHADOW_ROOT_IDENTIFIER, WEB_ELEMENT_IDENTIFIER, get_a_known_element, get_a_known_shadow_root, is_detached,
    is_stale, reference_object,
};

/// The JSON value that C++ builds as this appends its parts, a WebDriver::JSONBuilder in
/// Libraries/LibWeb/WebDriver/JSON.cpp, which C++ lends for the call.
#[repr(C)]
pub(crate) struct JsonBuilder {
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*const (), PhantomPinned)>,
}

/// The slot for the error of a WebDriver algorithm, an Optional<WebDriver::Error>, which C++ lends for the call.
#[repr(C)]
pub(crate) struct ErrorSlot {
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*const (), PhantomPinned)>,
}

/// The parts of a JSON value in preorder, WebDriver::JSONPart in Libraries/LibWeb/WebDriver/JSON.cpp.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum JsonPart {
    Null,
    Boolean,
    Number,
    String,
    BeginArray,
    BeginObject,
    End,
    Key,
    Index,
    /// A number that is an integer, which the number part holds.
    Integer,
}

/// The codes of the errors that this reports itself, WebDriver::JSONErrorCode in Libraries/LibWeb/WebDriver/JSON.cpp.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum ErrorCode {
    JavascriptError,
    InvalidArgument,
    NoSuchHandle,
    NoSuchFrame,
    UnknownError,
    UnsupportedOperation,
    InvalidSelector,
    NoSuchElement,
    NoSuchNode,
    NoSuchShadowRoot,
    StaleElementReference,
    DetachedShadowRoot,
    NoSuchWindow,
    ElementNotInteractable,
    MoveTargetOutOfBounds,
    UnknownCommand,
    ElementClickIntercepted,
    InvalidElementState,
    ScriptTimeoutError,
}

/// An error of an algorithm, https://w3c.github.io/webdriver/#dfn-error
pub(crate) struct WebDriverError {
    code: ErrorCode,
    message: String,
}

impl WebDriverError {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// Fills the slot, which C++ takes the error from.
    pub(crate) fn set_in(&self, slot: &ErrorSlot) {
        // SAFETY: The slot is live for the call.
        unsafe { web_webdriver_set_error(slot, self.code, Span::new(self.message.as_bytes())) };
    }
}

/// The kinds of WebDriver::JSONNode, in Libraries/LibWeb/WebDriver/JSON.cpp.
pub(crate) const NODE_NULL: u8 = 0;
pub(crate) const NODE_BOOLEAN: u8 = 1;
pub(crate) const NODE_NUMBER: u8 = 2;
pub(crate) const NODE_STRING: u8 = 3;
pub(crate) const NODE_ARRAY: u8 = 4;
pub(crate) const NODE_OBJECT: u8 = 5;
/// A number that is an integer, which the number of the node holds as well.
pub(crate) const NODE_INTEGER: u8 = 6;

/// One value of a JSON value that C++ lends in preorder, as WebDriver::JSONNode in Libraries/LibWeb/WebDriver/JSON.cpp
/// lays it out. An array or an object is followed by its items, each of which is the value of a property of an object
/// with the key.
#[repr(C)]
pub(crate) struct JsonNode<'a> {
    pub(crate) kind: u8,
    pub(crate) boolean: bool,
    /// The size of an array or an object.
    pub(crate) length: u32,
    pub(crate) number: f64,
    /// The key of the property whose value this is.
    pub(crate) key: Span<'a, u8>,
    pub(crate) string: Span<'a, u8>,
}

unsafe extern "C" {
    pub(crate) fn web_webdriver_json_append(
        builder: &JsonBuilder,
        part: JsonPart,
        boolean: bool,
        number: f64,
        length: u32,
        string: Span<'_, u8>,
    );
    pub(crate) fn web_webdriver_set_error(error: &ErrorSlot, code: ErrorCode, message: Span<'_, u8>);
    fn web_webdriver_json_append_window_proxy_reference(builder: &JsonBuilder, window_proxy: *mut c_void) -> bool;
    fn web_webdriver_window_proxy_with_handle(handle: Span<'_, u8>, is_window: bool) -> *mut c_void;
}

/// https://w3c.github.io/webdriver/#dfn-web-window-identifier
const WEB_WINDOW_IDENTIFIER: &str = "window-fcc6-11e5-b4f8-330a88ab9d7f";

/// https://w3c.github.io/webdriver/#dfn-web-frame-identifier
const WEB_FRAME_IDENTIFIER: &str = "frame-075b-4da1-b6ba-e579c2d3230a";

/// The steps that C++ runs given their context to JSON clone a JS value, WebDriver::JSONCloneSteps in
/// Libraries/LibWeb/WebDriver/JSON.h.
pub(crate) type JsonCloneSteps = unsafe extern "C" fn(*mut c_void, &JsonBuilder, &ErrorSlot) -> bool;

/// The context and the JSON clone steps that run the steps, which must outlive every call of them.
pub(crate) fn json_clone_steps<F: FnMut(&JsonBuilder, &ErrorSlot) -> bool>(
    steps: &mut F,
) -> (*mut c_void, JsonCloneSteps) {
    unsafe extern "C" fn run_steps<F: FnMut(&JsonBuilder, &ErrorSlot) -> bool>(
        context: *mut c_void,
        builder: &JsonBuilder,
        error: &ErrorSlot,
    ) -> bool {
        // SAFETY: The context is the steps, which outlive the call.
        let steps = unsafe { &mut *context.cast::<F>() };
        steps(builder, error)
    }
    (core::ptr::from_mut(steps).cast(), run_steps::<F>)
}

/// The steps that C++ lends a JSON value to given their context, as its nodes in preorder, WebDriver::JSONNodeSteps in
/// Libraries/LibWeb/WebDriver/JSON.h.
pub(crate) type JsonNodeSteps = unsafe extern "C" fn(*mut c_void, Span<'_, JsonNode<'_>>);

/// The context and the steps that C++ lends a JSON value to, which run the given steps and must outlive every call of
/// them.
pub(crate) fn json_node_steps<F: FnMut(&[JsonNode<'_>])>(steps: &mut F) -> (*mut c_void, JsonNodeSteps) {
    unsafe extern "C" fn run_steps<F: FnMut(&[JsonNode<'_>])>(context: *mut c_void, nodes: Span<'_, JsonNode<'_>>) {
        // SAFETY: The context is the steps, which outlive the call.
        let steps = unsafe { &mut *context.cast::<F>() };
        steps(nodes.as_slice());
    }
    (core::ptr::from_mut(steps).cast(), run_steps::<F>)
}

pub(crate) type WebDriverResult<T> = Result<T, WebDriverError>;

/// The arguments of a script, which JSON deserialize made, and which the script is executed with.
pub(crate) struct ScriptArguments {
    pub(crate) values: Box<[Value]>,
}

// SAFETY: Visits every argument.
unsafe impl Trace for ScriptArguments {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.values.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The arguments are made before the cell, and nothing changes them.
        unsafe { EdgeStores::assume_immutable() }
    }
}

static SCRIPT_ARGUMENTS_CLASS: EmbedderClass<ScriptArguments> = EmbedderClass::new("WebDriverScriptArguments");

impl EmbedderValue for ScriptArguments {
    const CLASS: &'static EmbedderClass<Self> = &SCRIPT_ARGUMENTS_CLASS;
}

fn script_returned_an_error() -> WebDriverError {
    WebDriverError::new(ErrorCode::JavascriptError, "Script returned an error")
}

/// The session state that the algorithms run with: the current browsing context.
pub(crate) struct Session<'a> {
    vm: &'a Vm,
    browsing_context: CppBrowsingContext,
    seen: MarkedVec<'a, Gc<Object>>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(vm: &'a Vm, browsing_context: CppBrowsingContext) -> Self {
        Self {
            vm,
            browsing_context,
            seen: MarkedVec::new(vm),
        }
    }

    fn append_reference_object(&self, builder: &JsonBuilder, node: DomNode) -> WebDriverResult<()> {
        reference_object(self.vm, &self.browsing_context, node)?.append_to(builder);
        Ok(())
    }

    /// https://w3c.github.io/webdriver/#dfn-json-clone
    pub(crate) fn json_clone(&mut self, builder: &JsonBuilder, value: Value) -> WebDriverResult<()> {
        // To JSON clone given session and value, return the result of internal JSON clone with session, value and an
        // empty List.
        self.seen.clear();
        self.internal_json_clone(builder, value)
    }

    /// https://w3c.github.io/webdriver/#dfn-internal-json-clone
    fn internal_json_clone(&mut self, builder: &JsonBuilder, value: Value) -> WebDriverResult<()> {
        let vm = self.vm;
        let append = |part: JsonPart, boolean: bool, number: f64, string: &[u8]| {
            // SAFETY: The builder is live for the call.
            unsafe { web_webdriver_json_append(builder, part, boolean, number, 0, Span::new(string)) };
        };

        // To internal JSON clone given session, value and seen, return the value of the first matching statement,
        // matching on value:

        // -> undefined
        // -> null
        if value.is_nullish() {
            // Return success with data null.
            append(JsonPart::Null, false, 0.0, &[]);
            return Ok(());
        }

        // -> type Boolean
        // -> type Number
        // -> type String
        //     Return success with data value.
        if value.is_boolean() {
            append(JsonPart::Boolean, value.as_bool(), 0.0, &[]);
            return Ok(());
        }
        if value.is_number() {
            append(JsonPart::Number, false, value.as_f64(), &[]);
            return Ok(());
        }
        if value.is_string() {
            append(
                JsonPart::String,
                false,
                0.0,
                &value.as_string().utf16_string_view().to_wtf8(),
            );
            return Ok(());
        }

        // AD-HOC: BigInt and Symbol not mentioned anywhere in the WebDriver spec, as it references ES5.
        //         It assumes that all primitives are handled above, and the value is an object for the remaining steps.
        if value.is_bigint() {
            return Err(WebDriverError::new(ErrorCode::JavascriptError, "Cannot clone a BigInt"));
        }
        if value.is_symbol() {
            return Err(WebDriverError::new(ErrorCode::JavascriptError, "Cannot clone a Symbol"));
        }

        assert!(value.is_object());
        let object = value.as_object();

        // -> instance of Element
        if let Some(element) = DomNode::of_wrapper(&object, NodeClassId::Element) {
            // If the element is stale, return error with error code stale element reference.
            if is_stale(vm, element) {
                let message = "Referenced element has become stale";
                return Err(WebDriverError::new(ErrorCode::StaleElementReference, message));
            }

            // Otherwise:
            // 1. Let reference be the web element reference object for session and value.
            // 2. Return success with data reference.
            return self.append_reference_object(builder, element);
        }

        // -> instance of ShadowRoot
        if let Some(shadow_root) = DomNode::of_wrapper(&object, NodeClassId::ShadowRoot) {
            // If the shadow root is detached, return error with error code detached shadow root.
            if is_detached(vm, shadow_root) {
                let message = "Referenced shadow root has become detached";
                return Err(WebDriverError::new(ErrorCode::DetachedShadowRoot, message));
            }

            // Otherwise:
            // 1. Let reference be the shadow root reference object for session and value.
            // 2. Return success with data reference.
            return self.append_reference_object(builder, shadow_root);
        }

        // -> a WindowProxy object
        if let Some(window_proxy) = window_proxy_from_object(object) {
            // If the associated browsing context of the WindowProxy object in value has been destroyed, return error with
            // error code stale element reference.
            // Otherwise:
            // 1. Let reference be the WindowProxy reference object for value.
            // 2. Return success with data reference.
            // NB: LibWeb answers false if the browsing context has been destroyed, and appends the reference otherwise.
            // SAFETY: The builder and the WindowProxy are live.
            let appended =
                unsafe { web_webdriver_json_append_window_proxy_reference(builder, window_proxy_cell(window_proxy)) };
            return appended.then_some(()).ok_or_else(|| {
                let message = "Browsing context has been discarded";
                WebDriverError::new(ErrorCode::StaleElementReference, message)
            });
        }

        // -> has an own property named "toJSON" that is a Function
        let to_json = object.get_without_side_effects(vm, &NAMES.toJSON);
        if to_json.is_function() {
            // Return success with the value returned by Function.[[Call]](toJSON) with value as the this value.
            let to_json_result = call(vm, to_json, value, &[]).map_err(|_| script_returned_an_error())?;
            if !to_json_result.is_string() {
                return Err(WebDriverError::new(
                    ErrorCode::JavascriptError,
                    "toJSON did not return a String",
                ));
            }
            append(
                JsonPart::String,
                false,
                0.0,
                &to_json_result.as_string().utf16_string_view().to_wtf8(),
            );
            return Ok(());
        }

        // -> Otherwise
        // 1. Let result be clone an object with session value and seen, and internal JSON clone as the clone algorithm.
        // 2. Return success with data result.
        self.clone_an_object_into_json(builder, object)
    }

    /// https://w3c.github.io/webdriver/#dfn-clone-an-object, with internal JSON clone as the clone algorithm.
    fn clone_an_object_into_json(&mut self, builder: &JsonBuilder, value: Gc<Object>) -> WebDriverResult<()> {
        let collection_length = self.start_cloning_an_object(value)?;

        // 3. Let result be the value of the first matching statement, matching on value:
        // -> a collection
        //     A new Array which length property is equal to the result of getting the property length of value.
        // -> Otherwise
        //     A new Object.
        let (part, length) = match collection_length {
            Some(length) => (JsonPart::BeginArray, length),
            None => (JsonPart::BeginObject, 0),
        };
        // SAFETY: The builder is live for the call.
        unsafe { web_webdriver_json_append(builder, part, false, 0.0, length, Span::new(&[])) };

        // 4. For each enumerable property in value, run the following substeps:
        self.clone_properties(value, collection_length, |session, name, source_property_value| {
            // 3. Let cloned property result be the result of calling the clone algorithm with session, source property
            //    value and seen.
            // 4. If cloned property result is a success, set a property of result with name name and value equal to
            //    cloned property result's data.
            // 5. Otherwise, return cloned property result.
            // NB: The name of the property comes first in the parts of the result, then its value. An error discards
            //     the whole result.
            if collection_length.is_some() && name.is_number() {
                // SAFETY: The builder is live for the call.
                unsafe {
                    web_webdriver_json_append(builder, JsonPart::Index, false, 0.0, name.as_number(), Span::new(&[]));
                }
            } else {
                let key = Utf16View::of_string(&name.to_utf16_string()).to_wtf8();
                // SAFETY: The builder is live for the call.
                unsafe { web_webdriver_json_append(builder, JsonPart::Key, false, 0.0, 0, Span::new(&key)) };
            }
            session.internal_json_clone(builder, source_property_value)
        })?;

        // SAFETY: The builder is live for the call.
        unsafe { web_webdriver_json_append(builder, JsonPart::End, false, 0.0, 0, Span::new(&[])) };

        // 6. Return success with data result.
        Ok(())
    }

    /// https://w3c.github.io/webdriver/#dfn-clone-an-object, with the JSON deserialize algorithm as the clone
    /// algorithm, in the realm.
    fn clone_an_object_into_object(&mut self, realm: Gc<Realm>, value: Gc<Object>) -> WebDriverResult<Value> {
        let vm = self.vm;
        let collection_length = self.start_cloning_an_object(value)?;

        // 3. Let result be the value of the first matching statement, matching on value:
        let result = match collection_length {
            // -> a collection
            //     A new Array which length property is equal to the result of getting the property length of value.
            Some(length) => Array::create(vm, realm, u64::from(length), None)
                .map_err(|_| script_returned_an_error())?
                .upcast::<Object>(),
            // -> Otherwise
            //     A new Object.
            None => Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm))),
        };
        let result = Root::new(vm, result);

        // 4. For each enumerable property in value, run the following substeps:
        self.clone_properties(value, collection_length, |session, name, source_property_value| {
            // 3. Let cloned property result be the result of calling the clone algorithm with session, source property
            //    value and seen.
            let cloned_property_result = session.internal_json_deserialize(realm, source_property_value)?;

            // 4. If cloned property result is a success, set a property of result with name name and value equal to
            //    cloned property result's data.
            // 5. Otherwise, return cloned property result.
            let _ = result
                .value()
                .set(vm, &name, cloned_property_result, ShouldThrowExceptions::No);
            Ok(())
        })?;

        // 6. Return success with data result.
        Ok(Value::from_object(result.value()))
    }

    /// Steps 1 and 2 of clone an object, and the length of the Array of step 3 if value is a collection,
    /// https://w3c.github.io/webdriver/#dfn-clone-an-object
    fn start_cloning_an_object(&mut self, value: Gc<Object>) -> WebDriverResult<Option<u32>> {
        let vm = self.vm;

        // 1. If value is in seen, return error with error code javascript error.
        if self.seen.values().contains(&value) {
            return Err(WebDriverError::new(
                ErrorCode::JavascriptError,
                "Attempted to recursively clone an Object",
            ));
        }

        // 2. Append value to seen.
        self.seen.push(value);

        // 3. Let result be the value of the first matching statement, matching on value:
        // -> a collection
        if !is_collection(value) {
            return Ok(None);
        }
        // A new Array which length property is equal to the result of getting the property length of value.
        let length_property = value.get(vm, &NAMES.length).map_err(|_| script_returned_an_error())?;
        let length = length_property.to_length(vm).map_err(|_| script_returned_an_error())?;
        let Ok(length) = u32::try_from(length) else {
            return Err(WebDriverError::new(
                ErrorCode::JavascriptError,
                "Length of Object too large",
            ));
        };
        Ok(Some(length))
    }

    /// Steps 4 to 5 of clone an object, which run the steps given the name and the value of each property,
    /// https://w3c.github.io/webdriver/#dfn-clone-an-object
    fn clone_properties(
        &mut self,
        value: Gc<Object>,
        collection_length: Option<u32>,
        mut clone_property: impl FnMut(&mut Self, PropertyKey, Value) -> WebDriverResult<()>,
    ) -> WebDriverResult<()> {
        let vm = self.vm;

        // 4. For each enumerable property in value, run the following substeps:
        let mut clone_property = |session: &mut Self, property: Value| -> WebDriverResult<()> {
            // 1. Let name be the name of the property.
            let name = PropertyKey::from_value(vm, property).expect("a property name converts to a key");

            // 2. Let source property value be the result of getting a property named name from value. If doing so
            //    causes script to be run and that script throws an error, return error with error code javascript
            //    error.
            let source_property_value = value.get(vm, &name).map_err(|_| script_returned_an_error())?;

            // 3. ... 5.
            clone_property(session, name, source_property_value)
        };

        if let Some(length) = collection_length {
            // INTEROP: Other browsers clone collection entries rather than arbitrary enumerable properties. They
            //          visit every index, including holes, without a separate limit for sparse lengths. This also
            //          preserves non-enumerable indexed properties, like JSON array serialization.
            for index in 0..length {
                clone_property(self, Value::from_f64(f64::from(index)))?;
            }
        } else {
            // NB: A throw while enumerating the properties ends the enumeration, and the result holds the properties
            //     cloned before it.
            if let Ok(Some(error)) =
                value.enumerate_object_properties(vm, |property| clone_property(self, property).err())
            {
                return Err(error);
            }
        }

        // 5. Remove the last element of seen.
        self.seen.pop();
        Ok(())
    }

    /// https://w3c.github.io/webdriver/#dfn-json-deserialize, of a value that a JSON value converted to a JS value
    /// in the realm.
    fn json_deserialize(&mut self, realm: Gc<Realm>, value: Value) -> WebDriverResult<Value> {
        // 1. If seen is not provided, let seen be an empty List.
        self.seen.clear();
        self.internal_json_deserialize(realm, value)
    }

    /// https://w3c.github.io/webdriver/#dfn-json-deserialize
    fn internal_json_deserialize(&mut self, realm: Gc<Realm>, value: Value) -> WebDriverResult<Value> {
        let vm = self.vm;

        // 2. Jump to the first appropriate step below:
        // 3. Matching on value:
        // -> undefined
        // -> null
        // -> type Boolean
        // -> type Number
        // -> type String
        if value.is_nullish() || value.is_boolean() || value.is_number() || value.is_string() {
            // Return success with data value.
            return Ok(value);
        }

        // -> Object that represents a web element
        if represents(vm, value, WEB_ELEMENT_IDENTIFIER) {
            // Return the deserialized web element of value.
            let element = self.deserialize_a_node(
                value.as_object(),
                WEB_ELEMENT_IDENTIFIER,
                "Object is not a web element",
                get_a_known_element,
            )?;
            return Ok(Value::from_object(wrap_node_in_realm(realm, element.cell())));
        }

        // -> Object that represents a shadow root
        if represents(vm, value, SHADOW_ROOT_IDENTIFIER) {
            // Return the deserialized shadow root of value.
            let shadow_root = self.deserialize_a_node(
                value.as_object(),
                SHADOW_ROOT_IDENTIFIER,
                "Object is not a Shadow Root",
                get_a_known_shadow_root,
            )?;
            return Ok(Value::from_object(wrap_node_in_realm(realm, shadow_root.cell())));
        }

        // -> Object that represents a web frame
        if represents(vm, value, WEB_FRAME_IDENTIFIER) {
            // Return the deserialized web frame of value.
            return self.deserialize_a_web_frame_or_window(realm, value.as_object(), false);
        }

        // -> Object that represents a web window
        if represents(vm, value, WEB_WINDOW_IDENTIFIER) {
            // Return the deserialized web window of value.
            return self.deserialize_a_web_frame_or_window(realm, value.as_object(), true);
        }

        // -> instance of Array
        // -> instance of Object
        if value.is_object() {
            // Return clone an object algorithm with session, value and seen, and the JSON deserialize algorithm as the
            // clone algorithm.
            return self.clone_an_object_into_object(realm, value.as_object());
        }

        Err(WebDriverError::new(
            ErrorCode::JavascriptError,
            "Unrecognized value type",
        ))
    }

    /// Steps 1 and 2 of https://w3c.github.io/webdriver/#dfn-deserialize-a-web-element and of
    /// https://w3c.github.io/webdriver/#dfn-deserialize-a-shadow-root, given the identifier, and the rest of them
    /// given the algorithm that gets the known node.
    fn deserialize_a_node(
        &self,
        object: Gc<Object>,
        identifier: &str,
        message: &str,
        get_a_known_node: fn(&Vm, &CppBrowsingContext, &[u8]) -> Result<DomNode, WebDriverError>,
    ) -> WebDriverResult<DomNode> {
        // 1. If object has no own property identifier, return error with error code invalid argument.
        let Ok(property) = object.get(self.vm, &PropertyKey::from_utf8(identifier)) else {
            return Err(WebDriverError::new(ErrorCode::InvalidArgument, message));
        };
        if !property.is_string() {
            return Err(WebDriverError::new(ErrorCode::InvalidArgument, message));
        }

        // 2. Let reference be the result of getting the identifier property from object.
        let reference = property.as_string().utf16_string_view().to_wtf8();

        // 3. Let node be the result of trying to get a known node with session and reference.
        // 4. Return success with data node.
        get_a_known_node(self.vm, &self.browsing_context, &reference)
    }

    /// https://w3c.github.io/webdriver/#dfn-deserialize-a-web-frame, or
    /// https://w3c.github.io/webdriver/#dfn-deserialize-a-web-window where `is_window`, as the object that scripts of
    /// the realm see for the WindowProxy.
    fn deserialize_a_web_frame_or_window(
        &self,
        realm: Gc<Realm>,
        object: Gc<Object>,
        is_window: bool,
    ) -> WebDriverResult<Value> {
        let (identifier, message) = if is_window {
            (WEB_WINDOW_IDENTIFIER, "Object is not a web window")
        } else {
            (WEB_FRAME_IDENTIFIER, "Object is not a web frame")
        };

        // 1. If object has no own property identifier, return error with error code invalid argument.
        let Ok(property) = object.get(self.vm, &PropertyKey::from_utf8(identifier)) else {
            return Err(WebDriverError::new(ErrorCode::InvalidArgument, message));
        };
        if !property.is_string() {
            return Err(WebDriverError::new(ErrorCode::InvalidArgument, message));
        }

        // 2. Let reference be the result of getting the identifier property from object.
        let reference = property.as_string().utf16_string_view().to_wtf8();

        // 3. Let browsing context be the browsing context whose window handle is reference, or null if no such browsing
        //    context exists.
        // SAFETY: LibWeb returns a live WindowProxy or null.
        let window_proxy = unsafe { web_webdriver_window_proxy_with_handle(Span::new(&reference), is_window) };

        // 4. If browsing context is null or a top-level browsing context, return error with error code no such frame.
        // 4. If browsing context is null or not a top-level browsing context, return error with error code no such
        //    window.
        // NB: LibWeb looks for a top-level browsing context only where the object represents a web window.
        if window_proxy.is_null() {
            return Err(if is_window {
                WebDriverError::new(ErrorCode::NoSuchWindow, "Could not locate window")
            } else {
                WebDriverError::new(ErrorCode::NoSuchFrame, "Could not locate frame")
            });
        }

        // 5. Return success with data browsing context's associated window.
        // SAFETY: The WindowProxy and the realm are live.
        let window_proxy = unsafe { window_proxy_of_realm(window_proxy, realm) };
        Ok(Value::from_object(
            window_proxy.expect("the WindowProxy is not null").wrapper(),
        ))
    }
}

/// Whether the value is an object that has an own property named by the identifier, which is how an object represents
/// a web element, a shadow root, a web frame or a web window, https://w3c.github.io/webdriver/#dfn-represents-a-web-element
fn represents(vm: &Vm, value: Value, identifier: &str) -> bool {
    value.is_object()
        && value
            .as_object()
            .has_own_property(vm, &PropertyKey::from_utf8(identifier))
            .unwrap_or(false)
}

/// https://w3c.github.io/webdriver/#dfn-collection
fn is_collection(value: Gc<Object>) -> bool {
    // A collection is an Object that implements the Iterable interface, and whose:
    // - initial value of the toString own property is "Arguments"
    value.has_parameter_map()
        // - instance of Array
        || value.is_array_exotic_object()
        // - instance of a supported platform collection
        || implementation_if_wrapper::<DOMTokenList>(value).is_some()
        || implementation_if_wrapper::<FileList>(value).is_some()
        || implementation_if_wrapper::<HTMLAllCollection>(value).is_some()
        || is_html_collection(value)
        || is_node_list(value)
}

/// A JSON value that C++ lends converted to a JS value in the realm, whose objects have the prototype, given the nodes
/// of the value.
pub(crate) fn js_value_of_json_nodes(
    vm: &Vm,
    realm: Gc<Realm>,
    nodes: &[JsonNode<'_>],
    prototype: Option<Gc<Object>>,
) -> Value {
    json_value_to_js_value(vm, realm, &mut nodes.iter(), prototype)
}

/// A JSON value that C++ lends converted to a JS value in the realm, whose objects have the prototype, given the nodes
/// of the value at their front, which this takes off the front along with every node of its items.
fn json_value_to_js_value(
    vm: &Vm,
    realm: Gc<Realm>,
    nodes: &mut core::slice::Iter<'_, JsonNode<'_>>,
    prototype: Option<Gc<Object>>,
) -> Value {
    let node = nodes.next().expect("C++ lends every item");
    match node.kind {
        NODE_NULL => Value::NULL,
        NODE_BOOLEAN => Value::from_bool(node.boolean),
        NODE_NUMBER | NODE_INTEGER => Value::from_f64(node.number),
        NODE_STRING => Value::from_string(PrimitiveString::create(vm, utf16_string_of_utf8(node.string))),
        NODE_ARRAY => {
            let array = Array::create(vm, realm, 0, None).expect("ArrayCreate(0) does not throw");
            for index in 0..node.length {
                let item = json_value_to_js_value(vm, realm, nodes, prototype);
                array
                    .upcast::<Object>()
                    .create_data_property_or_throw(vm, &PropertyKey::from_number(u64::from(index)), item)
                    .expect("CreateDataPropertyOrThrow does not throw on a new array");
            }
            Value::from_object(array)
        }
        kind => {
            assert_eq!(kind, NODE_OBJECT);
            let object = Object::create(vm, realm, prototype);
            for _ in 0..node.length {
                let key = nodes.as_slice().first().expect("C++ lends every property").key;
                let key = PropertyKey::from_utf16_string(&utf16_string_of_utf8(key));
                let value = json_value_to_js_value(vm, realm, nodes, prototype);
                object
                    .create_data_property_or_throw(vm, &key, value)
                    .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
            }
            Value::from_object(object)
        }
    }
}

/// A JSON value converted to a JS value in the realm.
fn json_to_js_value(vm: &Vm, realm: Gc<Realm>, json: &Json) -> Value {
    match json {
        Json::Null => Value::NULL,
        Json::Boolean(boolean) => Value::from_bool(*boolean),
        Json::Integer(integer) => Value::from_f64(*integer as f64),
        Json::Number(number) => Value::from_f64(*number),
        Json::String(string) => {
            Value::from_string(PrimitiveString::create(vm, utf16_string_of_utf8(Span::new(string))))
        }
        Json::Array(items) => {
            let array = Array::create(vm, realm, 0, None).expect("ArrayCreate(0) does not throw");
            for (index, item) in items.iter().enumerate() {
                let item = json_to_js_value(vm, realm, item);
                array
                    .upcast::<Object>()
                    .create_data_property_or_throw(vm, &PropertyKey::from_number(index as u64), item)
                    .expect("CreateDataPropertyOrThrow does not throw on a new array");
            }
            Value::from_object(array)
        }
        Json::Object(members) => {
            let object = Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm)));
            for (key, value) in &members.0 {
                let key = PropertyKey::from_utf16_string(&utf16_string_of_utf8(Span::new(key)));
                let value = json_to_js_value(vm, realm, value);
                object
                    .create_data_property_or_throw(vm, &key, value)
                    .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
            }
            Value::from_object(object)
        }
    }
}

/// JSON deserializes each argument of a script, as the extraction of the script arguments from a request does,
/// https://w3c.github.io/webdriver/#dfn-extract-the-script-arguments-from-a-request
pub(super) fn json_deserialize_script_arguments(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    arguments: &[Json],
) -> WebDriverResult<Gc<EmbedderCell<ScriptArguments>>> {
    let realm = active_document(browsing_context)?.relevant_settings_object().realm();
    let mut session = Session::new(vm, browsing_context.clone());

    // NB: Creating JS objects below requires an execution context.
    with_temporary_execution_context(realm, || {
        let deserialized_arguments = MarkedVec::with_capacity(vm, arguments.len());
        for argument in arguments {
            let argument = json_to_js_value(vm, realm, argument);
            deserialized_arguments.push(session.json_deserialize(realm, argument)?);
        }
        Ok(SCRIPT_ARGUMENTS_CLASS.allocate(vm, |_| ScriptArguments {
            values: deserialized_arguments.to_vec().into_boxed_slice(),
        }))
    })
}

/// A new trusted CustomEvent of the type whose detail is the JSON deserialized JSON value that C++ lends,
/// in the realm of the settings object, or null and the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_json_deserialize_into_custom_event(
    error: &ErrorSlot,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    r#type: LentUtf16FlyString<'_>,
    nodes: Span<'_, JsonNode<'_>>,
) -> *mut c_void {
    let vm = browsing_context.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let mut session = Session::new(vm, CppBrowsingContext::from_lent(browsing_context));
    with_temporary_execution_context(realm, || {
        let detail = js_value_of_json_nodes(
            vm,
            realm,
            nodes.as_slice(),
            Some(realm.intrinsics().object_prototype(vm)),
        );
        let detail = match session.json_deserialize(realm, detail) {
            Ok(detail) => detail,
            Err(failure) => {
                failure.set_in(error);
                return core::ptr::null_mut();
            }
        };
        create_trusted_custom_event(
            vm,
            current_high_resolution_time(realm),
            &r#type.to_utf16_fly_string().into(),
            detail,
        )
    })
}

/// A JSON value, which this appends to a JSON builder of C++, or which C++ lends as nodes.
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
pub(crate) struct JsonObject(pub(crate) Vec<(Vec<u8>, Json)>);

impl JsonObject {
    pub(crate) fn set(&mut self, key: &str, value: Json) {
        if let Some(member) = self.0.iter_mut().find(|(member_key, _)| member_key == key.as_bytes()) {
            member.1 = value;
        } else {
            self.0.push((key.as_bytes().to_vec(), value));
        }
    }

    /// Sets the member whose key is the given WTF-8 bytes.
    pub(crate) fn set_key(&mut self, key: Vec<u8>, value: Json) {
        if let Some(member) = self.0.iter_mut().find(|(member_key, _)| *member_key == key) {
            member.1 = value;
        } else {
            self.0.push((key, value));
        }
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.0.retain(|(member_key, _)| member_key != key.as_bytes());
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        self.0
            .iter()
            .find(|(member_key, _)| member_key == key.as_bytes())
            .map(|(_, value)| value)
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        self.0
            .iter_mut()
            .find(|(member_key, _)| member_key == key.as_bytes())
            .map(|(_, value)| value)
    }

    pub(crate) fn get_string(&self, key: &str) -> Option<&[u8]> {
        match self.get(key) {
            Some(Json::String(string)) => Some(string),
            _ => None,
        }
    }

    pub(crate) fn get_object(&self, key: &str) -> Option<&JsonObject> {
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
    pub(crate) fn string(string: &str) -> Self {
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
    pub(crate) fn of_nodes(nodes: &mut core::slice::Iter<'_, JsonNode<'_>>) -> Self {
        let node = nodes.next().expect("C++ lends every item");
        match node.kind {
            NODE_NULL => Self::Null,
            NODE_BOOLEAN => Self::Boolean(node.boolean),
            NODE_NUMBER => Self::Number(node.number),
            // NB: An integer too large for an i64 stays the double that C++ lends, which is all a JS Number holds.
            NODE_INTEGER if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&node.number) => {
                Self::Integer(node.number as i64)
            }
            NODE_INTEGER => Self::Number(node.number),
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
    pub(crate) fn lent_by_cpp(lend: impl FnOnce(*mut c_void, JsonNodeSteps)) -> Self {
        let mut result = None;
        {
            let mut steps = |nodes: &[JsonNode<'_>]| result = Some(Self::of_nodes(&mut nodes.iter()));
            let (context, steps) = json_node_steps(&mut steps);
            lend(context, steps);
        }
        result.expect("C++ lends a JSON value")
    }

    /// The integer that the number is, if it is one that an i64 holds.
    pub(crate) fn as_integer(&self) -> Option<i64> {
        match self {
            Self::Integer(integer) => Some(*integer),
            Self::Number(number)
                if number.fract() == 0.0
                    && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(number) =>
            {
                Some(*number as i64)
            }
            _ => None,
        }
    }

    pub(crate) fn as_number(&self) -> Option<f64> {
        match self {
            Self::Integer(integer) => Some(*integer as f64),
            Self::Number(number) => Some(*number),
            _ => None,
        }
    }
}
