/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebUI, the interface through which the pages of the browser's own UI send messages to it.

use ak::Utf16String;
use libjs_rust::api::{DEFAULT_ATTRIBUTES, PropertyKey, Trace, Value};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Wrappable, allocate, wrap};
use crate::bindings::world::{self, BrandedCallContext, with_call_context};

#[derive(Trace)]
pub(crate) struct WebUI {
    window: CppWindow,
}

impl Wrappable for WebUI {}

impl WebUI {
    pub(crate) fn send_message<'w>(
        &self,
        cx: &BrandedCallContext<'w>,
        name: Utf16String,
        data: world::Value<'w>,
    ) -> WebIdlResult<()> {
        if let Some(browsing_context) = self.window.browsing_context() {
            self.window
                .page_client()
                .received_message_from_web_ui(cx.vm(), &browsing_context, &name, data.raw());
        }
        Ok(())
    }
}

/// The property of the window through which a page of the browser's own UI reaches its WebUI.
fn ladybird_property() -> PropertyKey {
    PropertyKey::from_utf8("ladybird")
}

#[unsafe(no_mangle)]
pub extern "C" fn web_internals_install_web_ui(window: &LentCppCell<cpp_class::Window>) {
    let vm = window.vm();
    let window = CppWindow::from_lent(window);
    let realm = window.realm();
    let web_ui = allocate(vm, |_| WebUI { window });
    let wrapper = with_call_context(vm, realm, |cx| wrap(cx, web_ui));
    realm.global_object().define_direct_property(
        vm,
        &ladybird_property(),
        Value::from_object(wrapper),
        DEFAULT_ATTRIBUTES,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_internals_uninstall_web_ui(window: &LentCppCell<cpp_class::Window>) {
    let vm = window.vm();
    let realm = CppWindow::from_lent(window).realm();
    let _ = realm.global_object().internal_delete(vm, &ladybird_property());
}
