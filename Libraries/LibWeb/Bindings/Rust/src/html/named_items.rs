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

use libweb_rust::dom::bindings::{self as dom_bindings, FormNamedItem};

use crate::bindings::conversions::{ToJs, window_proxy_in_realm};
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::interface::cell_from_abi;
use crate::bindings::world::with_call_context;
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::html::radio_node_list::RadioNodeList;

/// The kind of a named item that C++ writes, HTML::NamedItemKind.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ returns the kinds")]
enum NamedItemKind {
    None = 0,
    WindowProxy = 1,
    Wrappable = 2,
    HTMLCollection = 3,
}

unsafe extern "C" {
    /// The named item of the window with the name, which C++ writes to `item`: a HTML::WindowProxy, a
    /// Bindings::Wrappable or a DOM::HTMLCollection.
    fn web_html_window_named_item(window: NonNull<c_void>, name: usize, item: &mut *mut c_void) -> NamedItemKind;

    /// The named item of the document with the name, which C++ writes to `item`: a HTML::WindowProxy, a
    /// Bindings::Wrappable or a DOM::HTMLCollection.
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
        NamedItemKind::HTMLCollection => {
            // SAFETY: C++ writes the live cell of an HTMLCollection.
            let collection = unsafe { cell_from_abi::<HTMLCollection>(item) };
            with_call_context(vm, realm, |cx| collection.to_js(cx)).expect("wrapping an object does not throw")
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

/// The named item of the form with the name, https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem, as a
/// JS value in the realm, or undefined, for the named property getter of the form.
pub(crate) fn form_named_item_value(realm: Gc<Realm>, form: DomNode, name: &Utf16FlyString) -> Value {
    with_call_context(Vm::of_this_thread(), realm, |cx| {
        // SAFETY: The node is wrapped before anything calls into C++.
        match unsafe { dom_bindings::form_element_named_item(cx, form.cell(), name) } {
            FormNamedItem::None => Value::UNDEFINED,
            FormNamedItem::One(node) => Value::from_object(wrap_node(cx, node_of(node))),
            FormNamedItem::Many(filter) => RadioNodeList::create(cx.vm(), form.cell(), filter, name.clone())
                .to_js(cx)
                .expect("wrapping an object does not throw"),
        }
    })
}
