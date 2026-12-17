/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTMLAllCollection, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;
use libweb_rust::dom::bindings::{self as dom_bindings, AllIndexedOrNamed, CollectionFilter, CollectionNames};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_node;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::CppDocument;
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
    // https://dom.spec.whatwg.org/#concept-collection-root
    root: CppDocument,
}

impl Wrappable for HTMLAllCollection {}

impl HTMLAllCollection {
    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed-or-named
    fn get_the_all_indexed_or_named_elements(
        &self,
        cx: &BrandedCallContext<'_>,
        name_or_index: &Utf16String,
        allow_index: bool,
    ) -> Option<HTMLCollectionOrElement> {
        // SAFETY: The node is wrapped before anything calls into C++.
        let found = unsafe {
            dom_bindings::html_all_collection_indexed_or_named(cx, self.root.cell(), name_or_index, allow_index)
        };
        match found {
            AllIndexedOrNamed::None => None,
            AllIndexedOrNamed::One(element) => {
                // SAFETY: The wrapper of an element is a wrapper of an Element.
                let element = unsafe { CppInterface::from_wrapper(wrap_node(cx, node_of(element))) };
                Some(HTMLCollectionOrElement::Element(element))
            }
            AllIndexedOrNamed::Many => {
                // 2. Let subCollection be an HTMLCollection object rooted at the same Document as collection, whose
                //    filter matches only elements that are either:
                // 5. Otherwise, return subCollection.
                let names = CollectionNames {
                    name: Some(Utf16FlyString::from_utf16_string(name_or_index)),
                    ..CollectionNames::default()
                };
                Some(HTMLCollectionOrElement::HTMLCollection(HTMLCollection::create(
                    cx.vm(),
                    self.root.cell(),
                    CollectionFilter::AllNamedElements,
                    names,
                )))
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:supported-property-names
    pub(crate) fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        dom_bindings::html_all_collection_supported_property_names(cx, self.root.cell())
            .into_iter()
            .map(Utf16String::from)
            .collect()
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return the number of nodes represented by the collection.
        Ok(dom_bindings::html_all_collection_length(cx, self.root.cell()))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:concept-get-all-indexed
    pub(crate) fn indexed_element(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<CppInterface> {
        // The indexed property getter must return the result of getting the "all"-indexed element from this given the
        // passed index.
        // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of an Element.
        Ok(unsafe {
            let element = dom_bindings::html_all_collection_indexed_element(cx, self.root.cell(), index)
                .expect("the bindings only pass supported property indices");
            CppInterface::from_wrapper(wrap_node(cx, node_of(element)))
        })
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-nameditem
    pub(crate) fn named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
    ) -> WebIdlResult<Option<HTMLCollectionOrElement>> {
        // The namedItem(name) method steps are to return the result of getting the "all"-named element(s) from this
        // given name.
        Ok(self.get_the_all_indexed_or_named_elements(cx, &name, false))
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
        Ok(self.get_the_all_indexed_or_named_elements(cx, &name_or_index, true))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_all_collection_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    cell_into_abi(allocate(document.vm(), |_| HTMLAllCollection {
        root: CppDocument::from_lent(document),
    }))
}
