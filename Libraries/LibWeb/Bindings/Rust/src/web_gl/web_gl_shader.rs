/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.8

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLShader {
    object: WebGLObject,
    #[gc(untraced)]
    r#type: u32,
    #[gc(untraced)]
    source: RefCell<Utf16String>,
    /// The flush that publishes the last compile of the shader.
    #[gc(untraced)]
    flush_with_last_compile: Cell<u64>,
}

impl Wrappable for WebGLShader {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.object.finalize(ObjectKind::Shader);
    }
}

inherits!(WebGLShader, WebGLObject, object);

impl WebGLShader {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32, r#type: u32) -> Ref<Self> {
        allocate(vm, |_| Self {
            object: WebGLObject::new(context, handle),
            r#type,
            source: RefCell::new(Utf16String::from_ascii(b"")),
            flush_with_last_compile: Cell::new(0),
        })
    }

    pub(crate) fn r#type(&self) -> u32 {
        self.r#type
    }

    pub(crate) fn source(&self) -> Utf16String {
        self.source.borrow().clone()
    }

    pub(crate) fn set_source(&self, source: Utf16String) {
        self.source.replace(source);
    }

    pub(crate) fn flush_with_last_compile(&self) -> u64 {
        self.flush_with_last_compile.get()
    }

    pub(crate) fn note_compile(&self, flush_publishing_it: u64) {
        self.flush_with_last_compile.set(flush_publishing_it);
    }
}
