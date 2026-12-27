/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.4

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::buffer_kind::{BufferKind, KindOfFirstBinding};
use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLBuffer {
    object: WebGLObject,
    #[gc(untraced)]
    kind: KindOfFirstBinding,
}

impl Wrappable for WebGLBuffer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }

    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        self.object.memory_size()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.object.finalize(ObjectKind::Buffer);
    }
}

inherits!(WebGLBuffer, WebGLObject, object);

impl WebGLBuffer {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |_| Self {
            object: WebGLObject::new(context, handle),
            kind: KindOfFirstBinding::default(),
        })
    }

    pub(crate) fn kind_allows_binding_to(&self, target: u32) -> bool {
        self.kind.allows_binding_to(target)
    }

    pub(crate) fn kind(&self) -> Option<BufferKind> {
        self.kind.get()
    }

    pub(crate) fn was_bound_as(&self, kind: BufferKind) {
        self.kind.record_binding_as(kind);
    }
}
