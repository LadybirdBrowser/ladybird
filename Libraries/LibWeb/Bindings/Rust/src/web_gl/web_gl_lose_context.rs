/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/extensions/WEBGL_lose_context/

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::context_loss::{lose_context_until_page_restores_it, restore_context_lost_by_page};
use super::state::{ContextRef, ContextState};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct WebGLLoseContext {
    context: ContextRef,
}

impl Wrappable for WebGLLoseContext {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.context.state().canvas().relevant_realm()
    }
}

impl WebGLLoseContext {
    pub(crate) fn create(vm: &Vm, context: &ContextState) -> Ref<Self> {
        allocate(vm, |_| Self {
            context: context.context_ref(),
        })
    }

    pub(crate) fn lose_context(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        lose_context_until_page_restores_it(cx.vm(), self.context);
        Ok(())
    }

    pub(crate) fn restore_context(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        restore_context_lost_by_page(cx.vm(), self.context);
        Ok(())
    }
}
