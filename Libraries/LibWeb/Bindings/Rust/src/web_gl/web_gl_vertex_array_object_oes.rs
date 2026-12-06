/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/extensions/OES_vertex_array_object/

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use super::web_gl_vertex_array_object::VertexArrayState;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};

#[derive(Trace)]
pub(crate) struct WebGLVertexArrayObjectOES {
    object: WebGLObject,
    pub(crate) state: VertexArrayState,
}

impl Wrappable for WebGLVertexArrayObjectOES {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }
}

impl Inherits<WebGLObject> for WebGLVertexArrayObjectOES {
    fn parent(&self) -> &WebGLObject {
        &self.object
    }
}

impl WebGLVertexArrayObjectOES {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |defer_gc| Self {
            object: WebGLObject::new(context, handle),
            state: VertexArrayState::new(defer_gc),
        })
    }
}
