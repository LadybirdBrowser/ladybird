/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTMLAllCollection, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libjs_rust::api::{JS_HOST_CLASS_IS_HTMLDDA, Trace};
use libweb_rust::dom::bindings::{
    self as dom_bindings, Collection, CollectionFilter, CollectionNames, CollectionScope,
};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;

/// (HTMLCollection or Element), the result of getting the "all"-indexed or named element(s).
pub(crate) enum HTMLCollectionOrElement {
    HTMLCollection(Ref<HTMLCollection>),
    Element(CppInterface),
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface
#[derive(Trace)]
pub(crate) struct HTMLAllCollection {
    collection: Collection,
}

impl Wrappable for HTMLAllCollection {
    const EXTRA_WRAPPER_FLAGS: u32 = JS_HOST_CLASS_IS_HTMLDDA;
}

impl HTMLAllCollection {
    pub(crate) fn is_supported_property_name(&self, cx: &BrandedCallContext<'_>, name: &Utf16String) -> bool {
        dom_bindings::html_all_collection_has_name(cx, &self.collection, name)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:supported-property-names
    pub(crate) fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        dom_bindings::html_all_collection_supported_property_names(cx, &self.collection)
            .into_iter()
            .map(Utf16String::from)
            .collect()
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return the number of nodes represented by the collection.
        Ok(dom_bindings::collection_length(cx, &self.collection))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:concept-get-all-indexed
    pub(crate) fn indexed_element(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<CppInterface> {
        // The indexed property getter must return the result of getting the "all"-indexed element from this given the
        // passed index.
        Ok(self
            .get_the_all_indexed_element(cx, index)
            .expect("the bindings only pass supported property indices"))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-nameditem
    pub(crate) fn named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
    ) -> WebIdlResult<Option<HTMLCollectionOrElement>> {
        // The namedItem(name) method steps are to return the result of getting the "all"-named element(s) from this
        // given name.
        Ok(self.get_the_all_named_elements(cx, &name))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-item
    pub(crate) fn item(
        &self,
        cx: &BrandedCallContext<'_>,
        name_or_index: Option<Utf16String>,
    ) -> WebIdlResult<Option<HTMLCollectionOrElement>> {
        // 1. If nameOrIndex was not provided, return null.
        let Some(name_or_index) = name_or_index else {
            return Ok(None);
        };

        // 2. Return the result of getting the "all"-indexed or named element(s) from this, given nameOrIndex.
        Ok(self.get_the_all_indexed_or_named_elements(cx, &name_or_index))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed
    fn get_the_all_indexed_element(&self, cx: &BrandedCallContext<'_>, index: u32) -> Option<CppInterface> {
        // To get the "all"-indexed element from collection (an HTMLAllCollection) given index, return the indexth
        // element in collection, or null if there is no such indexth element.
        // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of an Element.
        unsafe {
            dom_bindings::collection_item(cx, &self.collection, index)
                .map(|element| CppInterface::from_wrapper(wrap_node(cx, node_of(element))))
        }
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
    fn get_the_all_named_elements(
        &self,
        cx: &BrandedCallContext<'_>,
        name: &Utf16String,
    ) -> Option<HTMLCollectionOrElement> {
        // 1. If name is the empty string, return null.
        if name.is_empty() {
            return None;
        }

        // 2. Let subCollection be an HTMLCollection object rooted at the same Document as collection, whose filter
        //    matches only elements that are either:
        //    * "all"-named elements with a name attribute equal to name, or
        //    * elements with an ID equal to name.
        let sub_collection = HTMLCollection::create(
            cx.vm(),
            dom_bindings::collection_root(&self.collection),
            CollectionFilter::AllNamedElements,
            CollectionNames {
                name: Some(Utf16FlyString::from_utf16_string(name)),
                ..CollectionNames::default()
            },
        );

        match dom_bindings::collection_length(cx, sub_collection.collection()) {
            // 3. If there is exactly one element in subCollection, then return that element.
            1 => {
                // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of an
                //         Element.
                let element = unsafe {
                    dom_bindings::collection_item(cx, sub_collection.collection(), 0)
                        .map(|element| CppInterface::from_wrapper(wrap_node(cx, node_of(element))))
                };
                element.map(HTMLCollectionOrElement::Element)
            }
            // 4. Otherwise, if subCollection is empty, return null.
            0 => None,
            // 5. Otherwise, return subCollection.
            _ => Some(HTMLCollectionOrElement::HTMLCollection(sub_collection)),
        }
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed-or-named
    fn get_the_all_indexed_or_named_elements(
        &self,
        cx: &BrandedCallContext<'_>,
        name_or_index: &Utf16String,
    ) -> Option<HTMLCollectionOrElement> {
        // 1. If nameOrIndex, converted to a JavaScript String value, is an array index property name, return the
        //    result of getting the "all"-indexed element from collection given the number represented by nameOrIndex.
        if let Some(index) = parse_array_index_property_name(name_or_index.as_units()) {
            return self
                .get_the_all_indexed_element(cx, index)
                .map(HTMLCollectionOrElement::Element);
        }

        // 2. Return the result of getting the "all"-named element(s) from collection given nameOrIndex.
        self.get_the_all_named_elements(cx, name_or_index)
    }
}

/// The number the string `name_or_index` represents, if it is an array index property name.
fn parse_array_index_property_name(name_or_index: Utf16StringUnits<'_>) -> Option<u32> {
    let mut value: u64 = 0;
    let mut length = 0usize;
    let mut first = 0u16;
    let mut is_digits = true;
    let mut add = |unit: u16| {
        if length == 0 {
            first = unit;
        }
        length += 1;
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            is_digits = false;
            return;
        }
        value = value
            .saturating_mul(10)
            .saturating_add(u64::from(unit - u16::from(b'0')));
    };
    match name_or_index {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().for_each(|&unit| add(u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => units.iter().for_each(|&unit| add(unit)),
    }
    if length == 0 || !is_digits || (first == u16::from(b'0') && length > 1) {
        return None;
    }
    if value >= u64::from(u32::MAX) {
        return None;
    }
    Some(value as u32)
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-all
pub(crate) fn all(this: &DomNode, cx: &BrandedCallContext<'_>) -> Ref<HTMLAllCollection> {
    // The all attribute must return an HTMLAllCollection rooted at the Document node, whose filter matches all elements.
    let all = dom_bindings::all_collection(cx, this.cell(), || {
        let all = allocate(cx.vm(), |_| HTMLAllCollection {
            // SAFETY: The document is live, and this runs on the main thread.
            collection: unsafe {
                Collection::new(
                    this.cell(),
                    CollectionScope::Descendants,
                    CollectionFilter::All,
                    0,
                    CollectionNames::default(),
                )
            },
        });
        NonNull::new(cell_into_abi(all)).expect("the heap allocates the collection")
    });
    // SAFETY: The document keeps the cell of its HTMLAllCollection alive.
    unsafe { cell_from_abi(all.as_ptr()) }
}
