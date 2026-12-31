/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.6

use core::cell::Cell;

use ak::{Generation, GenerationCounter};
use libjs_rust::api::{Gc, Realm, RecordedCell, Trace, Vm};

use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use super::web_gl_shader::WebGLShader;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLProgram {
    object: WebGLObject,
    pub(crate) attached_vertex_shader: RecordedCell<Option<Ref<WebGLShader>>>,
    pub(crate) attached_fragment_shader: RecordedCell<Option<Ref<WebGLShader>>>,
    /// Moves on with each link of the program. A link assigns the program's uniforms their locations anew, so a
    /// location from before the last one names nothing in it.
    #[gc(untraced)]
    link_generation: GenerationCounter,
    #[gc(untraced)]
    was_linked: Cell<bool>,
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
                shader.finalize_attachment();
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
            link_generation: GenerationCounter::new(),
            was_linked: Cell::new(false),
            flush_with_last_link: Cell::new(0),
        })
    }

    pub(crate) fn link_generation(&self) -> Generation {
        self.link_generation.current()
    }

    pub(crate) fn was_linked(&self) -> bool {
        self.was_linked.get()
    }

    pub(crate) fn flush_with_last_link(&self) -> u64 {
        self.flush_with_last_link.get()
    }

    pub(crate) fn note_link(&self, flush_publishing_it: u64) {
        self.link_generation.advance();
        self.was_linked.set(true);
        self.flush_with_last_link.set(flush_publishing_it);
    }
}
