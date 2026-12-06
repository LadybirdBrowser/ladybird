/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebUI, the interface through which the pages of the browser's own UI send messages to it.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Root, Value};

use crate::bindings::conversions::CppInterface;
use crate::bindings::{CallContext, WebIdlResult};
use crate::webdriver::json::{ErrorSlot, JsonBuilder, JsonCloneSteps, Session, json_clone_steps};

unsafe extern "C" {
    /// The browsing context of the document of the WebUI, or null if it has none.
    fn web_internals_web_ui_browsing_context(web_ui: *mut c_void) -> *mut c_void;

    /// Sends the message of the name whose data is the result of the JSON clone steps, which LibWeb runs given the
    /// context.
    fn web_internals_web_ui_send_message(web_ui: *mut c_void, name: usize, context: *mut c_void, steps: JsonCloneSteps);
}

pub(crate) fn send_message(
    this: &CppInterface,
    cx: &mut CallContext,
    name: Utf16String,
    data: Value,
) -> WebIdlResult<()> {
    let vm = cx.vm();
    let web_ui = this.cell();
    // SAFETY: The WebUI is live.
    let browsing_context = unsafe { web_internals_web_ui_browsing_context(web_ui.as_ptr()) };
    if browsing_context.is_null() {
        return Ok(());
    }

    let data = Root::new(vm, data);
    let mut steps = |builder: &JsonBuilder, error: &ErrorSlot| {
        // SAFETY: The document of the WebUI keeps its browsing context alive.
        let mut session = unsafe { Session::new(vm, browsing_context, error) };
        session.json_clone(builder, data.value()).is_ok()
    };
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The WebUI and the name are live, and the context outlives the call.
    unsafe {
        web_internals_web_ui_send_message(web_ui.as_ptr(), name.raw_identity(), context, steps);
    }
    Ok(())
}
