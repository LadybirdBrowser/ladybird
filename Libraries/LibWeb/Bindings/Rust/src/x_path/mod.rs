/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The XPath interfaces of the DOM Standard, https://dom.spec.whatwg.org/#xpath
//!
//! libweb_rust compiles and evaluates the expressions, see libweb_rust::dom::xpath. The interfaces here hold what they
//! give script: an XPathExpression its compiled expression, and an XPathResult the value of an evaluation.

#[cfg(not(test))]
pub(crate) mod x_path_evaluator;
#[cfg(not(test))]
pub(crate) mod x_path_expression;
#[cfg(not(test))]
pub(crate) mod x_path_result;

#[cfg(not(test))]
pub(crate) use evaluation::{compile, evaluate};

/// A callback interface value of XPathNSResolver, whose lookupNamespaceURI() returns a DOMString?,
/// https://dom.spec.whatwg.org/#mixin-xpathevaluatorbase
#[cfg(not(test))]
pub(crate) type XPathNSResolver = crate::bindings::callback::TypedCallbackInterface<Option<ak::Utf16String>>;

#[cfg(not(test))]
mod evaluation {
    use crate::bindings::world::with_call_context;
    use ak::{Utf16FlyString, Utf16String};
    use libjs_rust::api::{Vm, utf16_formatted};
    use libweb_rust::dom::node::NodeCell;
    use libweb_rust::dom::xpath::{CompileError, EvaluateError, Expression};

    use super::XPathNSResolver;
    use super::x_path_result::XPathResult;
    use crate::bindings::interface::{Ref, report_an_exception_to_global_object};
    use crate::bindings::world::BrandedCallContext;
    use crate::bindings::{Exception, WebIdlResult};

    /// The namespace the resolver gives the prefix, or none where it gives none, or there is no resolver.
    fn resolve_prefix(vm: &Vm, resolver: Option<&XPathNSResolver>, prefix: Utf16String) -> Result<Utf16FlyString, ()> {
        let Some(resolver) = resolver else {
            return Err(());
        };
        let realm = resolver.associated_realm();
        // https://webidl.spec.whatwg.org/#call-a-user-objects-operation
        // What the resolver throws is reported and not thrown on to the caller, who is told the prefix is unknown.
        // NB: The resolver converts the result to a DOMString? in its realm, before it leaves its world.
        match resolver.call(vm, (prefix,)) {
            Ok(Some(namespace)) => Ok(Utf16FlyString::from_utf16_string(&namespace)),
            Ok(None) => Err(()),
            Err(exception) => {
                let throw = with_call_context(vm, realm, |cx| exception.throw(cx));
                report_an_exception_to_global_object(realm, throw.value());
                Err(())
            }
        }
    }

    /// Compiles `source`, resolving its namespace prefixes with `resolver`. Throws a SyntaxError if the text isn't an
    /// expression, and a NamespaceError if it uses a prefix the resolver doesn't know. What the resolver throws is
    /// reported, and the prefix is one it doesn't know.
    pub(crate) fn compile(
        vm: &Vm,
        source: &Utf16String,
        resolver: Option<&XPathNSResolver>,
    ) -> WebIdlResult<Expression> {
        Expression::compile(source.as_units(), |prefix| resolve_prefix(vm, resolver, prefix)).map_err(|error| {
            match error {
                CompileError::Syntax(message) => Exception::Dom("SyntaxError", Utf16String::from_utf8(message)),
                CompileError::Prefix(prefix, ()) => Exception::Dom(
                    "NamespaceError",
                    utf16_formatted("The prefix '{}' in the XPath expression has no namespace", &[&prefix]),
                ),
            }
        })
    }

    /// Evaluates `expression` with `context_node` as the context node for the result type `result_type`, into `result`
    /// or a new XPathResult.
    pub(crate) fn evaluate(
        cx: &BrandedCallContext<'_>,
        expression: &Expression,
        context_node: &NodeCell,
        result_type: u16,
        result: Option<Ref<XPathResult>>,
    ) -> WebIdlResult<Ref<XPathResult>> {
        // SAFETY: The binding holds the context node, which keeps the tree the nodes of the outcome are in alive, and
        //         the bindings run on the main thread.
        let outcome = unsafe { expression.evaluate(context_node, result_type) }.map_err(|error| {
            let message = Utf16String::from_utf8(error.message());
            match error {
                EvaluateError::ContextNodeNotSupported | EvaluateError::InvalidResultType => {
                    Exception::Dom("NotSupportedError", message)
                }
                EvaluateError::NotANodeSet => Exception::Dom("SyntaxError", message),
                EvaluateError::DoesNotSelectNodes => Exception::TypeError(message),
            }
        })?;
        let result = result.unwrap_or_else(|| XPathResult::create(cx.vm()));
        result.set_outcome(cx.vm(), outcome, result_type);
        Ok(result)
    }
}
