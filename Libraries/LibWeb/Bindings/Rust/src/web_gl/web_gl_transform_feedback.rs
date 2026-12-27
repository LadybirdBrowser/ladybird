/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/2.0/#3.5

use core::cell::Cell;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::indexed_bindings::IndexedBindings;
use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_buffer::WebGLBuffer;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLTransformFeedback {
    object: WebGLObject,
    /// NB: The indexed TRANSFORM_FEEDBACK_BUFFER bindings are state of the transform feedback object.
    pub(crate) buffer_bindings: IndexedBindings<WebGLBuffer>,
    #[gc(untraced)]
    pub(crate) activity: TransformFeedbackActivity,
}

/// NB: GL refuses some calls while transform feedback is active, and leaves its state as it was.
#[derive(Default)]
pub(crate) struct TransformFeedbackActivity {
    pub(crate) active: Cell<bool>,
    pub(crate) paused: Cell<bool>,
}

impl TransformFeedbackActivity {
    pub(crate) fn is_active_and_unpaused(&self) -> bool {
        self.active.get() && !self.paused.get()
    }

    pub(crate) fn reset(&self) {
        self.active.set(false);
        self.paused.set(false);
    }
}

impl Wrappable for WebGLTransformFeedback {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        // NB: GL refuses to delete an active transform feedback object.
        if !object.activity.active.get() {
            object.object.finalize(ObjectKind::TransformFeedback);
        }
    }
}

inherits!(WebGLTransformFeedback, WebGLObject, object);

impl WebGLTransformFeedback {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |defer_gc| Self {
            object: WebGLObject::new(context, handle),
            buffer_bindings: IndexedBindings::new(defer_gc),
            activity: TransformFeedbackActivity::default(),
        })
    }
}
