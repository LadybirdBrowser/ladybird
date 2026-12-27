/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://registry.khronos.org/webgl/specs/latest/1.0/#5.9

use core::cell::{Cell, RefCell};
use core::cmp::Reverse;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::object_memory::ObjectKind;
use super::state::ContextState;
use super::web_gl_object::WebGLObject;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};

/// The level that a texture of the largest size has as its last one.
const MAX_LEVEL: i32 = 14;

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLTexture {
    object: WebGLObject,
    #[gc(untraced)]
    target: Cell<Option<u32>>,
    /// The bytes of the images of the texture, by the target and level of each.
    #[gc(untraced)]
    image_sizes: RefCell<Vec<((u32, i32), usize)>>,
}

impl Wrappable for WebGLTexture {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.object.relevant_realm()
    }

    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        self.object.memory_size()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.object.finalize(ObjectKind::Texture);
    }
}

inherits!(WebGLTexture, WebGLObject, object);

impl WebGLTexture {
    pub(crate) fn create(vm: &Vm, context: &ContextState, handle: u32) -> Ref<Self> {
        allocate(vm, |_| Self {
            object: WebGLObject::new(context, handle),
            target: Cell::new(None),
            image_sizes: RefCell::new(Vec::new()),
        })
    }

    /// The target that the texture was first bound to, the only one it can be bound to from then on.
    pub(crate) fn target(&self) -> Option<u32> {
        self.target.get()
    }

    pub(crate) fn was_bound_to(&self, target: u32) {
        if self.target.get().is_none() {
            self.target.set(Some(target));
        }
    }

    pub(crate) fn count_image(&self, target: u32, level: i32, size: usize) {
        // NB: GL refuses any other level.
        if !(0..=MAX_LEVEL).contains(&level) {
            return;
        }
        let mut image_sizes = self.image_sizes.borrow_mut();
        match image_sizes.iter_mut().find(|(image, _)| *image == (target, level)) {
            Some((_, image_size)) => *image_size = size,
            None => image_sizes.push(((target, level), size)),
        }
        self.object.count_memory(image_sizes.iter().map(|(_, size)| size).sum());
    }

    /// Counts levels that were made from the largest one of each target, which take a third of its size together.
    pub(crate) fn count_mipmaps(&self) {
        let mut image_sizes = self.image_sizes.borrow_mut();
        // NB: The largest level is not the first one if the page changed TEXTURE_BASE_LEVEL.
        image_sizes.sort_by_key(|((target, level), size)| (*target, Reverse(*size), *level));
        image_sizes.dedup_by_key(|((target, _), _)| *target);
        for index in 0..image_sizes.len() {
            let ((target, level), size) = image_sizes[index];
            image_sizes.push(((target, level + 1), size / 3));
        }
        self.object.count_memory(image_sizes.iter().map(|(_, size)| size).sum());
    }
}
