/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The named properties of Document, https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
//!
//! NB: C++ keeps the potentially named elements of a document, in tree order: the embed, form, iframe, img and object
//!     elements in its document tree that have a name, and the img and object elements in it that have an ID.

use core::ffi::c_void;

use ak::Utf16FlyString;
use ak::Utf16StringUnits;
use hashbrown::HashSet;

use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::units_equal;
use crate::html::all_collection::non_empty_id;
use crate::html::all_collection::non_empty_name;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/dom.html#exposed
fn is_exposed(element: NodeRef) -> bool {
    debug_assert!(matches!(
        element.class_id(),
        NodeClassId::HTMLEmbedElement | NodeClassId::HTMLObjectElement
    ));

    // FIXME: An embed or object element is said to be exposed if it has no exposed object ancestor, and,
    //        for object elements, is additionally either not showing its fallback content or has no object or embed descendants.
    true
}

/// Whether `element` is an exposed embed, form, iframe, img, or exposed object element, whose name content attribute
/// names it.
fn is_named_by_name(element: NodeRef) -> bool {
    match element.class_id() {
        NodeClassId::HTMLEmbedElement | NodeClassId::HTMLObjectElement => is_exposed(element),
        NodeClassId::HTMLFormElement | NodeClassId::HTMLIFrameElement | NodeClassId::HTMLImageElement => true,
        _ => false,
    }
}

/// The supported property names of the document whose potentially named elements are `elements`.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
fn supported_property_names(
    main_thread: &MainThread<'_>,
    elements: impl Iterator<Item = NodeRef>,
) -> Vec<Utf16FlyString> {
    // The supported property names of a Document object document at any moment consist of the following,
    // in tree order according to the element that contributed them, ignoring later duplicates,
    // and with values from id attributes coming before values from name attributes when the same element contributes both:
    let mut names: Vec<Utf16FlyString> = Vec::new();
    // NB: Interned strings are equal exactly where their raw words are, so the names seen so far are kept by those.
    let mut seen: HashSet<usize> = HashSet::new();
    let mut add = |name: Utf16FlyString| {
        if seen.insert(name.raw_identity()) {
            names.push(name);
        }
    };

    for element in elements {
        let class = element.class_id();

        // NB: Values from id attributes come before values from name attributes when the same element contributes
        //     both, so the id values are collected first.
        // - the value of the id content attribute for all exposed object elements that have a non-empty id content attribute
        //   and are in a document tree with document as their root; and
        // - the value of the id content attribute for all img elements that have both a non-empty id content attribute
        //   and a non-empty name content attribute, and are in a document tree with document as their root.
        let contributes_id = (class == NodeClassId::HTMLObjectElement && is_exposed(element))
            || (class == NodeClassId::HTMLImageElement && non_empty_name(main_thread, element).is_some());
        if contributes_id && let Some(id) = non_empty_id(main_thread, element) {
            add(id.to_fly_string());
        }

        // - the value of the name content attribute for all exposed embed, form, iframe, img, and exposed object elements
        //   that have a non-empty name content attribute and are in a document tree with document as their root;
        if is_named_by_name(element)
            && let Some(name) = non_empty_name(main_thread, element)
        {
            add(name.to_fly_string());
        }
    }
    names
}

/// Whether `element` is a named element with the name `name`.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem-filter
pub(crate) fn is_named_element_with_name(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: Utf16StringUnits<'_>,
) -> bool {
    // Named elements with the name name, for the purposes of the above algorithm, are those that are either:

    // - Exposed embed, form, iframe, img, or exposed object elements that have a name content attribute whose value
    //   is name, or
    let element_name = non_empty_name(main_thread, element);
    if is_named_by_name(element) && element_name.is_some_and(|element_name| units_equal(element_name.units(), name)) {
        return true;
    }

    let has_id_equal_to_name = || non_empty_id(main_thread, element).is_some_and(|id| units_equal(id.units(), name));
    match element.class_id() {
        // - Exposed object elements that have an id content attribute whose value is name, or
        NodeClassId::HTMLObjectElement => is_exposed(element) && has_id_equal_to_name(),
        // - img elements that have an id content attribute whose value is name, and that have a non-empty name content
        //   attribute present also.
        NodeClassId::HTMLImageElement => has_id_equal_to_name() && element_name.is_some(),
        _ => false,
    }
}

/// Whether `element`, which is in the document tree of a window's associated Document, is among the named objects of the
/// window with the name `name`.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
pub(crate) fn is_named_object_of_window(main_thread: &MainThread<'_>, element: NodeRef, name: &FlyStringField) -> bool {
    // Named objects of window (a Window object) with the name name, for the purposes of the above algorithm, consist of
    // the following:

    // - document-tree child navigables of window's associated Document whose target name is name;
    // NB: Window::named_item() handles the navigables.

    // - embed, form, img, or object elements that have a name content attribute whose value is name and are in a
    //   document tree with window's associated Document as their root; and
    let is_named_by_name = matches!(
        element.class_id(),
        NodeClassId::HTMLEmbedElement
            | NodeClassId::HTMLFormElement
            | NodeClassId::HTMLImageElement
            | NodeClassId::HTMLObjectElement
    );
    if is_named_by_name
        && non_empty_name(main_thread, element)
            .is_some_and(|element_name| units_equal(element_name.units(), name.units()))
    {
        return true;
    }

    // - elements whose ID is name and that are in a document tree with window's associated Document as their root.
    as_element(main_thread, element)
        .id()
        .is_some_and(|id| id.raw_identity() == name.raw_identity())
}

/// Appends the supported property names of the document whose potentially named elements are the `count` elements at
/// `elements` to `names`, with `append`.
///
/// # Safety
///
/// The elements must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_supported_property_names(
    elements: *const *const NodeCell,
    count: usize,
    names: *mut c_void,
    append: unsafe extern "C" fn(names: *mut c_void, name: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let elements = unsafe { ak::slice_from_raw_parts(elements, count) };
    // SAFETY: The elements are live.
    let elements = elements
        .iter()
        .map(|&element| unsafe { NodeRef::from_cell(&*element, &main_thread) });
    for name in supported_property_names(&main_thread, elements) {
        // SAFETY: Guaranteed by the caller, and the string lives for the call.
        unsafe { append(names, name.raw_identity()) };
    }
}

/// Whether `element` is a named element with the name `name`, for C++.
///
/// # Safety
///
/// The element must be live, `name` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_named_element_with_name(element: &NodeCell, name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { BorrowedString::from_raw(name) };
    is_named_element_with_name(&main_thread, element, name.units())
}
