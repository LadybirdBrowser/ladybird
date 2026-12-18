/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTMLFormControlsCollection,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmlformcontrolscollection

use core::mem::offset_of;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;
use libweb_rust::dom::bindings::{self as dom_bindings, Collection, CollectionFilter};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_node;
use crate::bindings::interface::{Inherits, Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::html::radio_node_list::RadioNodeList;

/// (RadioNodeList or Element), the result of namedItem().
pub(crate) enum RadioNodeListOrElement {
    RadioNodeList(Ref<RadioNodeList>),
    Element(CppInterface),
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmlformcontrolscollection
#[derive(Trace)]
#[repr(C)]
pub(crate) struct HTMLFormControlsCollection {
    parent: HTMLCollection,
}

const _: () = assert!(offset_of!(HTMLFormControlsCollection, parent) == 0);

impl Wrappable for HTMLFormControlsCollection {
    fn is_supported_property_name(&self, cx: &BrandedCallContext<'_>, name: &Utf16String) -> Option<bool> {
        self.parent.is_supported_property_name(cx, name)
    }
}

impl Inherits<HTMLCollection> for HTMLFormControlsCollection {
    const PARENT_IS_AT_START: bool = offset_of!(Self, parent) == 0;

    fn parent(&self) -> &HTMLCollection {
        &self.parent
    }
}

impl HTMLFormControlsCollection {
    pub(crate) fn new(collection: Collection) -> Self {
        Self {
            parent: HTMLCollection::new(collection),
        }
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlformcontrolscollection-interface:supported-property-names
    pub(crate) fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        self.parent.supported_property_names(cx)
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlformcontrolscollection-nameditem
    pub(crate) fn named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
    ) -> WebIdlResult<Option<RadioNodeListOrElement>> {
        // 1. If name is the empty string, return null and stop the algorithm.
        if name.is_empty() {
            return Ok(None);
        }

        let collection = self.parent.collection();
        let mut matching_nodes = (0..dom_bindings::collection_length(cx, collection))
            // SAFETY: The node is held as a DomNode.
            .filter_map(|index| unsafe { dom_bindings::collection_item(cx, collection, index) }.map(node_of))
            .filter(|node| dom_bindings::has_id_or_name(cx, node.cell(), &name));

        match (matching_nodes.next(), matching_nodes.next()) {
            // 2. If, at the time the method is called, there is exactly one node in the collection that has either an
            //    id attribute or a name attribute equal to name, then return that node and stop the algorithm.
            (Some(node), None) => {
                // SAFETY: The wrapper of an element is a wrapper of an Element.
                let element = unsafe { CppInterface::from_wrapper(wrap_node(cx, node)) };
                return Ok(Some(RadioNodeListOrElement::Element(element)));
            }
            // 3. Otherwise, if there are no nodes in the collection that have either an id attribute or a name
            //    attribute equal to name, then return null and stop the algorithm.
            (None, _) => return Ok(None),
            (Some(_), Some(_)) => {}
        }

        // 4. Otherwise, create a new RadioNodeList object representing a live view of the HTMLFormControlsCollection
        //    object, further filtered so that the only nodes in the RadioNodeList object are those that have either an
        //    id attribute or a name attribute equal to name. The nodes in the RadioNodeList object must be sorted in
        //    tree order.
        let radio_node_list = RadioNodeList::create(
            cx.vm(),
            dom_bindings::collection_root(collection),
            CollectionFilter::NamedFormControls,
            Utf16FlyString::from_utf16_string(&name),
        );

        // 5. Return that RadioNodeList object.
        Ok(Some(RadioNodeListOrElement::RadioNodeList(radio_node_list)))
    }
}
