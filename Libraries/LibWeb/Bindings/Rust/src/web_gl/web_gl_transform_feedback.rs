/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/2.0/#3.5

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::indexed_bindings::IndexedBindings;
use super::state::ContextState;
use super::web_gl_buffer::WebGLBuffer;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};

#[derive(Trace)]
pub(crate) struct WebGLTransformFeedback {
    object: WebGLObject,
    /// NB: The indexed TRANSFORM_FEEDBACK_BUFFER bindings are state of the transform feedback object.
    pub(crate) buffer_bindings: IndexedBindings<WebGLBuffer>,
}

impl Wrappable for WebGLTransformFeedback {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }
}

impl Inherits<WebGLObject> for WebGLTransformFeedback {
    fn parent(&self) -> &WebGLObject {
        &self.object
    }
}

impl WebGLTransformFeedback {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |defer_gc| Self {
            object: WebGLObject::new(context, handle),
            buffer_bindings: IndexedBindings::new(defer_gc),
        })
    }
}
