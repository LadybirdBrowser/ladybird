/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The named properties of Document, https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem, and the
//! named elements of Window, https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object
//!
//! A document keeps its potentially named elements in its core, in tree order: the embed, form, iframe, img and object
//! elements in its document tree that have a name, and the img and object elements in it that have an ID. They are the
//! only elements whose id or name can contribute a named property of Document, or a named property by name of Window.
//! Window looks up every other element by ID in the map of elements by ID, see dom/id_map.rs. Keeping any other element
//! out of the list keeps the tree order insertions below cheap, which matters for documents with thousands of elements
//! with an ID, such as SVG icon sprites. Only elements in a document tree with the document as their root contribute,
//! so an element in a shadow tree is kept out as well.
//!
//! The list is kept up to date where the DOM algorithms keep the map of elements by ID: as elements connect,
//! disconnect and move, and as their id and name attributes change.

use core::ffi::c_void;

use ak::Utf16FlyString;
use ak::Utf16StringUnits;
use hashbrown::HashSet;

use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::id_map;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::{DOCUMENT_POSITION_FOLLOWING, compare_document_position};
use crate::dom::slots::NodeListField;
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

/// The supported property names of `document`.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub(crate) fn supported_property_names(main_thread: &MainThread<'_>, document: NodeRef) -> Vec<Utf16FlyString> {
    let elements = potentially_named_elements(document);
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

    for index in 0..elements.len() {
        let element = elements.get(index);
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
pub(crate) fn is_named_object_of_window(main_thread: &MainThread<'_>, element: NodeRef, name: &Utf16FlyString) -> bool {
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
            .is_some_and(|element_name| units_equal(element_name.units(), name.as_units()))
    {
        return true;
    }

    // - elements whose ID is name and that are in a document tree with window's associated Document as their root.
    as_element(main_thread, element)
        .id()
        .is_some_and(|id| id.raw_identity() == name.raw_identity())
}

/// Whether `name` is a supported property name of `document`.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub(crate) fn is_supported_property_name(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    name: Utf16StringUnits<'_>,
) -> bool {
    // NB: A name is supported exactly where it names one of the potentially named elements, and no name is empty.
    let elements = potentially_named_elements(document);
    (0..elements.len()).any(|index| is_named_element_with_name(main_thread, elements.get(index), name))
}

/// The named elements of `document` with the name `name`, by how many there are.
pub(crate) enum NamedElements {
    /// There is one.
    One(NodeRef),
    /// There are none, or several.
    NoneOrSeveral,
}

/// The named elements with the name `name` that are in a document tree with `document` as their root.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub(crate) fn document_named_elements(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    name: Utf16StringUnits<'_>,
) -> NamedElements {
    let elements = potentially_named_elements(document);
    let mut named = (0..elements.len())
        .map(|index| elements.get(index))
        .filter(|&element| is_named_element_with_name(main_thread, element, name));
    match (named.next(), named.next()) {
        (Some(element), None) => NamedElements::One(element),
        _ => NamedElements::NoneOrSeveral,
    }
}

/// Whether `element` is an embed, form, img, or object element, whose name content attribute can name it among the
/// named objects of a window.
fn is_named_object_of_window_by_name(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLEmbedElement)
        || class.is_a(NodeClassId::HTMLFormElement)
        || class.is_a(NodeClassId::HTMLImageElement)
        || class.is_a(NodeClassId::HTMLObjectElement)
}

/// The elements among the named objects of the window whose associated Document is `document` with the name `name`.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
pub(crate) fn window_named_elements(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    name: &Utf16FlyString,
) -> NamedElements {
    let units = name.as_units();
    let elements = potentially_named_elements(document);
    // embed, form, img, or object elements that have a name content attribute whose value is name
    // and are in a document tree with window's associated Document as their root; and
    // NB: An element whose ID is also name is counted with the elements by ID below.
    let mut named = (0..elements.len()).map(|index| elements.get(index)).filter(|&element| {
        is_named_object_of_window_by_name(element)
            && !as_element(main_thread, element)
                .id()
                .is_some_and(|id| units_equal(id.units(), units))
            && non_empty_name(main_thread, element).is_some_and(|element_name| units_equal(element_name.units(), units))
    });
    let first_by_name = named.next();
    let several_by_name = named.next().is_some();
    // elements whose ID is name and that are in a document tree with window's associated Document as their root.
    let (element_with_id, count_with_id) = id_map::element_with_id(document, name);
    match (first_by_name, several_by_name, element_with_id, count_with_id) {
        (Some(element), false, None, 0) => NamedElements::One(element),
        (None, _, Some(element), 1) => NamedElements::One(element),
        _ => NamedElements::NoneOrSeveral,
    }
}

/// Whether an element of the document tree of `document` is among the named objects of its window with the name
/// `name`, for Window::is_supported_property_name().
fn window_has_named_element(main_thread: &MainThread<'_>, document: NodeRef, name: &Utf16FlyString) -> bool {
    if id_map::element_with_id(document, name).1 != 0 {
        return true;
    }
    let units = name.as_units();
    let elements = potentially_named_elements(document);
    (0..elements.len()).map(|index| elements.get(index)).any(|element| {
        is_named_object_of_window_by_name(element)
            && non_empty_name(main_thread, element).is_some_and(|element_name| units_equal(element_name.units(), units))
    })
}

/// The potentially named elements of `document`.
#[inline(always)]
fn potentially_named_elements<'a>(document: NodeRef) -> &'a NodeListField {
    // SAFETY: The document keeps its core alive, and only this module writes the list.
    unsafe { &*core::ptr::from_ref(document.document_core().potentially_named_elements()) }
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem-filter
fn is_potentially_named_element(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLEmbedElement)
        || class.is_a(NodeClassId::HTMLFormElement)
        || class.is_a(NodeClassId::HTMLIFrameElement)
        || class.is_a(NodeClassId::HTMLImageElement)
        || class.is_a(NodeClassId::HTMLObjectElement)
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem-filter
fn is_potentially_named_element_by_id(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLObjectElement) || class.is_a(NodeClassId::HTMLImageElement)
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem-filter
fn is_named_element_by_id(element: NodeRef, has_name: bool) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLObjectElement) || (class.is_a(NodeClassId::HTMLImageElement) && has_name)
}

/// Whether `element` has an ID and a name, as the potentially named elements go by.
fn has_id_and_name(main_thread: &MainThread<'_>, element: NodeRef) -> (bool, bool) {
    let has_id = element.element_core().is_some_and(|core| core.id().is_some());
    (has_id, non_empty_name(main_thread, element).is_some())
}

fn should_be_in_potentially_named_elements(element: NodeRef, has_id: bool, has_name: bool) -> bool {
    ((has_name && is_potentially_named_element(element)) || (has_id && is_potentially_named_element_by_id(element)))
        && element.root().is_document()
}

fn insert_in_tree_order(elements: &NodeListField, element: NodeRef) {
    if elements.contains(element) {
        return;
    }
    let index = (0..elements.len())
        .find(|&index| compare_document_position(element, elements.get(index)) & DOCUMENT_POSITION_FOLLOWING != 0);
    elements.insert(index.unwrap_or(elements.len()), element);
}

fn remove(elements: &NodeListField, element: NodeRef) -> bool {
    let Some(index) = elements.position(element) else {
        return false;
    };
    elements.remove(index);
    true
}

fn did_add_supported_property_name(main_thread: &mut MainThread<'_>, document: NodeRef) {
    hooks::invalidate_property_lookup_caches_of_main_world_wrapper(main_thread, document);
}

/// Puts `element`, which has just connected, among the potentially named elements of its document if it is one.
#[inline(always)]
pub(crate) fn element_connected(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !is_potentially_named_element(element) {
        return;
    }
    let (has_id, has_name) = has_id_and_name(main_thread, element);
    if !should_be_in_potentially_named_elements(element, has_id, has_name) {
        return;
    }
    insert_in_tree_order(potentially_named_elements(element.document()), element);
    if has_name || (has_id && is_named_element_by_id(element, has_name)) {
        did_add_supported_property_name(main_thread, element.document());
    }
}

/// Takes `element`, which has just disconnected, out of the potentially named elements of its document.
#[inline(always)]
pub(crate) fn element_disconnected(main_thread: &MainThread<'_>, element: NodeRef) {
    if !is_potentially_named_element(element) {
        return;
    }
    let (has_id, has_name) = has_id_and_name(main_thread, element);
    if has_id || has_name {
        remove(potentially_named_elements(element.document()), element);
    }
}

/// Which attribute of a connected element changed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangedAttribute {
    Id,
    Name,
}

/// Puts `element`, which is connected and whose ID or name has just changed, among the potentially named elements of
/// its document or takes it out of them.
pub(crate) fn element_id_or_name_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: ChangedAttribute,
) {
    if !is_potentially_named_element(element) {
        return;
    }
    let (has_id, has_name) = has_id_and_name(main_thread, element);
    let elements = potentially_named_elements(element.document());
    if !should_be_in_potentially_named_elements(element, has_id, has_name) {
        remove(elements, element);
        return;
    }
    insert_in_tree_order(elements, element);
    let added_name = match attribute {
        ChangedAttribute::Id => has_id && is_named_element_by_id(element, has_name),
        ChangedAttribute::Name => has_name,
    };
    if added_name {
        did_add_supported_property_name(main_thread, element.document());
    }
}

/// The potentially named elements of a subtree that moves within a connected document, which take their places in the
/// list again once the walk over the subtree has seen all of them.
#[derive(Default)]
pub(crate) struct MovedElements {
    elements: Vec<NodeRef>,
    changed: bool,
}

impl MovedElements {
    /// Takes `node`, a shadow-including inclusive descendant of the subtree, out of the list.
    #[inline(always)]
    pub(crate) fn note(&mut self, main_thread: &MainThread<'_>, node: NodeRef) {
        if !is_potentially_named_element(node) {
            return;
        }
        let (has_id, has_name) = has_id_and_name(main_thread, node);
        if !has_id && !has_name {
            return;
        }
        if remove(potentially_named_elements(node.document()), node) {
            self.changed = true;
        }
        if should_be_in_potentially_named_elements(node, has_id, has_name) {
            self.elements.push(node);
        }
    }

    /// Puts the moved elements back in the list of `document`, in tree order.
    pub(crate) fn finish(self, main_thread: &mut MainThread<'_>, document: NodeRef) {
        // NB: Every moved entry is removed before any of them is reinserted, so stale positions of later descendants
        //     cannot affect where earlier descendants are inserted.
        let elements = potentially_named_elements(document);
        for &element in &self.elements {
            insert_in_tree_order(elements, element);
        }
        if self.changed || !self.elements.is_empty() {
            did_add_supported_property_name(main_thread, document);
        }
    }
}

/// Calls `callback` with `context` and the raw word of each name that the elements of the document tree of `document`
/// contribute to the supported property names of its window: the names of its embed, form, img and object elements
/// that have one, in tree order, and then the ID of each of its elements that has one, in no particular order, for
/// Window::supported_property_names().
///
/// # Safety
///
/// The document must be live, `callback` must not change the tree or the IDs and names of its elements, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_window_for_each_named_element_name(
    document: &NodeCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(context: *mut c_void, name: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, document) = unsafe { main_thread_and_node(document) };
    let elements = potentially_named_elements(document);
    for index in 0..elements.len() {
        let element = elements.get(index);
        if !is_named_object_of_window_by_name(element) {
            continue;
        }
        if let Some(name) = non_empty_name(&main_thread, element) {
            // SAFETY: Guaranteed by the caller, and the string lives for the call.
            unsafe { callback(context, name.to_fly_string().raw_identity()) };
        }
    }
    id_map::for_each_id(document, |id| {
        // SAFETY: Guaranteed by the caller.
        unsafe { callback(context, id) }
    });
}

/// Whether an element of the document tree of `document` is among the named objects of its window with the name whose
/// raw word is `name`, for Window::is_supported_property_name().
///
/// # Safety
///
/// The document must be live, `name` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_window_has_named_element(document: &NodeCell, name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: The caller lends a live fly string for the call, whose reference the ManuallyDrop never releases.
    let name = core::mem::ManuallyDrop::new(unsafe { Utf16FlyString::from_raw_owned(name) });
    window_has_named_element(&main_thread, document, &name)
}
