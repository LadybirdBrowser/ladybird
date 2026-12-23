/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The language of elements, which each element caches in DOM::Element::m_lang_value.
//! https://html.spec.whatwg.org/multipage/dom.html#the-lang-and-xml:lang-attributes

use super::attributes::SVG_NAMESPACE;
use super::element::as_element;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::qualified_name::XML_NAMESPACE;
use super::strings::OptionalStringField;
use super::strings::StringField;
use super::strings::units_equal_ascii;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The field `element` caches its language in, read for `'a`.
fn lang_value<'a>(_: &'a MainThread<'_>, element: NodeRef) -> &'a OptionalStringField {
    let field: *const OptionalStringField = element.element_prefix().expect("the node is an element").lang_value();
    // SAFETY: The element lives while the main thread is borrowed, and only invalidate() empties the field, which
    //         borrows the main thread mutably.
    unsafe { &*field }
}

/// The parent of `element` where it is an element, or the host of its parent where that is a shadow root.
pub(crate) fn parent_or_shadow_host_element(element: NodeRef) -> Option<NodeRef> {
    let parent = element.parent()?;
    match parent.is_shadow_root() {
        true => parent.host(),
        false => parent.is_element().then_some(parent),
    }
}

/// Where the language of an element comes from, as the steps of the language of a node find it.
enum Source {
    Own(ak::Utf16String),
    Of(NodeRef),
}

fn source_of_language(main_thread: &MainThread<'_>, element: NodeRef) -> Source {
    let view = as_element(main_thread, element);
    // 1. If the node is an element that has a lang attribute in the XML namespace set
    //      Use the value of that attribute.
    let xml_lang = view.attributes().iter().find(|attribute| {
        let name = attribute.name();
        name.local_name().raw_identity() == ak::fly_string_raw!("lang")
            && name
                .namespace()
                .is_some_and(|namespace| units_equal_ascii(namespace.units(), XML_NAMESPACE))
    });
    if let Some(xml_lang) = xml_lang {
        return Source::Own(xml_lang.value().to_utf16_string());
    }

    // 2. If the node is an HTML element or an element in the SVG namespace, and it has a lang in no namespace attribute set
    //      Use the value of that attribute.
    let is_in_svg_namespace = || {
        view.core()
            .qualified_name()
            .parts()
            .namespace()
            .is_some_and(|namespace| units_equal_ascii(namespace.units(), SVG_NAMESPACE))
    };
    if (element.class_id().is_a(NodeClassId::HTMLElement) || is_in_svg_namespace())
        && let Some(lang) = attribute(view, ak::fly_string_raw!("lang"))
    {
        return Source::Own(lang.to_utf16_string());
    }

    // 3. If the node's parent is a shadow root
    //      Use the language of that shadow root's host.
    // 4. If the node's parent element is not null
    //      Use the language of that parent element.
    if let Some(parent) = parent_or_shadow_host_element(element) {
        return Source::Of(parent);
    }

    // 5. Otherwise
    //      - If there is a pragma-set default language set, then that is the language of the node.
    //      - If there is no pragma-set default language set, then language information from a higher-level protocol (such as HTTP),
    //        if any, must be used as the final fallback language instead.
    //      - In the absence of any such language information, and in cases where the higher-level protocol reports multiple languages,
    //        the language of the node is unknown, and the corresponding language tag is the empty string.
    Source::Own(
        element
            .document_core()
            .default_language()
            .map(StringField::to_utf16_string)
            .unwrap_or_default(),
    )
}

/// The language of `element`, or none where it is unknown, which the element and those it takes it from cache.
// NB: Each element up to the one the language comes from takes it from the one above it, which the walk caches the
//     language in from the top down, rather than recursing.
pub(crate) fn language<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    let field = lang_value(main_thread, element);
    if field.get().is_none() {
        let mut current = element;
        let value = loop {
            if let Some(cached) = lang_value(main_thread, current).get() {
                break cached.to_utf16_string();
            }
            match source_of_language(main_thread, current) {
                Source::Own(value) => {
                    // SAFETY: The field holds no string, whose code units nothing can borrow.
                    unsafe { lang_value(main_thread, current).replace(Some(value.clone())) };
                    break value;
                }
                Source::Of(next) => current = next,
            }
        };
        let mut current = Some(element);
        while let Some(element) = current.filter(|&element| lang_value(main_thread, element).get().is_none()) {
            // SAFETY: As above.
            unsafe { lang_value(main_thread, element).replace(Some(value.clone())) };
            current = parent_or_shadow_host_element(element);
        }
    }
    // If the resulting value is the empty string, then it must be interpreted as meaning that the language of the node is explicitly unknown.
    field.get().filter(|value| !value.is_empty())
}

/// Drops the language `element` cached.
pub(crate) fn invalidate(_: &mut MainThread<'_>, element: NodeRef) {
    let field: *const OptionalStringField = element.element_prefix().expect("the node is an element").lang_value();
    // SAFETY: The mutable borrow of the main thread keeps any borrow of the field's code units from outliving this.
    drop(unsafe { (*field).replace(None) });
}

/// Drops the languages `element` and its ancestors cached, up to the first that cached none.
pub(crate) fn invalidate_inclusive_ancestors(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let mut current = Some(element);
    while let Some(element) = current {
        if lang_value(main_thread, element).get().is_none() {
            return;
        }
        invalidate(main_thread, element);
        current = parent_or_shadow_host_element(element);
    }
}

/// The language of `element`, as DOM::Element::lang() gives it: the raw word of the string the element caches, which
/// the caller takes a reference to before it next changes the element, or 0 for none.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_language(element: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    language(&main_thread, element).map_or(0, StringField::raw)
}
