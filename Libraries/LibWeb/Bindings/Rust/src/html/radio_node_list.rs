/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RadioNodeList, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#radionodelist

use core::mem::offset_of;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, COLLECTION_OF_NODES, Collection, CollectionFilter, CollectionNames, CollectionScope,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node_list::NodeList;

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#radionodelist
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RadioNodeList {
    parent: NodeList,
}

const _: () = assert!(offset_of!(RadioNodeList, parent) == 0);

impl Wrappable for RadioNodeList {}

impl Inherits<NodeList> for RadioNodeList {
    const PARENT_IS_AT_START: bool = offset_of!(Self, parent) == 0;

    fn parent(&self) -> &NodeList {
        &self.parent
    }
}

impl RadioNodeList {
    /// A RadioNodeList of the elements of `form` that the filter matches and whose ID or name is `name`.
    pub(crate) fn create(vm: &Vm, form: &NodeCell, filter: CollectionFilter, name: Utf16FlyString) -> Ref<Self> {
        let names = CollectionNames {
            name: Some(name),
            ..CollectionNames::default()
        };
        allocate(vm, |_| Self {
            // SAFETY: The form is live, and this runs on the main thread.
            parent: NodeList::new(unsafe {
                Collection::new(form, CollectionScope::Descendants, filter, COLLECTION_OF_NODES, names)
            }),
        })
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
    pub(crate) fn value(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::radio_node_list_value(cx, self.parent.collection()))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
    pub(crate) fn set_value(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        dom_bindings::set_radio_node_list_value(cx, self.parent.collection(), &value);
        Ok(())
    }
}
