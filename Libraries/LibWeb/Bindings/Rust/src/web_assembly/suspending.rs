/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Suspending, https://webassembly.github.io/js-promise-integration/js-api/#suspending

use libjs_rust::api::{FunctionObject, Gc, Trace, Value};

use crate::bindings::WebIdlResult;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::web_assembly::implementation_of_value;

#[derive(Trace)]
pub(crate) struct Suspending {
    // [[WrappedFunction]]
    wrapped_function: Gc<FunctionObject>,
}

impl Wrappable for Suspending {}

impl Suspending {
    // https://webassembly.github.io/js-promise-integration/js-api/#dom-suspending-suspending
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, js_fun: CallbackFunction) -> WebIdlResult<Ref<Self>> {
        // 1. If IsCallable(jsFun) is false, throw a TypeError.
        // NB: Converting the argument to a Function has thrown it.
        let wrapped_function = Value::from_object(js_fun.callback_object()).as_function();

        // 2. Let suspendingProto be [[%WebAssembly.Suspending.prototype%]].
        // 3. Let susp be the result of OrdinaryObjectCreate(suspendingProto,«[[WrappedFunction]]»).
        // AD-HOC: The object is the one that Web IDL creates for a constructor of an interface, whose prototype
        //         NewTarget gives.
        // 4. Set susp.[[WrappedFunction]] to jsFun.
        // 5. Return susp.
        Ok(allocate(cx.vm(), |_| Self { wrapped_function }))
    }

    pub(crate) fn from_value(value: Value) -> Option<Ref<Self>> {
        implementation_of_value(value)
    }

    pub(crate) fn wrapped_function(&self) -> Gc<FunctionObject> {
        self.wrapped_function
    }
}
