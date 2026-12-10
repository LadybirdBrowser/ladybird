/*
 * Copyright (c) 2025, Johannes Gustafsson <johannesgu@outlook.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! XPathExpression, https://dom.spec.whatwg.org/#interface-xpathexpression

use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::xpath::Expression;

use super::evaluate;
use super::x_path_result::XPathResult;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://dom.spec.whatwg.org/#interface-xpathexpression
#[derive(Trace)]
pub(crate) struct XPathExpression {
    #[gc(untraced)]
    expression: Expression,
}

impl Wrappable for XPathExpression {}

/// The node that a wrapper of a node is.
pub(crate) fn node_of_wrapper(node: CppInterface) -> DomNode {
    DomNode::of_wrapper(&node.wrapper(), NodeClassId::Node).expect("the bindings converted the value to a Node")
}

impl XPathExpression {
    pub(crate) fn create(vm: &Vm, expression: Expression) -> Ref<Self> {
        allocate(vm, |_| Self { expression })
    }

    // https://dom.spec.whatwg.org/#dom-xpathexpression-evaluate
    pub(crate) fn evaluate(
        &self,
        cx: &BrandedCallContext<'_>,
        context_node: CppInterface,
        r#type: u16,
        result: Option<Ref<XPathResult>>,
    ) -> WebIdlResult<Ref<XPathResult>> {
        let context_node = node_of_wrapper(context_node);
        evaluate(cx, &self.expression, context_node.cell(), r#type, result)
    }
}
