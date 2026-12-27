/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.3

use core::cell::{Cell, RefCell};

use libjs_rust::api::{Gc, Realm, Trace};

use super::object_memory::{DroppedObject, ObjectKind, delete_dropped_objects_after_collection};
use super::state::{ContextRef, ContextState};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::canvas_2d::compositor_memory::CompositorMemory;

pub(crate) struct InvalidOperation;

#[derive(Trace)]
pub(crate) struct WebGLObject {
    context: ContextRef,
    #[gc(untraced)]
    handle: u32,
    /// Restoring a lost context starts a new generation, in which the objects of earlier ones are invalid. No object is
    /// valid while the context is lost.
    #[gc(untraced)]
    context_generation: u64,
    #[gc(untraced)]
    invalidated: Cell<bool>,
    #[gc(untraced)]
    marked_for_deletion: Cell<bool>,
    /// How many programs have this shader attached, or whether this program is the current one. A deleted shader or
    /// program stays valid until that is zero, and only then is deleted in GL.
    #[gc(untraced)]
    attachment_count: Cell<u32>,
    #[gc(untraced)]
    label: RefCell<UsvString>,
    #[gc(untraced)]
    memory: CompositorMemory,
    /// Whether the page bound the object, which is what creates some kinds of objects in GL.
    #[gc(untraced)]
    was_bound: Cell<bool>,
}

impl Wrappable for WebGLObject {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.context.state().canvas().relevant_realm()
    }
}

impl WebGLObject {
    pub(crate) fn new(context: &ContextState, handle: u32) -> Self {
        Self {
            context: context.context_ref(),
            handle,
            context_generation: context.context_generation(),
            invalidated: Cell::new(false),
            marked_for_deletion: Cell::new(false),
            attachment_count: Cell::new(0),
            label: RefCell::new(UsvString::from_ascii(b"")),
            memory: CompositorMemory::default(),
            was_bound: Cell::new(false),
        }
    }

    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.label.borrow().clone())
    }

    pub(crate) fn set_label(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        self.label.replace(value);
        Ok(())
    }

    fn validate_context(&self, context: &ContextState) -> Result<(), InvalidOperation> {
        if core::ptr::eq(self.context.state(), context) {
            Ok(())
        } else {
            Err(InvalidOperation)
        }
    }

    /// Whether this object belongs to `context`, and was deleted there rather than lost with an earlier context.
    pub(crate) fn was_deleted_in(&self, context: &ContextState) -> bool {
        self.validate_context(context).is_ok()
            && self.invalidated.get()
            && self.context_generation == context.context_generation()
    }

    pub(crate) fn invalidated_for_context(&self, context: &ContextState) -> bool {
        self.invalidated.get() || self.context_generation != context.context_generation() || context.is_context_lost()
    }

    pub(crate) fn invalidate(&self) {
        self.invalidated.set(true);
        self.count_memory(0);
    }

    /// Notes what the GL object takes in the Compositor now.
    pub(crate) fn count_memory(&self, size: usize) {
        self.context.state().canvas().set_size_in_compositor(&self.memory, size);
    }

    pub(crate) fn memory_size(&self) -> usize {
        self.memory.size()
    }

    pub(crate) fn note_bound(&self) {
        self.was_bound.set(true);
    }

    pub(crate) fn was_bound(&self) -> bool {
        self.was_bound.get()
    }

    /// Has the context delete the GL object, unless the page deleted it. LibGC finalizes this object, as nothing uses it
    /// anymore.
    pub(crate) fn finalize(&self, kind: ObjectKind) {
        self.finalize_with_handle(kind, self.handle);
    }

    pub(crate) fn finalize_with_handle(&self, kind: ObjectKind, handle: u32) {
        let context = self.context.state();
        if self.invalidated.replace(true) || self.context_generation != context.context_generation() {
            return;
        }
        context
            .dropped_objects
            .borrow_mut()
            .push(DroppedObject { kind, handle });
        delete_dropped_objects_after_collection();
    }

    pub(crate) fn handle(&self, context: &ContextState) -> Result<u32, InvalidOperation> {
        self.handle_for_query(context)?.ok_or(InvalidOperation)
    }

    pub(crate) fn handle_for_deletion(&self, context: &ContextState) -> Result<Option<u32>, InvalidOperation> {
        let handle = self.handle_for_query(context)?;
        if handle.is_none() || self.marked_for_deletion.replace(true) {
            return Ok(None);
        }
        if self.attachment_count.get() != 0 {
            return Ok(None);
        }
        self.invalidate();
        Ok(handle)
    }

    pub(crate) fn is_marked_for_deletion(&self) -> bool {
        self.marked_for_deletion.get()
    }

    pub(crate) fn did_attach(&self) {
        self.attachment_count.set(self.attachment_count.get() + 1);
    }

    /// The handle to delete in GL, if this was the last attachment of a deleted object.
    #[must_use]
    pub(crate) fn did_detach(&self) -> Option<u32> {
        let attachment_count = self.attachment_count.get() - 1;
        self.attachment_count.set(attachment_count);
        if attachment_count != 0 || !self.marked_for_deletion.get() {
            return None;
        }
        self.invalidate();
        Some(self.handle)
    }

    /// did_detach() for a shader whose program LibGC finalizes.
    pub(crate) fn finalize_attachment(&self) {
        if self.attachment_count.get() == 1 && self.marked_for_deletion.get() {
            self.finalize(ObjectKind::Shader);
        }
        self.attachment_count.set(self.attachment_count.get() - 1);
    }

    /// `None` for a deleted or lost object, which a question about it has an answer for without asking GL.
    pub(crate) fn handle_for_query(&self, context: &ContextState) -> Result<Option<u32>, InvalidOperation> {
        self.validate_context(context)?;
        Ok((!self.invalidated_for_context(context)).then_some(self.handle))
    }
}

macro_rules! modules_of_interfaces_that_only_inherit_from_web_gl_object {
    ($(
        $(#[$specification_link:meta])*
        $module:ident :: $interface:ident => $kind:ident
    ),+ $(,)?) => {$(
        $(#[$specification_link])*
        pub(crate) mod $module {
            use libjs_rust::api::{Gc, Realm, Trace, Vm};

            use $crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
            use $crate::web_gl::object_memory::ObjectKind;
            use $crate::web_gl::state::ContextState;
            use $crate::web_gl::web_gl_object::WebGLObject;

            #[repr(transparent)]
            #[derive(Trace)]
            pub(crate) struct $interface {
                object: WebGLObject,
            }

            impl Wrappable for $interface {
                fn relevant_realm(&self) -> Option<Gc<Realm>> {
                    self.object.relevant_realm()
                }

                const OWNS_EXTERNAL_MEMORY: bool = true;

                fn external_memory_size(&self) -> usize {
                    self.object.memory_size()
                }

                const FINALIZES: bool = true;

                fn finalize(object: Ref<Self>) {
                    object.object.finalize(ObjectKind::$kind);
                }
            }

            inherits!($interface, WebGLObject, object);

            impl $interface {
                pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
                    allocate(
                        vm,
                        |_| Self {
                            object: WebGLObject::new(context, handle),
                        },
                    )
                }
            }
        }
    )+};
}
pub(crate) use modules_of_interfaces_that_only_inherit_from_web_gl_object;
