/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/extensions/OES_vertex_array_object/

use core::cell::Cell;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::indexed_bindings::IndexedBindings;
use super::state::{Binding, ContextState};
use super::web_gl_buffer::WebGLBuffer;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};

#[derive(Trace)]
pub(crate) struct WebGLVertexArrayObjectOES {
    object: WebGLObject,
    /// NB: ELEMENT_ARRAY_BUFFER_BINDING is state of the vertex array object.
    pub(crate) element_array_buffer_binding: Binding<WebGLBuffer>,
    /// NB: VERTEX_ATTRIB_ARRAY_BUFFER_BINDING of each vertex attribute is state of the vertex array object.
    pub(crate) attribute_buffer_bindings: IndexedBindings<WebGLBuffer>,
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
            element_array_buffer_binding: Cell::new(None),
            attribute_buffer_bindings: IndexedBindings::new(defer_gc),
        })
    }
}
