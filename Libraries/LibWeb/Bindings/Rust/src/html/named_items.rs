/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The named items of a Window and a Document, which C++ finds and the bindings convert to JS values in the realm of
//! the named properties lookup.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{Gc, Realm, Value, Vm};

use crate::bindings::conversions::window_proxy_in_realm;
use crate::bindings::world::with_call_context;
use crate::bindings::wrapper::wrap_wrappable_in_realm;

/// The kind of a named item that C++ writes, HTML::NamedItemKind.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ returns the kinds")]
enum NamedItemKind {
    None = 0,
    WindowProxy = 1,
    Wrappable = 2,
}

unsafe extern "C" {
    /// The named item of the window with the name, which C++ writes to `item`: a HTML::WindowProxy or a
    /// Bindings::Wrappable.
    fn web_html_window_named_item(window: NonNull<c_void>, name: usize, item: &mut *mut c_void) -> NamedItemKind;

    /// The named item of the document with the name, which C++ writes to `item`: a HTML::WindowProxy or a
    /// Bindings::Wrappable.
    fn web_dom_document_named_item(document: NonNull<c_void>, name: usize, item: &mut *mut c_void) -> NamedItemKind;
}

/// The item as a JS value in the realm, or `none` if there is none.
fn named_item_value(realm: Gc<Realm>, kind: NamedItemKind, item: *mut c_void, none: Value) -> Value {
    let vm = Vm::of_this_thread();
    match kind {
        NamedItemKind::None => none,
        NamedItemKind::WindowProxy => {
            with_call_context(vm, realm, |cx| {
                // SAFETY: C++ writes a live WindowProxy.
                unsafe { window_proxy_in_realm(cx, item) }
                    .map_or(none, |window_proxy| Value::from_object(window_proxy.wrapper()))
            })
        }
        NamedItemKind::Wrappable => {
            let wrappable = NonNull::new(item).expect("C++ writes the wrappable of a named item");
            // SAFETY: The realm is live, and C++ writes a live wrappable.
            Value::from_object(unsafe { wrap_wrappable_in_realm(vm, realm, wrappable) })
        }
    }
}

/// The named item of the window with the name, https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object,
/// as a JS value in the realm, or undefined, for the named properties object of the window.
pub(crate) fn window_named_item_value(realm: Gc<Realm>, window: NonNull<c_void>, name: &Utf16FlyString) -> Value {
    let mut item = core::ptr::null_mut();
    // SAFETY: The caller lends a live window and name.
    let kind = unsafe { web_html_window_named_item(window, name.raw_identity(), &mut item) };
    named_item_value(realm, kind, item, Value::UNDEFINED)
}

/// The named item of the document with the name, https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem,
/// as a JS value in the realm, or null, for the named property getter of the document.
pub(crate) fn document_named_item_value(realm: Gc<Realm>, document: NonNull<c_void>, name: &Utf16FlyString) -> Value {
    let mut item = core::ptr::null_mut();
    // SAFETY: The caller lends a live document and name.
    let kind = unsafe { web_dom_document_named_item(document, name.raw_identity(), &mut item) };
    named_item_value(realm, kind, item, Value::NULL)
}
