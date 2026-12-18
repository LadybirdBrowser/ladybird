/*
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTMLOptionsCollection,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection

use core::mem::offset_of;

use libjs_rust::api::Trace;
use libweb_rust::dom::bindings::{self as dom_bindings, Collection};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use super::html_select_element::{add_to_options, options_exception};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Inherits, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;

/// (HTMLElement or long), the before argument of add().
pub(crate) enum HTMLElementOrLong {
    HTMLElement(CppInterface),
    Long(i32),
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection
#[derive(Trace)]
#[repr(C)]
pub(crate) struct HTMLOptionsCollection {
    parent: HTMLCollection,
}

const _: () = assert!(offset_of!(HTMLOptionsCollection, parent) == 0);

impl Wrappable for HTMLOptionsCollection {}

impl Inherits<HTMLCollection> for HTMLOptionsCollection {
    const PARENT_IS_AT_START: bool = offset_of!(Self, parent) == 0;

    fn parent(&self) -> &HTMLCollection {
        &self.parent
    }
}

impl HTMLOptionsCollection {
    pub(crate) fn new(collection: Collection) -> Self {
        Self {
            parent: HTMLCollection::new(collection),
        }
    }

    /// The select element on which this is rooted.
    fn select(&self) -> &NodeCell {
        dom_bindings::collection_root(self.parent.collection())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return the number of nodes represented by the collection.
        self.parent.length(cx)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
    pub(crate) fn set_length(&self, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
        dom_bindings::set_select_length(cx, self.select(), value).map_err(options_exception)
    }

    // https://dom.spec.whatwg.org/#dom-htmlcollection-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<CppInterface>> {
        self.parent.item(cx, index)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
    fn set_value_of_indexed_property(
        &self,
        cx: &BrandedCallContext<'_>,
        index: u32,
        value: Option<&CppInterface>,
    ) -> WebIdlResult<()> {
        let option = value.map(|option| {
            DomNode::of_wrapper(&option.wrapper(), NodeClassId::HTMLOptionElement)
                .expect("the value is an option element")
        });
        let option = option.as_ref().map(DomNode::cell);
        dom_bindings::set_value_of_indexed_property_of_options(cx, self.select(), index, option)
            .map_err(options_exception)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
    pub(crate) fn set_value_of_new_indexed_property(
        &self,
        cx: &BrandedCallContext<'_>,
        index: u32,
        value: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        self.set_value_of_indexed_property(cx, index, value.as_ref())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
    pub(crate) fn set_value_of_existing_indexed_property(
        &self,
        cx: &BrandedCallContext<'_>,
        index: u32,
        value: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        self.set_value_of_indexed_property(cx, index, value.as_ref())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-add
    pub(crate) fn add(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
        before: Option<HTMLElementOrLong>,
    ) -> WebIdlResult<()> {
        add_to_options(self.select(), cx, &element, before.as_ref(), false)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-remove
    pub(crate) fn remove(&self, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
        // The remove(index) method steps are to remove an option from this given index.
        dom_bindings::select_options_remove(cx, self.select(), index);
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-selectedindex
    pub(crate) fn selected_index(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The selectedIndex getter steps are to return the selected index of the select element on which this is
        // rooted.
        Ok(dom_bindings::select_selected_index(cx, self.select()))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-selectedindex
    pub(crate) fn set_selected_index(&self, cx: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
        // The selectedIndex setter steps are to set the selected index of the select element on which this is rooted
        // to the given value.
        dom_bindings::set_select_selected_index(cx, self.select(), value);
        Ok(())
    }
}
