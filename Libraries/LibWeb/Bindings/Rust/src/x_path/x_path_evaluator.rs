/*
 * Copyright (c) 2025, Johannes Gustafsson <johannesgu@outlook.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! XPathEvaluator, https://dom.spec.whatwg.org/#interface-xpathevaluator

use ak::Utf16String;
use libjs_rust::api::Trace;

use super::XPathNSResolver;
use super::x_path_expression::{XPathExpression, node_of_wrapper};
use super::x_path_result::XPathResult;
use super::{compile, evaluate};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;

// https://dom.spec.whatwg.org/#interface-xpathevaluator
#[derive(Trace)]
pub(crate) struct XPathEvaluator {}

impl Wrappable for XPathEvaluator {}

impl XPathEvaluator {
    // https://dom.spec.whatwg.org/#dom-xpathevaluator-xpathevaluator
    pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<Self> {
        Ok(Self {})
    }

    // https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-createexpression
    pub(crate) fn create_expression(
        &self,
        cx: &BrandedCallContext<'_>,
        expression: Utf16String,
        resolver: Option<XPathNSResolver>,
    ) -> WebIdlResult<Ref<XPathExpression>> {
        let expression = compile(cx.vm(), &expression, resolver.as_ref())?;
        Ok(XPathExpression::create(cx.vm(), expression))
    }

    // https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-creatensresolver
    pub(crate) fn create_ns_resolver(
        &self,
        _: &BrandedCallContext<'_>,
        node_resolver: CppInterface,
    ) -> WebIdlResult<CppInterface> {
        Ok(node_resolver)
    }

    // https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-evaluate
    pub(crate) fn evaluate(
        &self,
        cx: &BrandedCallContext<'_>,
        expression: Utf16String,
        context_node: CppInterface,
        resolver: Option<XPathNSResolver>,
        r#type: u16,
        result: Option<Ref<XPathResult>>,
    ) -> WebIdlResult<Ref<XPathResult>> {
        let expression = compile(cx.vm(), &expression, resolver.as_ref())?;
        let context_node = node_of_wrapper(context_node);
        evaluate(cx, &expression, context_node.cell(), r#type, result)
    }
}
