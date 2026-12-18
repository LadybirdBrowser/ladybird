/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The named items of a Window, a Document and a form element, as JS values in the realm of the named properties lookup.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{Gc, Realm, Value, Vm};

use libweb_rust::dom::bindings::{self as dom_bindings, CollectionNames, FormNamedItem, NamedElement};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::{ToJs, window_proxy_in_realm};
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::html::navigable_container::{NavigableContainerSteps, navigable_container_steps};
use crate::html::radio_node_list::RadioNodeList;

unsafe extern "C" {
    /// Runs the steps of the named item of the window with the name that its navigables answer, which C++ keeps:
    /// returns whether the named objects of the window with the name contain a navigable, and writes the active
    /// WindowProxy that the named item then is, or null, to `window_proxy`. Writes the window's associated Document to
    /// `document`.
    fn web_html_window_named_navigable(
        window: NonNull<c_void>,
        name: usize,
        window_proxy: &mut *mut c_void,
        document: &mut *const NodeCell,
    ) -> bool;
}

/// The WindowProxy as a JS value in the realm, or `none` if it is null.
fn window_proxy_value(cx: &BrandedCallContext<'_>, window_proxy: *mut c_void, none: Value) -> Value {
    // SAFETY: C++ returns a live WindowProxy, or null.
    unsafe { window_proxy_in_realm(cx, window_proxy) }
        .map_or(none, |window_proxy| Value::from_object(window_proxy.wrapper()))
}

/// The element as a JS value, or an HTMLCollection rooted at the document whose filter matches the named elements.
fn named_element_value(
    cx: &BrandedCallContext<'_>,
    document: &NodeCell,
    element: NamedElement<'_>,
    name: &Utf16FlyString,
) -> Value {
    match element {
        NamedElement::One(element) => Value::from_object(wrap_node(cx, node_of(element))),
        NamedElement::Collection(filter) => HTMLCollection::create(
            cx.vm(),
            document,
            filter,
            CollectionNames {
                name: Some(name.clone()),
                ..CollectionNames::default()
            },
        )
        .to_js(cx)
        .expect("wrapping an object does not throw"),
    }
}

/// The named item of the window with the name, https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object,
/// as a JS value in the realm, or undefined, for the named properties object of the window.
pub(crate) fn window_named_item_value(realm: Gc<Realm>, window: NonNull<c_void>, name: &Utf16FlyString) -> Value {
    let mut window_proxy = core::ptr::null_mut();
    let mut document = core::ptr::null();
    // SAFETY: The caller lends a live window and name.
    let has_navigable =
        unsafe { web_html_window_named_navigable(window, name.raw_identity(), &mut window_proxy, &mut document) };
    with_call_context(Vm::of_this_thread(), realm, |cx| {
        // 2. If objects contains a navigable, then:
        //    ...
        //    2. Return container's content navigable's active WindowProxy.
        if has_navigable {
            return window_proxy_value(cx, window_proxy, Value::UNDEFINED);
        }
        // SAFETY: C++ writes the window's live associated Document.
        let document = unsafe { &*document };
        // 3. Otherwise, if objects has only one element, return that element.
        // 4. Otherwise return an HTMLCollection rooted at window's associated Document,
        //    whose filter matches only named objects of window with the name name. (By definition, these will all be elements.)
        // SAFETY: The node is wrapped before anything calls into C++.
        let element = unsafe { dom_bindings::window_named_element(cx, document, name) };
        named_element_value(cx, document, element, name)
    })
}

/// The named item of the document with the name, https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem,
/// as a JS value in the realm, or null, for the named property getter of the document.
pub(crate) fn document_named_item_value(realm: Gc<Realm>, document: &NodeCell, name: &Utf16FlyString) -> Value {
    with_call_context(Vm::of_this_thread(), realm, |cx| {
        // 1. Let elements be the list of named elements with the name name that are in a document tree with the Document as their root.
        // NOTE: There will be at least one such element, since the algorithm would otherwise not have been invoked by Web IDL.
        // SAFETY: Nothing calls into C++ before the element is used.
        let element = unsafe { dom_bindings::document_named_element(cx, document, name) };

        // 2. If elements has only one element, and that element is an iframe element, and that iframe element's content navigable is not null,
        //    then return the active WindowProxy of the element's content navigable.
        if let NamedElement::One(element) = element {
            let iframe = node_of(element);
            // SAFETY: The element is live.
            let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(NonNull::from(element).cast()) };
            if class_id.is_a(NodeClassId::HTMLIFrameElement)
                && !navigable_container_steps(&iframe, NavigableContainerSteps::ContentNavigable).is_null()
            {
                let window_proxy =
                    navigable_container_steps(&iframe, NavigableContainerSteps::ContentNavigableActiveWindowProxy);
                return window_proxy_value(cx, window_proxy, Value::NULL);
            }
        }

        // 3. Otherwise, if elements has only one element, return that element.
        // 4. Otherwise return an HTMLCollection rooted at the Document node, whose filter matches only named elements with the name name.
        named_element_value(cx, document, element, name)
    })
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
