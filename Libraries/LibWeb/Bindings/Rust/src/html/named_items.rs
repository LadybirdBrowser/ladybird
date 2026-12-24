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
use libweb_rust::html::navigable_container::active_window_proxy_of_content_navigable;

use crate::bindings::conversions::{ToJs, window_proxy_in_realm};
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::global_object::CppWindow;
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::html::radio_node_list::RadioNodeList;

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
    element: NamedElement,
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
pub(crate) fn window_named_item_value(realm: Gc<Realm>, window: &CppWindow, name: &Utf16FlyString) -> Value {
    let vm = Vm::of_this_thread();
    let document = window.associated_document();
    with_call_context(vm, realm, |cx| {
        // 1. Let objects be the list of named objects of window with the name name.
        // NOTE: There will be at least one such object, since the algorithm would otherwise not have been invoked by Web IDL.
        // NB: libweb_rust finds the elements among the named objects, see Rust/src/html/named_properties.rs.
        // Named objects of Window object window with the name name, for the purposes of the above algorithm, consist of the following:
        // document-tree child navigables of window's associated Document whose target name is name;
        let children = document.document_tree_child_navigables(vm);

        // 2. If objects contains a navigable, then:
        //    1. Let container be the first navigable container in window's associated Document's descendants whose content navigable is in objects.
        //    NB: The document-tree child navigables are in the tree order of their containers.
        if let Some(navigable) = children
            .values()
            .iter()
            .find(|navigable| navigable.target_name_is(name))
        {
            // 2. Return container's content navigable's active WindowProxy.
            return window_proxy_value(cx, navigable.active_window_proxy(), Value::UNDEFINED);
        }

        // 3. Otherwise, if objects has only one element, return that element.
        // 4. Otherwise return an HTMLCollection rooted at window's associated Document,
        //    whose filter matches only named objects of window with the name name. (By definition, these will all be elements.)
        let element = dom_bindings::window_named_element(cx, document.cell(), name);
        named_element_value(cx, document.cell(), element, name)
    })
}

/// The named item of the document with the name, https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem,
/// as a JS value in the realm, or null, for the named property getter of the document.
pub(crate) fn document_named_item_value(realm: Gc<Realm>, document: &NodeCell, name: &Utf16FlyString) -> Value {
    with_call_context(Vm::of_this_thread(), realm, |cx| {
        // 1. Let elements be the list of named elements with the name name that are in a document tree with the Document as their root.
        // NOTE: There will be at least one such element, since the algorithm would otherwise not have been invoked by Web IDL.
        let element = dom_bindings::document_named_element(cx, document, name);

        // 2. If elements has only one element, and that element is an iframe element, and that iframe element's content navigable is not null,
        //    then return the active WindowProxy of the element's content navigable.
        if let NamedElement::One(element) = element {
            let iframe = node_of(element);
            // SAFETY: The element is live.
            let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(NonNull::from(element.cell()).cast()) };
            if class_id.is_a(NodeClassId::HTMLIFrameElement)
                && let Some(window_proxy) = active_window_proxy_of_content_navigable(cx, iframe.cell())
            {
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
    with_call_context(
        Vm::of_this_thread(),
        realm,
        |cx| match dom_bindings::form_element_named_item(cx, form.cell(), name) {
            FormNamedItem::None => Value::UNDEFINED,
            FormNamedItem::One(node) => Value::from_object(wrap_node(cx, node_of(node))),
            FormNamedItem::Many(filter) => RadioNodeList::create(cx.vm(), form.cell(), filter, name.clone())
                .to_js(cx)
                .expect("wrapping an object does not throw"),
        },
    )
}
