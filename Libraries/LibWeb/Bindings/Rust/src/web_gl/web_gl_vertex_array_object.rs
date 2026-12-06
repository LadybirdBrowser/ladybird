/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/2.0/#3.6

use core::cell::Cell;

use libjs_rust::api::{DeferGc, Gc, Realm, Trace, Vm};

use super::indexed_bindings::IndexedBindings;
use super::state::{Binding, ContextState};
use super::web_gl_buffer::WebGLBuffer;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};

/// The state of a vertex array object, which a context also has for its default one.
#[derive(Trace)]
pub(crate) struct VertexArrayState {
    pub(crate) element_array_buffer_binding: Binding<WebGLBuffer>,
    /// NB: VERTEX_ATTRIB_ARRAY_BUFFER_BINDING of each vertex attribute.
    pub(crate) attribute_buffer_bindings: IndexedBindings<WebGLBuffer>,
}

impl VertexArrayState {
    pub(crate) fn new(defer_gc: &DeferGc<'_>) -> Self {
        Self {
            element_array_buffer_binding: Cell::new(None),
            attribute_buffer_bindings: IndexedBindings::new(defer_gc),
        }
    }
}

#[derive(Trace)]
pub(crate) struct WebGLVertexArrayObject {
    object: WebGLObject,
    pub(crate) state: VertexArrayState,
}

impl Wrappable for WebGLVertexArrayObject {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }
}

impl Inherits<WebGLObject> for WebGLVertexArrayObject {
    fn parent(&self) -> &WebGLObject {
        &self.object
    }
}

impl WebGLVertexArrayObject {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |defer_gc| Self {
            object: WebGLObject::new(context, handle),
            state: VertexArrayState::new(defer_gc),
        })
    }
}
