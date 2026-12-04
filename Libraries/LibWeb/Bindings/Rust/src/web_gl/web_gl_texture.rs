/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.9

use core::cell::Cell;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};

#[derive(Trace)]
pub(crate) struct WebGLTexture {
    object: WebGLObject,
    #[gc(untraced)]
    target: Cell<Option<u32>>,
}

impl Wrappable for WebGLTexture {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }
}

impl Inherits<WebGLObject> for WebGLTexture {
    fn parent(&self) -> &WebGLObject {
        &self.object
    }
}

impl WebGLTexture {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |_| Self {
            object: WebGLObject::new(context, handle),
            target: Cell::new(None),
        })
    }

    /// The target that the texture was first bound to, the only one it can be bound to from then on.
    pub(crate) fn target(&self) -> Option<u32> {
        self.target.get()
    }

    pub(crate) fn was_bound_to(&self, target: u32) {
        if self.target.get().is_none() {
            self.target.set(Some(target));
        }
    }
}
