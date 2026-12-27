/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.6

use core::cell::Cell;

use libjs_rust::api::{Gc, Realm, RecordedCell, Trace, Vm};

use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use super::web_gl_shader::WebGLShader;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, inherits};

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLProgram {
    object: WebGLObject,
    pub(crate) attached_vertex_shader: RecordedCell<Option<Ref<WebGLShader>>>,
    pub(crate) attached_fragment_shader: RecordedCell<Option<Ref<WebGLShader>>>,
    /// How many times the program has been linked. A link assigns the program's uniforms their locations anew, so a
    /// location from before the last one names nothing in it.
    #[gc(untraced)]
    link_count: Cell<u32>,
    /// The flush that publishes the last link of the program.
    #[gc(untraced)]
    flush_with_last_link: Cell<u64>,
}

impl Wrappable for WebGLProgram {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.object.finalize(ObjectKind::Program);
        // NB: GL detaches the shaders of a deleted program, and the page may have deleted them before.
        for attached_shader in [&object.attached_vertex_shader, &object.attached_fragment_shader] {
            if let Some(shader) = attached_shader.get() {
                shader.parent().finalize_attachment();
            }
        }
    }
}

inherits!(WebGLProgram, WebGLObject, object);

impl WebGLProgram {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |_| Self {
            object: WebGLObject::new(context, handle),
            attached_vertex_shader: RecordedCell::new(None),
            attached_fragment_shader: RecordedCell::new(None),
            link_count: Cell::new(0),
            flush_with_last_link: Cell::new(0),
        })
    }

    pub(crate) fn link_count(&self) -> u32 {
        self.link_count.get()
    }

    pub(crate) fn flush_with_last_link(&self) -> u64 {
        self.flush_with_last_link.get()
    }

    pub(crate) fn note_link(&self, flush_publishing_it: u64) {
        self.link_count.set(self.link_count.get().wrapping_add(1));
        self.flush_with_last_link.set(flush_publishing_it);
    }
}
