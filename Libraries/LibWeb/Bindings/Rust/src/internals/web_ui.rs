/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebUI, the interface through which the pages of the browser's own UI send messages to it.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{DEFAULT_ATTRIBUTES, PropertyKey, Root, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::world::{self, BrandedCallContext};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::webdriver::json::{ErrorSlot, JsonBuilder, JsonCloneSteps, Session, json_clone_steps};

unsafe extern "C" {
    /// The browsing context of the document of the WebUI, or null if it has none.
    fn web_internals_web_ui_browsing_context(web_ui: *mut c_void) -> *mut c_void;

    /// Sends the message of the name whose data is the result of the JSON clone steps, which LibWeb runs given the
    /// context.
    fn web_internals_web_ui_send_message(web_ui: *mut c_void, name: usize, context: *mut c_void, steps: JsonCloneSteps);
}

pub(crate) fn send_message<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    name: Utf16String,
    data: world::Value<'w>,
) -> WebIdlResult<()> {
    let vm = cx.vm();
    let web_ui = this.cell();
    // SAFETY: The WebUI is live.
    let browsing_context = unsafe { web_internals_web_ui_browsing_context(web_ui.as_ptr()) };
    if browsing_context.is_null() {
        return Ok(());
    }

    let data = Root::new(vm, data.raw());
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

/// The property of the window through which a page of the browser's own UI reaches its WebUI.
fn ladybird_property() -> PropertyKey {
    PropertyKey::from_utf8("ladybird")
}

/// Defines the WebUI as the ladybird property of the global object of the realm of the settings object, the main world
/// realm of the WebUI's document.
///
/// # Safety
///
/// `settings` must be a live environment settings object, and `web_ui` a live WebUI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_internals_install_web_ui(settings: *mut c_void, web_ui: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live settings object.
    let realm = unsafe { CppEnvironmentSettingsObject::from_raw(settings) }.realm();
    // SAFETY: The caller passes a live WebUI, and the realm is one of LibWeb.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, web_ui) };
    realm.global_object().define_direct_property(
        vm,
        &ladybird_property(),
        Value::from_object(wrapper),
        DEFAULT_ATTRIBUTES,
    );
}

/// Deletes the ladybird property of the global object of the realm of the settings object.
///
/// # Safety
///
/// `settings` must be a live environment settings object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_internals_uninstall_web_ui(settings: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live settings object.
    let realm = unsafe { CppEnvironmentSettingsObject::from_raw(settings) }.realm();
    let _ = realm.global_object().internal_delete(vm, &ladybird_property());
}
