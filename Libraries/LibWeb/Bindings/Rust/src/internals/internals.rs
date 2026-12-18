/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Internals, the interface through which tests reach into the engine.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    DEFAULT_ATTRIBUTES, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, MarkedVec, Object,
    PropertyKey, Realm, Strict, Throw, Trace, Value, Vm, can_be_held_weakly,
    functions_share_code as js_functions_share_code, wrappable_of,
};
use libweb_rust::dom::bindings::HookException;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::render_state_testing;

use crate::animations::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, UsvString, window_proxy_cell, window_proxy_from_object};
use crate::bindings::dom_node::{hook_exception, wrap_node_in_realm};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::{CppWindow, realm_window_associated_document, window_cell_of_global_object};
use crate::bindings::interface::Ref;
use crate::bindings::interface::{Inherits, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue, ToWorldValue, ValueOfOtherWorlds};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::dom::html_collection::AnyHTMLCollection;
use crate::dom::node_iterator::node_of_wrapper;
use crate::geometry::dom_point_read_only::DOMPointReadOnly;
use crate::geometry::dom_rect::DOMRect;
use crate::html::animation_frame_callbacks::web_html_global_scope_has_animation_frame_callbacks;
use crate::html::devtools_object_table::{DebuggerObjectProperties, LoggedObjects, OwnedObjectTable, PropertiesError};
use crate::html::environments::realm_execution_context_of_cell;
use crate::html::scripts::javascript_state_of;
use crate::html::timers::{GlobalTimersRef, timers_of, timers_of_window_if_any};
use crate::internals::internal_animation_timeline::InternalAnimationTimeline;
use crate::web_assembly::is_object_of_webassembly;
use crate::web_rtc::rtc_encoded_audio_frame::{self, RTCEncodedAudioFrame};
use crate::web_rtc::rtc_encoded_video_frame::{self, RTCEncodedVideoFrame};
use crate::webdriver::json::{
    ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonNode, JsonNodeSteps, js_value_of_json_nodes, json_clone_steps,
    json_node_steps,
};
use libweb_rust::dom::collection::has_valid_cache;
use libweb_rust::dom::node_directory::live_node_from_unique_id;
use libweb_rust::web_animations::{TimelineDescription, TimelineRecordRef};

unsafe extern "C" {
    /// The RealmExecutionContext cell of the realm that the window of the Internals object has in the world of the
    /// name, which the window keeps alive.
    fn web_internals_world_realm_execution_context(internals: *mut c_void, world_name: usize) -> NonNull<c_void>;

    /// A classic script of the source, an AK::Utf16String that the caller gives up, of the realm, which the global
    /// object of the settings object has in a wrapper world other than the main one.
    fn web_internals_create_world_script(
        settings_object: *mut c_void,
        world_realm: *mut c_void,
        source: usize,
    ) -> NonNull<c_void>;

    /// Whether the wrappable is an event target that has pending activity in the window of the document, if it is not
    /// null, or else in the relevant global, the Window or WorkerGlobalScope of the realm of its wrapper.
    fn web_internals_has_pending_activity(
        wrappable: NonNull<c_void>,
        document: *mut c_void,
        relevant_global: NonNull<c_void>,
    ) -> bool;

    /// The HTML::Window of the HTML::WindowProxy, if it is not null, or else the wrappable if it is a Window, or null.
    fn web_internals_window_of(window_proxy: *mut c_void, wrappable: *mut c_void) -> *mut c_void;

    /// Whether the wrappable, a global object, is a Window whose associated document has been destroyed.
    fn web_internals_window_has_destroyed_document(global: NonNull<c_void>) -> bool;

    fn web_internals_compare_layout_tree_with_full_rebuild(
        internals: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_style_engine_counters(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_style_memory_report(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);

    /// Lends the scrolling state of the compositor to the steps, and returns the document that it names, if any.
    fn web_internals_compositor_scroll_state(
        internals: *mut c_void,
        scroller: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    ) -> *const NodeCell;

    /// Lends the scrolling state that the document last recorded to the steps, and returns the document that it names,
    /// if any.
    fn web_internals_recorded_async_scrolling_state(
        internals: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    ) -> *const NodeCell;

    fn web_internals_take_input_trace(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_compositor_wheel_target_at(
        internals: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_recorded_display_list_wheel_target_at(
        internals: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_take_context_menu_request(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_active_media_session_state(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_now_playing_state_for_testing(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);

    fn web_internals_hit_test(internals: *mut c_void, x: f64, y: f64, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_image_animation_state_for_url(
        exception: *mut HookException,
        internals: *mut c_void,
        url: usize,
        context: *mut c_void,
        steps: JsonNodeSteps,
    ) -> bool;

    /// The cell of the DevTools objects of the Internals object, or null before the bindings give it one.
    fn web_internals_devtools_objects(internals: *mut c_void) -> *mut c_void;
    /// Gives the Internals object the cell of its DevTools objects, which it keeps alive.
    fn web_internals_set_devtools_objects(internals: *mut c_void, devtools_objects: NonNull<c_void>);
    /// A reference to the text of the JSON value that the steps append.
    fn web_internals_json_text(context: *mut c_void, steps: JsonCloneSteps) -> usize;
    /// A reference to the text of what DevTools lists when an object is expanded, which the steps list: the names of
    /// its own properties, and if asked for, the class of its prototype.
    fn web_internals_devtools_properties_text(
        context: *mut c_void,
        steps: DevToolsPropertiesSteps,
        with_prototype: bool,
    ) -> usize;
}

/// The report that the given C++ function lends, as a script reads it, whose objects have the prototype, with the
/// result of the function. The unique ID of a node at one of the node keys of the report, or of an item of it, stands
/// for the node, which C++ keeps alive while it lends the report.
pub(crate) fn report_value<R>(
    cx: &BrandedCallContext<'_>,
    prototype: Option<Gc<Object>>,
    node_keys: &[&str],
    lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R,
) -> (Value, R) {
    let (report, result) = lent_report(cx, prototype, node_keys, lend);
    (report.expect("C++ lends the report"), result)
}

/// As report_value(), but for a C++ function that may lend no report.
fn lent_report<R>(
    cx: &BrandedCallContext<'_>,
    prototype: Option<Gc<Object>>,
    node_keys: &[&str],
    lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R,
) -> (Option<Value>, R) {
    let vm = cx.vm();
    let realm = cx.realm();
    let mut report = None;
    let mut steps = |nodes: &[JsonNode<'_>]| {
        let value = js_value_of_json_nodes(vm, realm, nodes, prototype);
        if !node_keys.is_empty() && value.is_object() {
            let object = value.as_object();
            if object.is_array_exotic_object() {
                let length = get_own(cx, object, &PropertyKey::from_utf8("length")).as_f64();
                for index in 0..length as u64 {
                    let item = get_own(cx, object, &PropertyKey::from_number(index));
                    replace_node_ids(cx, item.as_object(), node_keys);
                }
            } else {
                replace_node_ids(cx, object, node_keys);
            }
        }
        report = Some(value);
    };
    let (context, steps) = json_node_steps(&mut steps);
    let result = lend(context, steps);
    (report, result)
}

/// The report that the given C++ function lends, as a script reads it: made of objects without a prototype, with the
/// result of the function.
fn report<R>(cx: &BrandedCallContext<'_>, lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R) -> (Gc<Object>, R) {
    let (report, result) = report_value(cx, None, &[], lend);
    (report.as_object(), result)
}

/// The value of a property of an object of a report, which reading does not run script.
fn get_own(cx: &BrandedCallContext<'_>, object: Gc<Object>, key: &PropertyKey) -> Value {
    object
        .get(cx.vm(), key)
        .expect("Get does not throw on the objects of a report")
}

/// Replaces the unique ID of a node at each of the keys of the object of a report with the node, or with null if the
/// node is gone.
fn replace_node_ids(cx: &BrandedCallContext<'_>, object: Gc<Object>, node_keys: &[&str]) {
    for key in node_keys {
        let key = PropertyKey::from_utf8(key);
        let node_id = get_own(cx, object, &key);
        if !node_id.is_number() {
            continue;
        }
        let node = match live_node_from_unique_id(cx, node_id.as_f64() as i64) {
            // SAFETY: The node directory names only live nodes.
            Some(node) => Value::from_object(wrap_node_in_realm(cx.realm(), unsafe { node.as_ref() })),
            None => Value::NULL,
        };
        object
            .create_data_property_or_throw(cx.vm(), &key, node)
            .expect("CreateDataPropertyOrThrow does not throw on the objects of a report");
    }
}

/// The object of a report, which is of the realm of the call, as a value of its world.
fn of_world_of_call<'w>(cx: &BrandedCallContext<'w>, report: Gc<Object>) -> world::Value<'w> {
    Value::from_object(report).to_world_value(cx)
}

/// A scrolling state report as a script reads it, with the document it is the state of.
fn scrolling_state_report(cx: &BrandedCallContext<'_>, report: Gc<Object>, document: *const NodeCell) -> Gc<Object> {
    // SAFETY: C++ returns a live node or null.
    let document = match unsafe { document.as_ref() } {
        Some(document) => Value::from_object(wrap_node_in_realm(cx.realm(), document)),
        None => Value::NULL,
    };
    report
        .create_data_property_or_throw(cx.vm(), &PropertyKey::from_utf8("document"), document)
        .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
    report
}

pub(crate) fn compare_layout_tree_with_full_rebuild<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_compare_layout_tree_with_full_rebuild(internals, context, steps);
    });
    Ok(of_world_of_call(cx, report))
}

pub(crate) fn style_engine_counters<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_style_engine_counters(internals, context, steps);
    });
    Ok(of_world_of_call(cx, report))
}

pub(crate) fn style_memory_report<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_style_memory_report(internals, context, steps);
    });
    Ok(of_world_of_call(cx, report))
}

pub(crate) fn layout_memory_report<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let memory = render_state_testing::layout_memory(&*cx, associated_document(cx));
    let vm = cx.vm();
    let define = |object: Gc<Object>, name: &str, value: usize| {
        object
            .create_data_property_or_throw(vm, &PropertyKey::from_utf8(name), Value::from_f64(value as f64))
            .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
    };
    let owners = Object::create(vm, cx.realm(), None);
    for (name, bytes) in memory.owners {
        define(owners, name, bytes);
    }
    let report = Object::create(vm, cx.realm(), None);
    report
        .create_data_property_or_throw(vm, &PropertyKey::from_utf8("owners"), Value::from_object(owners))
        .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
    define(report, "slots", memory.slots);
    define(report, "liveRows", memory.live_rows);
    define(report, "layoutNodes", memory.layout_nodes);
    Ok(of_world_of_call(cx, report))
}

pub(crate) fn compositor_scroll_state<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    scroller: Option<CppInterface>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object and the scroller are live, and the steps outlive the call.
    let (report, document) = report(cx, |context, steps| unsafe {
        web_internals_compositor_scroll_state(
            internals,
            scroller.map_or(core::ptr::null_mut(), |scroller| scroller.cell().as_ptr()),
            context,
            steps,
        )
    });
    Ok(of_world_of_call(cx, scrolling_state_report(cx, report, document)))
}

pub(crate) fn recorded_async_scrolling_state<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, document) = report(cx, |context, steps| unsafe {
        web_internals_recorded_async_scrolling_state(internals, context, steps)
    });
    Ok(of_world_of_call(cx, scrolling_state_report(cx, report, document)))
}

/// The keys of the input hooks' reports whose values are nodes.
const INPUT_NODE_KEYS: &[&str] = &["scroller", "target", "document"];

pub(crate) fn take_input_trace<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report_value(cx, None, INPUT_NODE_KEYS, |context, steps| unsafe {
        web_internals_take_input_trace(internals, context, steps);
    });
    Ok(report.to_world_value(cx))
}

pub(crate) fn compositor_wheel_target_at<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report_value(cx, None, INPUT_NODE_KEYS, |context, steps| unsafe {
        web_internals_compositor_wheel_target_at(internals, x, y, delta_x, delta_y, context, steps);
    });
    Ok(report.to_world_value(cx))
}

pub(crate) fn recorded_display_list_wheel_target_at<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report_value(cx, None, INPUT_NODE_KEYS, |context, steps| unsafe {
        web_internals_recorded_display_list_wheel_target_at(internals, x, y, delta_x, delta_y, context, steps);
    });
    Ok(report.to_world_value(cx))
}

pub(crate) fn take_context_menu_request<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<Option<world::Value<'w>>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report_value(cx, None, &["target"], |context, steps| unsafe {
        web_internals_take_context_menu_request(internals, context, steps);
    });
    Ok(report.is_object().then(|| report.to_world_value(cx)))
}

/// The state of a media session as a script reads it, made of ordinary objects, or null.
fn media_session_state(cx: &BrandedCallContext<'_>, lend: impl FnOnce(*mut c_void, JsonNodeSteps)) -> Value {
    let prototype = cx.realm().intrinsics().object_prototype(cx.vm());
    report_value(cx, Some(prototype), &[], lend).0
}

pub(crate) fn active_media_session_state<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    Ok(media_session_state(cx, |context, steps| unsafe {
        web_internals_active_media_session_state(internals, context, steps);
    })
    .to_world_value(cx))
}

pub(crate) fn now_playing_state_for_testing<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    Ok(media_session_state(cx, |context, steps| unsafe {
        web_internals_now_playing_state_for_testing(internals, context, steps);
    })
    .to_world_value(cx))
}

pub(crate) fn hit_test<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    x: f64,
    y: f64,
) -> WebIdlResult<Option<world::Value<'w>>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report_value(cx, None, &["node"], |context, steps| unsafe {
        web_internals_hit_test(internals, x, y, context, steps);
    });
    Ok(report.is_object().then(|| report.to_world_value(cx)))
}

pub(crate) fn image_animation_state_for_url<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    url: UsvString,
) -> WebIdlResult<world::Value<'w>> {
    let url = Utf16String::from(url);
    let internals = this.cell().as_ptr();
    let mut exception = HookException::new();
    // SAFETY: The Internals object is live, the slot holds no exception, the URL is lent for the call, and the steps
    // outlive the call.
    let (report, succeeded) = lent_report(cx, None, &[], |context, steps| unsafe {
        web_internals_image_animation_state_for_url(&raw mut exception, internals, url.raw_identity(), context, steps)
    });
    if !succeeded {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(report.expect("C++ lends the report").to_world_value(cx))
}

/// The objects that the DevTools methods of an Internals object keep, which it keeps alive.
#[derive(Default, Trace)]
struct DevToolsObjects {
    /// The objects of the latest devtoolsGrip() or devtoolsProperties().
    object_table: OwnedObjectTable,
    /// The objects of the messages of devtoolsLog() and devtoolsLogTable(), as for a document's console.
    logged_objects: LoggedObjects,
}

static DEVTOOLS_OBJECTS_CLASS: EmbedderClass<DevToolsObjects> = EmbedderClass::new("InternalsDevToolsObjects");

impl EmbedderValue for DevToolsObjects {
    const CLASS: &'static EmbedderClass<Self> = &DEVTOOLS_OBJECTS_CLASS;
}

/// The DevTools objects of the Internals object, which this gives it the first time.
fn devtools_objects(vm: &Vm, this: &CppInterface) -> Gc<EmbedderCell<DevToolsObjects>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live.
    if let Some(devtools_objects) = NonNull::new(unsafe { web_internals_devtools_objects(internals) }) {
        // SAFETY: The Internals object keeps its live DevTools objects, which only this gives it.
        return unsafe { DEVTOOLS_OBJECTS_CLASS.downcast(devtools_objects) }.expect("the cell holds DevTools objects");
    }
    let devtools_objects = DEVTOOLS_OBJECTS_CLASS.allocate(vm, |_| DevToolsObjects::default());
    // SAFETY: The Internals object and the cell are live.
    unsafe { web_internals_set_devtools_objects(internals, devtools_objects.as_non_null().cast()) };
    devtools_objects
}

/// The text of the JSON value.
fn json_text(json: &Json) -> Utf16String {
    let mut append = |builder: &JsonBuilder, _: &ErrorSlot| {
        json.append_to(builder);
        true
    };
    let (context, steps) = json_clone_steps(&mut append);
    // SAFETY: The steps outlive the call, and C++ transfers a reference to the string.
    unsafe { Utf16String::from_raw_owned(web_internals_json_text(context, steps)) }
}

/// The steps that list the prototype and the own properties of an object into the result given their context.
type DevToolsPropertiesSteps = unsafe extern "C" fn(*mut c_void, &DebuggerObjectProperties) -> PropertiesError;

/// What DevTools lists when an object is expanded, which the steps list into the result.
fn properties_text<F: FnMut(&DebuggerObjectProperties) -> PropertiesError>(
    mut steps: F,
    with_prototype: bool,
) -> Utf16String {
    unsafe extern "C" fn run_steps<F: FnMut(&DebuggerObjectProperties) -> PropertiesError>(
        context: *mut c_void,
        result: &DebuggerObjectProperties,
    ) -> PropertiesError {
        // SAFETY: The context is the steps, which outlive the call.
        let steps = unsafe { &mut *context.cast::<F>() };
        steps(result)
    }
    let context = core::ptr::from_mut(&mut steps).cast();
    // SAFETY: The steps outlive the call, and C++ transfers a reference to the string.
    unsafe {
        Utf16String::from_raw_owned(web_internals_devtools_properties_text(
            context,
            run_steps::<F>,
            with_prototype,
        ))
    }
}

/// The grip that the DevTools console shows for a value, from a new table.
pub(crate) fn devtools_grip<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    value: world::Value<'w>,
) -> WebIdlResult<Utf16String> {
    let value = value.raw();
    let vm = cx.vm();
    let devtools_objects = devtools_objects(vm, this);
    devtools_objects.object_table.clear();
    Ok(json_text(&devtools_objects.object_table.grip(vm, value)))
}

/// What DevTools lists when an object is expanded: the names of its own properties, and the class of its prototype.
pub(crate) fn devtools_properties<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    value: world::Value<'w>,
) -> WebIdlResult<Utf16String> {
    let Some(object) = value.as_object() else {
        return Ok(Utf16String::from_utf8("not an object"));
    };
    let object = object.raw();
    let vm = cx.vm();
    let devtools_objects = devtools_objects(vm, this);
    devtools_objects.object_table.clear();
    Ok(properties_text(
        |result| {
            devtools_objects
                .object_table
                .properties_for_new_object(vm, object, result)
        },
        true,
    ))
}

/// The grips that the DevTools console shows for the arguments of one logged message. The objects stay in the same
/// table across calls, as they do for a document's console.
pub(crate) fn devtools_log(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'_>,
    arguments: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<Utf16String> {
    let vm = cx.vm();
    let devtools_objects = devtools_objects(vm, this);
    let grips = devtools_objects
        .logged_objects
        .serialize_message_arguments(vm, StoredValue::raw_values(&arguments.values()));
    Ok(json_text(&Json::Array(grips)))
}

/// The names of the own properties of a logged object, if it's still kept.
pub(crate) fn devtools_logged_properties(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    object_id: u64,
) -> WebIdlResult<Utf16String> {
    let vm = cx.vm();
    let devtools_objects = devtools_objects(vm, this);
    if !devtools_objects.logged_objects.contains(object_id) {
        return Ok(Utf16String::from_utf8("not kept"));
    }
    Ok(properties_text(
        |result| {
            devtools_objects
                .logged_objects
                .properties_for_object(vm, object_id, result)
                .unwrap_or(PropertiesError::UnknownObject)
        },
        false,
    ))
}

/// The arguments of a console.table() message, from the rows and columns that the console made of the data.
pub(crate) fn devtools_log_table<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    table_data: world::Object<'w>,
) -> WebIdlResult<Utf16String> {
    let table_data = table_data.raw();
    let vm = cx.vm();
    let devtools_objects = devtools_objects(vm, this);
    let arguments = devtools_objects
        .logged_objects
        .serialize_console_table_arguments(vm, table_data);
    Ok(json_text(&Json::Array(arguments)))
}

/// A new RTCEncodedAudioFrame whose data is a new ArrayBuffer of the bytes, without a connection that sends it.
pub(crate) fn create_encoded_audio_frame(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    bytes: Vec<u8>,
) -> WebIdlResult<Ref<RTCEncodedAudioFrame>> {
    Ok(rtc_encoded_audio_frame::create_frame_of_bytes(
        cx.vm(),
        cx.realm(),
        &bytes,
    ))
}

/// A new RTCEncodedVideoFrame whose data is a new ArrayBuffer of the bytes, without a connection that sends it.
pub(crate) fn create_encoded_video_frame(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    bytes: Vec<u8>,
) -> WebIdlResult<Ref<RTCEncodedVideoFrame>> {
    Ok(rtc_encoded_video_frame::create_frame_of_bytes(
        cx.vm(),
        cx.realm(),
        &bytes,
    ))
}

/// Whether the object is a wrapper that is preserved, so that it lives as long as the object it wraps.
pub(crate) fn wrapper_is_preserved<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    object: world::Object<'w>,
) -> WebIdlResult<bool> {
    Ok(crate::bindings::wrapper::wrapper_is_preserved(cx.vm(), object.raw()))
}

/// Clears the binding of the variable and has the next collection treat its current cell as garbage. This finds only
/// bindings of environments, not values that the bytecode generator keeps in optimized locals or registers.
pub(crate) fn set_long_stack_traces_enabled(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    enabled: bool,
) -> WebIdlResult<()> {
    cx.vm().set_keeps_long_stack_traces(enabled);
    Ok(())
}

pub(crate) fn mark_as_garbage(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    variable_name: Utf16String,
) -> WebIdlResult<()> {
    let vm = cx.vm();
    let variable_name = Utf16FlyString::from_utf16_string(&variable_name);

    // NB: A native function has no lexical environment, so the binding resolves in that of the nearest execution
    //     context that has one.
    let outer_environment = vm
        .last_execution_context_matching(|execution_context| {
            // SAFETY: The contexts on the stack are live.
            unsafe { execution_context.as_ref() }
                .lexical_environment
                .get()
                .is_some()
        })
        // SAFETY: The context is on the stack.
        .and_then(|execution_context| unsafe { execution_context.as_ref() }.lexical_environment.get());
    let Some(outer_environment) = outer_environment else {
        return Ok(vm.throw_completion(
            ErrorKind::ReferenceError,
            ErrorType::UnknownIdentifier,
            &[&variable_name],
        )?);
    };

    let reference = vm.resolve_binding(&variable_name, Strict::No, Some(outer_environment))?;
    if reference.is_unresolvable() {
        return Ok(vm.throw_completion(
            ErrorKind::ReferenceError,
            ErrorType::UnknownIdentifier,
            &[&variable_name],
        )?);
    }
    let environment = reference.base_environment();
    let value = environment.get_binding_value(vm, &variable_name, false)?;

    if !can_be_held_weakly(value) {
        return Ok(vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotBeHeldWeakly, &[&value])?);
    }

    environment.set_mutable_binding(vm, &variable_name, Value::UNDEFINED, false)?;
    environment.delete_binding(vm, &variable_name)?;
    vm.heap().uproot_cell(value.as_cell());
    // NB: A wrapper's wrappable is a cell of its own, so a stale stack word that points at it could still keep it
    //     alive.
    if value.is_object()
        && let Some(wrappable) = wrappable_of(&value.as_object())
    {
        // SAFETY: The wrappable of a live wrapper is a live cell.
        vm.heap().uproot_cell(unsafe { Gc::from_non_null(wrappable) });
    }
    Ok(())
}

/// Whether the object is an event target that has pending activity in the window of the document, if one is given,
/// or else in its relevant global object.
pub(crate) fn has_pending_activity<'w>(
    _this: &CppInterface,
    _cx: &mut BrandedCallContext<'w>,
    object: world::Object<'w>,
    document: Option<CppInterface>,
) -> WebIdlResult<bool> {
    let object = object.raw();
    let Some(wrappable) = wrappable_of(&object) else {
        return Ok(false);
    };
    let document = document.map_or(core::ptr::null_mut(), |document| document.cell_ptr().as_ptr());
    let relevant_global = wrappable_of(&object.shape().realm().global_object())
        .expect("the global object of a realm of LibWeb is a wrapper");
    // SAFETY: The wrapper keeps its wrappable alive, the wrapper of the document its document, and the realm its global
    //         object.
    Ok(unsafe { web_internals_has_pending_activity(wrappable, document, relevant_global) })
}

/// Whether both values are ECMAScript functions that run the same compiled code.
pub(crate) fn functions_share_code<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    a: world::Value<'w>,
    b: world::Value<'w>,
) -> WebIdlResult<bool> {
    let (a, b) = (a.raw(), b.raw());
    if !a.is_function() || !b.is_function() {
        return Ok(false);
    }
    Ok(js_functions_share_code(cx.vm(), a.as_function(), b.as_function()))
}

/// Whether the object is in the realm of a window whose associated document has been destroyed.
pub(crate) fn is_in_realm_of_destroyed_document<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    object: world::Object<'w>,
) -> WebIdlResult<bool> {
    let object = object.raw();
    // An object in the empty realm, such as the WindowProxy of a navigable that another process hosts, is in the realm
    // of no document.
    let realm = object.shape().realm();
    if realm == cx.vm().empty_realm() {
        return Ok(false);
    }
    let Some(global) = wrappable_of(&realm.global_object()) else {
        return Ok(false);
    };
    // SAFETY: The realm keeps its global object alive, and that its wrappable.
    Ok(unsafe { web_internals_window_has_destroyed_document(global) })
}

/// The HTML::Window of the object, a WindowProxy or a Window, if it has one.
fn window_of_object(object: Gc<Object>) -> Option<NonNull<c_void>> {
    let window_proxy = window_proxy_from_object(object).map_or(core::ptr::null_mut(), window_proxy_cell);
    let wrappable = wrappable_of(&object).map_or(core::ptr::null_mut(), NonNull::as_ptr);
    // SAFETY: The object keeps its WindowProxy or its wrappable alive.
    NonNull::new(unsafe { web_internals_window_of(window_proxy, wrappable) })
}

/// The number of active timers of the window of the object, a WindowProxy or a Window.
pub(crate) fn active_timer_count<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    object: world::Object<'w>,
) -> WebIdlResult<u64> {
    Ok(timers_of_window_object(cx.vm(), object.raw()).map_or(0, |timers| timers.active_timer_count() as u64))
}

/// The IDs of the active timers of the window of the object, a WindowProxy or a Window.
pub(crate) fn active_timer_ids<'w>(
    _this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    object: world::Object<'w>,
) -> WebIdlResult<Vec<i32>> {
    Ok(timers_of_window_object(cx.vm(), object.raw()).map_or_else(Vec::new, |timers| timers.active_timer_ids()))
}

/// The timers of the window of the object, a WindowProxy or a Window, if it has one that armed any.
fn timers_of_window_object(vm: &Vm, object: Gc<Object>) -> Option<GlobalTimersRef> {
    let window = window_of_object(object)?;
    // SAFETY: The object keeps its window alive.
    timers_of_window_if_any(vm, &unsafe { CppWindow::from_raw(window.as_ptr()) })
}

/// The timers of the Window of the Internals object.
fn timers_of_internals_window(cx: &BrandedCallContext<'_>) -> GlobalTimersRef {
    // NB: The realm of the call is that of the Internals object, whose relevant global object is its window.
    let vm = cx.vm();
    timers_of(vm, settings_object_of_realm(vm, cx.realm()).global_object())
}

/// Sets the interval between the wake-ups that the timers of the window wait for while its document is hidden.
pub(crate) fn set_hidden_document_timer_wake_up_interval(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    milliseconds: f64,
) -> WebIdlResult<()> {
    timers_of_internals_window(cx).set_hidden_document_timer_wake_up_interval(milliseconds);
    Ok(())
}

/// Sets the interval between the rarer wake-ups of the chained timers of the window once its document has been hidden
/// for the grace period, and the grace periods for a document that had or had not finished loading as it hid.
pub(crate) fn set_hidden_document_intensive_timer_throttling(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    wake_up_interval: f64,
    grace_period_once_loaded: f64,
    grace_period_while_loading: f64,
) -> WebIdlResult<()> {
    timers_of_internals_window(cx).set_hidden_document_intensive_timer_throttling(
        wake_up_interval,
        grace_period_once_loaded,
        grace_period_while_loading,
    );
    Ok(())
}

/// Defines the internals property of the global object of the realm, a Window, whose value is the wrapper in the realm
/// of the Internals object that C++ created for the window.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, and `internals` the cell of a live Internals object.
pub(crate) unsafe fn define_internals_property(realm: Gc<Realm>, internals: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, internals) };
    realm.global_object().define_direct_property(
        vm,
        &PropertyKey::from_utf8("internals"),
        Value::from_object(wrapper),
        DEFAULT_ATTRIBUTES,
    );
}

/// The completion value of the script, run in the realm of the window of the Internals object in the world of the name,
/// which script of the world of the call gets as it is: tests reach into another world through it, see
/// [ReturnsValuesOfOtherWorlds] in Meta/Generators/libweb_bindings/REALM_POLICY.md. An object of WebAssembly is the
/// exception: it reaches the world of the call as through any other way between worlds, as a clone or null, since the
/// objects of WebAssembly of a world are not made for script of another (see is_object_of_webassembly()).
pub(crate) fn evaluate_in_world(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'_>,
    world_name: Utf16String,
    source: Utf16String,
) -> WebIdlResult<ValueOfOtherWorlds> {
    let vm = cx.vm();
    // SAFETY: The Internals object is live, and the name is lent for the call.
    let cell = unsafe { web_internals_world_realm_execution_context(this.cell().as_ptr(), world_name.raw_identity()) };
    // SAFETY: LibWeb returns the RealmExecutionContext cell of the world, which the window of the Internals object keeps
    //         alive.
    let execution_context = unsafe { realm_execution_context_of_cell(cell) };
    // SAFETY: The Internals object keeps the context and its realm alive.
    let realm = unsafe { execution_context.as_ref() }
        .realm()
        .expect("a realm execution context has a realm");
    // NB: The script is a classic script of the world, as the content script of an extension is, which is the
    //     referencing script of what it imports.
    let settings_object = settings_object_of_realm(vm, realm);
    // SAFETY: The settings object and the realm are live, and the source is given up.
    let script = unsafe {
        web_internals_create_world_script(settings_object.as_ptr(), realm.as_ptr().cast(), source.into_raw())
    };
    let state = javascript_state_of(script);
    let Some(script) = state.script_record() else {
        return Err(Throw::new(state.parse_error()).into());
    };
    vm.push_execution_context(execution_context);
    let result = vm.run_script(script, None);
    assert_eq!(vm.pop_execution_context(), execution_context);
    let for_world_of_call = |value: Value| {
        if value.is_object() && is_object_of_webassembly(value.as_object()) {
            return value.to_world_value(cx).raw();
        }
        value
    };
    match result {
        Ok(value) => Ok(ValueOfOtherWorlds::new(for_world_of_call(value))),
        Err(throw) => Err(Throw::new(for_world_of_call(throw.value())).into()),
    }
}

/// The associated Document of the window of the Internals object.
fn associated_document<'c>(cx: &'c BrandedCallContext<'_>) -> &'c NodeCell {
    // SAFETY: The window keeps its associated Document alive across the call.
    unsafe {
        &*realm_window_associated_document(cx.realm())
            .cast_const()
            .cast::<NodeCell>()
    }
}

pub(crate) fn take_layout_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(Utf16String::from_utf8(&render_state_testing::take_layout_trace(
        cx,
        associated_document(cx),
    )))
}

pub(crate) fn begin_display_list_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::set_recording_trace_enabled(cx, associated_document(cx), true);
    Ok(())
}

pub(crate) fn take_display_list_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    let document = associated_document(cx);
    render_state_testing::set_recording_trace_enabled(cx, document, false);
    Ok(Utf16String::from_utf8(&render_state_testing::take_recording_traces(
        cx, document,
    )))
}

pub(crate) fn begin_visual_context_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::begin_visual_context_trace(cx, associated_document(cx));
    Ok(())
}

pub(crate) fn take_visual_context_trace(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Utf16String> {
    Ok(render_state_testing::take_visual_context_trace(
        cx,
        associated_document(cx),
    ))
}

pub(crate) fn style_self_check(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
    Ok(render_state_testing::style_self_check(cx, associated_document(cx))
        .iter()
        .map(|line| Utf16String::from_utf8(line))
        .collect())
}

pub(crate) fn begin_style_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::begin_style_trace(cx, associated_document(cx));
    Ok(())
}

pub(crate) fn take_style_trace(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(render_state_testing::take_style_trace(cx, associated_document(cx)))
}

pub(crate) fn html_collection_has_valid_cache(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    collection: AnyHTMLCollection,
) -> WebIdlResult<bool> {
    let collection = match &collection {
        AnyHTMLCollection::HTMLCollection(collection) => collection.collection(),
        AnyHTMLCollection::HTMLFormControlsCollection(collection) => collection.parent().collection(),
        AnyHTMLCollection::HTMLOptionsCollection(collection) => collection.parent().collection(),
    };
    Ok(has_valid_cache(cx, collection))
}

pub(crate) fn create_internal_animation_timeline(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<InternalAnimationTimeline>> {
    let record = TimelineRecordRef::new(
        NonNull::from(associated_document(cx)).cast(),
        TimelineDescription::Internal,
    );
    let AnyAnimationTimeline::InternalAnimationTimeline(timeline) = timeline_object_of_record(cx.vm(), &record) else {
        unreachable!("the record is of an internal timeline");
    };
    Ok(timeline)
}

pub(crate) fn has_animation_frame_callbacks(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    let window = window_cell_of_global_object(cx.realm().global_object()).expect("the global object is a Window");
    // SAFETY: The global object keeps its Window alive.
    Ok(web_html_global_scope_has_animation_frame_callbacks(unsafe {
        window.cast().as_ref()
    }))
}

pub(crate) fn web_content_process_id(_this: &CppInterface, _cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(std::process::id() as i32)
}

pub(crate) fn force_parallel_layout(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::force_parallel_layout(cx, associated_document(cx));
    Ok(())
}

pub(crate) fn verify_reused_layouts(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::verify_reused_layouts(cx, associated_document(cx));
    Ok(())
}

pub(crate) fn panic_render_state_for_testing(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    render_state_testing::panic_render_state(cx, associated_document(cx));
    Ok(())
}

pub(crate) fn discard_decoded_image_frames(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
    Ok(libweb_rust::html::bitmap_image::discard_all_discardable_frames(cx) as u64)
}

/// The time `frame_time_ms` milliseconds after the time origin of the window of the Internals object, in nanoseconds.
fn frame_time_nanoseconds(cx: &BrandedCallContext<'_>, frame_time_ms: f64) -> i64 {
    let frame_time = settings_object_of_realm(cx.vm(), cx.realm()).time_origin() + frame_time_ms;
    (frame_time * 1_000_000.0) as i64
}

pub(crate) fn inject_clock_tick(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    frame_time_ms: f64,
    viewport_scroll_y: Option<f64>,
) -> WebIdlResult<()> {
    let document = associated_document(cx);
    let scroll_offset = viewport_scroll_y.map(|y| (document, 0.0, y));
    render_state_testing::inject_clock_tick(cx, document, frame_time_nanoseconds(cx, frame_time_ms), scroll_offset);
    Ok(())
}

pub(crate) fn inject_clock_tick_scrolling_element(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    frame_time_ms: f64,
    scroller: CppInterface,
    x: f64,
    y: f64,
) -> WebIdlResult<()> {
    let scroller = node_of_wrapper(scroller);
    let scroll_offset = Some((scroller.cell(), x, y));
    render_state_testing::inject_clock_tick(
        cx,
        associated_document(cx),
        frame_time_nanoseconds(cx, frame_time_ms),
        scroll_offset,
    );
    Ok(())
}

pub(crate) fn inject_hover_pointer_left(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    frame_time_ms: f64,
) -> WebIdlResult<()> {
    render_state_testing::inject_pointer_left(cx, associated_document(cx), frame_time_nanoseconds(cx, frame_time_ms));
    Ok(())
}

pub(crate) fn inject_pointer_rests_on_moving_content(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    frame_time_ms: f64,
) -> WebIdlResult<()> {
    render_state_testing::inject_pointer_rest(cx, associated_document(cx), frame_time_nanoseconds(cx, frame_time_ms));
    Ok(())
}

pub(crate) fn clock_lane_state(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    document: CppInterface,
) -> WebIdlResult<Utf16String> {
    Ok(Utf16String::from_utf8(render_state_testing::clock_lane_state(
        cx,
        node_of_wrapper(document).cell(),
    )))
}

pub(crate) fn clock_lane_is_coming(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    document: CppInterface,
) -> WebIdlResult<bool> {
    Ok(render_state_testing::clock_lane_is_coming(
        cx,
        node_of_wrapper(document).cell(),
    ))
}

pub(crate) fn presented_color(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
    pseudo_element: Option<Utf16String>,
) -> WebIdlResult<Option<Utf16String>> {
    Ok(render_state_testing::presented_color(
        cx,
        node_of_wrapper(element).cell(),
        pseudo_element.as_ref(),
    ))
}

pub(crate) fn presented_selection(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(render_state_testing::selection(cx, associated_document(cx), true))
}

pub(crate) fn painted_selection(_this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(render_state_testing::selection(cx, associated_document(cx), false))
}

pub(crate) fn presented_border_box(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
) -> WebIdlResult<Option<Ref<DOMRect>>> {
    Ok(
        render_state_testing::presented_border_box(cx, node_of_wrapper(element).cell()).map(|rect| {
            allocate(cx.vm(), |_| {
                DOMRect::new(
                    rect.x.to_double(),
                    rect.y.to_double(),
                    rect.width.to_double(),
                    rect.height.to_double(),
                )
            })
        }),
    )
}

pub(crate) fn presented_scroll_offset(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    scroller: CppInterface,
) -> WebIdlResult<Option<Ref<DOMPointReadOnly>>> {
    Ok(
        render_state_testing::presented_scroll_offset(cx, node_of_wrapper(scroller).cell()).map(|offset| {
            allocate(cx.vm(), |_| {
                DOMPointReadOnly::new(offset.x.to_double(), offset.y.to_double(), 0.0, 1.0)
            })
        }),
    )
}

pub(crate) fn presented_compositor_animations(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
) -> WebIdlResult<Option<Vec<Utf16String>>> {
    Ok(
        render_state_testing::presented_compositor_animations(cx, node_of_wrapper(element).cell())
            .map(|properties| properties.into_iter().map(Utf16String::from_utf8).collect()),
    )
}

pub(crate) fn presented_opacity(
    _this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
) -> WebIdlResult<Option<f64>> {
    Ok(render_state_testing::presented_opacity(cx, node_of_wrapper(element).cell()).map(f64::from))
}
