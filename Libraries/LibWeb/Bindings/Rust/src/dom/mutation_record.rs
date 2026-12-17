/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MutationRecord, https://dom.spec.whatwg.org/#interface-mutationrecord

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node_list::NodeList;

// https://dom.spec.whatwg.org/#mutationrecord
#[derive(Trace)]
pub(crate) struct MutationRecord {
    target: CppCell,
    added_nodes: Ref<NodeList>,
    removed_nodes: Ref<NodeList>,
    previous_sibling: Option<CppCell>,
    next_sibling: Option<CppCell>,
    #[gc(untraced)]
    r#type: Utf16FlyString,
    #[gc(untraced)]
    attribute_name: Option<Utf16FlyString>,
    #[gc(untraced)]
    attribute_namespace: Option<Utf16FlyString>,
    #[gc(untraced)]
    old_value: Option<Utf16String>,
}

impl Wrappable for MutationRecord {}

/// What makes up a MutationRecord, which queuing a mutation record gives it.
pub(crate) struct MutationRecordInit {
    pub(crate) r#type: Utf16FlyString,
    pub(crate) target: CppCell,
    pub(crate) added_nodes: Ref<NodeList>,
    pub(crate) removed_nodes: Ref<NodeList>,
    pub(crate) previous_sibling: Option<CppCell>,
    pub(crate) next_sibling: Option<CppCell>,
    pub(crate) attribute_name: Option<Utf16FlyString>,
    pub(crate) attribute_namespace: Option<Utf16FlyString>,
    pub(crate) old_value: Option<Utf16String>,
}

fn wrap_cell(cx: &BrandedCallContext<'_>, cell: &CppCell) -> CppInterface {
    let cell = NonNull::new(cell.as_ptr()).expect("a record holds cells");
    // SAFETY: The record keeps the cell alive, a node, which is a Bindings::Wrappable.
    unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, cell)) }
}

impl MutationRecord {
    pub(crate) fn new(init: MutationRecordInit) -> Self {
        Self {
            target: init.target,
            added_nodes: init.added_nodes,
            removed_nodes: init.removed_nodes,
            previous_sibling: init.previous_sibling,
            next_sibling: init.next_sibling,
            r#type: init.r#type,
            attribute_name: init.attribute_name,
            attribute_namespace: init.attribute_namespace,
            old_value: init.old_value,
        }
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from(&self.r#type))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-target
    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cell(cx, &self.target))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-addednodes
    pub(crate) fn added_nodes(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
        Ok(self.added_nodes)
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-removednodes
    pub(crate) fn removed_nodes(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
        Ok(self.removed_nodes)
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-previoussibling
    pub(crate) fn previous_sibling(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.previous_sibling.as_ref().map(|node| wrap_cell(cx, node)))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-nextsibling
    pub(crate) fn next_sibling(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.next_sibling.as_ref().map(|node| wrap_cell(cx, node)))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-attributename
    pub(crate) fn attribute_name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.attribute_name.as_ref().map(Utf16String::from))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-attributenamespace
    pub(crate) fn attribute_namespace(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.attribute_namespace.as_ref().map(Utf16String::from))
    }

    // https://dom.spec.whatwg.org/#dom-mutationrecord-oldvalue
    pub(crate) fn old_value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.old_value.clone())
    }
}
