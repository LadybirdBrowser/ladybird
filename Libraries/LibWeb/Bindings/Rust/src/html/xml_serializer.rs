/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! XMLSerializer, https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#xmlserializer

use ak::Utf16String;
use libjs_rust::api::Trace;
use libweb_rust::dom::bindings::{self as dom_bindings, XmlSerializationException};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

#[derive(Trace)]
pub(crate) struct XMLSerializer {}

impl Wrappable for XMLSerializer {}

impl XMLSerializer {
    // https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-constructor
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // The new XMLSerializer() constructor steps are to do nothing.
        Ok(allocate(cx.vm(), |_| Self {}))
    }

    // https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-serializetostring
    pub(crate) fn serialize_to_string(
        &self,
        _: &BrandedCallContext<'_>,
        root: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        let root = DomNode::of_wrapper(&root.wrapper(), NodeClassId::Node).expect("the root is a node");

        // The serializeToString(root) method steps are:
        // 1. Return the XML serialization of root given false.
        // SAFETY: The node is live, and the bindings run on the main thread.
        unsafe { dom_bindings::xml_serializer_serialize_to_string(root.cell()) }.map_err(|exception| {
            // NB: Without the require well-formed flag, the XML serialization of a node throws nothing else.
            assert_eq!(exception, XmlSerializationException::NotANodeOrAttribute);
            Exception::type_error("Can only serialize Nodes or Attributes.")
        })
    }
}
