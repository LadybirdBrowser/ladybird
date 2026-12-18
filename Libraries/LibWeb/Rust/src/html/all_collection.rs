/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTMLAllCollection interface, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface

use ak::Utf16StringUnits;

use crate::dom::collection;
use crate::dom::collection::Collection;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

/// The classes of the "all"-named elements.
const ALL_NAMED_ELEMENT_CLASSES: [NodeClassId; 14] = [
    NodeClassId::HTMLAnchorElement,
    NodeClassId::HTMLButtonElement,
    NodeClassId::HTMLEmbedElement,
    NodeClassId::HTMLFormElement,
    NodeClassId::HTMLFrameElement,
    NodeClassId::HTMLFrameSetElement,
    NodeClassId::HTMLIFrameElement,
    NodeClassId::HTMLImageElement,
    NodeClassId::HTMLInputElement,
    NodeClassId::HTMLMapElement,
    NodeClassId::HTMLMetaElement,
    NodeClassId::HTMLObjectElement,
    NodeClassId::HTMLSelectElement,
    NodeClassId::HTMLTextAreaElement,
];

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#all-named-elements
fn is_all_named_element(element: NodeRef) -> bool {
    // The following elements are "all"-named elements: a, button, embed, form, frame, frameset, iframe, img, input, map, meta, object, select, and textarea
    let class = element.class_id();
    ALL_NAMED_ELEMENT_CLASSES.iter().any(|&all_named| class.is_a(all_named))
}

/// The value of the name content attribute of `element` where it is not empty, which C++'s Element::name() keeps.
pub(crate) fn non_empty_name<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    let element = element.read(main_thread).as_element()?;
    attribute_in_no_namespace(element, ak::fly_string_raw!("name")).filter(|name| !name.is_empty())
}

/// The ID of `element` where it is not empty.
pub(crate) fn non_empty_id<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a FlyStringField> {
    let element = element.read(main_thread).as_element()?;
    element.id().filter(|id| !id.is_empty())
}

/// Whether `element` is in the subCollection of getting the "all"-named element(s) given `name`, which is not empty.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
pub(crate) fn matches_name(main_thread: &MainThread<'_>, element: NodeRef, name: Utf16StringUnits<'_>) -> bool {
    // * "all"-named elements with a name attribute equal to name, or
    if is_all_named_element(element)
        && non_empty_name(main_thread, element).is_some_and(|element_name| units_equal(element_name.units(), name))
    {
        return true;
    }

    // * elements with an ID equal to name.
    non_empty_id(main_thread, element).is_some_and(|id| units_equal(id.units(), name))
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:supported-property-names
pub(crate) fn supported_property_names(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
) -> Vec<ak::Utf16FlyString> {
    // The supported property names consist of the non-empty values of all the id attributes of all the
    // elements represented by the collection, and the non-empty values of all the name attributes of
    // all the "all"-named elements represented by the collection, in tree order, ignoring later duplicates,
    // with the id of an element preceding its name if it contributes both, they differ from each other, and
    // neither is the duplicate of an earlier entry.
    let mut names: Vec<ak::Utf16FlyString> = Vec::new();
    for index in 0..collection::length(main_thread, collection) {
        let element = collection::item(main_thread, collection, index).expect("the index is less than the length");
        if let Some(id) = non_empty_id(main_thread, element) {
            let id = id.to_fly_string();
            if !names.contains(&id) {
                names.push(id);
            }
        }

        if is_all_named_element(element)
            && let Some(name) = non_empty_name(main_thread, element)
            && !names
                .iter()
                .any(|existing| units_equal(existing.as_units(), name.units()))
        {
            names.push(name.to_fly_string());
        }
    }
    names
}
