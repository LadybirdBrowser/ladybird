/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Internals, the interface through which tests reach into the engine.

use core::ffi::c_void;

use libjs_rust::api::{Gc, Object, PropertyKey, Value};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_node_in_realm;
use crate::bindings::{CallContext, WebIdlResult};
use crate::webdriver::json::{JsonNode, JsonNodeSteps, js_value_of_json_nodes, json_node_steps};

unsafe extern "C" {
    fn web_internals_compare_layout_tree_with_full_rebuild(
        internals: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_style_engine_counters(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_style_memory_report(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_layout_memory_report(internals: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);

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
}

/// The report that the given C++ function lends, as a script reads it: made of objects without a prototype, with the
/// result of the function.
fn report<R>(cx: &CallContext, lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R) -> (Gc<Object>, R) {
    let vm = cx.vm();
    let realm = cx.realm();
    let mut report = None;
    let mut steps = |nodes: &[JsonNode<'_>]| {
        report = Some(js_value_of_json_nodes(vm, realm, nodes, None).as_object());
    };
    let (context, steps) = json_node_steps(&mut steps);
    let result = lend(context, steps);
    (report.expect("C++ lends the report"), result)
}

/// A scrolling state report as a script reads it, with the document it is the state of.
fn scrolling_state_report(cx: &CallContext, report: Gc<Object>, document: *const NodeCell) -> Gc<Object> {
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

pub(crate) fn compare_layout_tree_with_full_rebuild(
    this: &CppInterface,
    cx: &mut CallContext,
) -> WebIdlResult<Gc<Object>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_compare_layout_tree_with_full_rebuild(internals, context, steps);
    });
    Ok(report)
}

pub(crate) fn style_engine_counters(this: &CppInterface, cx: &mut CallContext) -> WebIdlResult<Gc<Object>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_style_engine_counters(internals, context, steps);
    });
    Ok(report)
}

pub(crate) fn style_memory_report(this: &CppInterface, cx: &mut CallContext) -> WebIdlResult<Gc<Object>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_style_memory_report(internals, context, steps);
    });
    Ok(report)
}

pub(crate) fn layout_memory_report(this: &CppInterface, cx: &mut CallContext) -> WebIdlResult<Gc<Object>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_layout_memory_report(internals, context, steps);
    });
    Ok(report)
}

pub(crate) fn compositor_scroll_state(
    this: &CppInterface,
    cx: &mut CallContext,
    scroller: Option<CppInterface>,
) -> WebIdlResult<Gc<Object>> {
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
    Ok(scrolling_state_report(cx, report, document))
}

pub(crate) fn recorded_async_scrolling_state(this: &CppInterface, cx: &mut CallContext) -> WebIdlResult<Gc<Object>> {
    let internals = this.cell().as_ptr();
    // SAFETY: The Internals object is live, and the steps outlive the call.
    let (report, document) = report(cx, |context, steps| unsafe {
        web_internals_recorded_async_scrolling_state(internals, context, steps)
    });
    Ok(scrolling_state_report(cx, report, document))
}
