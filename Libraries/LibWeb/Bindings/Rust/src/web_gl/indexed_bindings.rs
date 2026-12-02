/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects bound at the indices of an indexed binding point, such as the buffers of the vertex attributes or the
//! samplers of the texture units. Queries answer these objects, and the bindings keep them alive as GL does.

use libjs_rust::api::{DeferGc, GcRefCell, Trace, Vm};

use crate::bindings::interface::Ref;

#[derive(Trace)]
pub(crate) struct IndexedBindings<T: Trace + 'static> {
    objects: GcRefCell<Vec<Option<Ref<T>>>>,
}

impl<T: Trace + 'static> IndexedBindings<T> {
    pub(crate) fn new(_: &DeferGc<'_>) -> Self {
        Self {
            objects: GcRefCell::new(Vec::new()),
        }
    }

    pub(crate) fn get(&self, index: u32) -> Option<Ref<T>> {
        let index = usize::try_from(index).ok()?;
        self.objects.borrow().get(index).copied().flatten()
    }

    /// NB: The caller checks the index against the number of indices that GL has, so the bindings stay small.
    pub(crate) fn set(&self, vm: &Vm, index: u32, object: Option<Ref<T>>) {
        let index = usize::try_from(index).expect("an index of a binding point fits in usize");
        let mut objects = self.objects.borrow_mut(vm);
        if index >= objects.len() {
            if object.is_none() {
                return;
            }
            objects.resize(index + 1, None);
        }
        objects[index] = object;
    }

    pub(crate) fn unbind(&self, vm: &Vm, object: Ref<T>) {
        for bound in self.objects.borrow_mut(vm).iter_mut() {
            if bound.is_some_and(|bound| bound.as_ptr() == object.as_ptr()) {
                *bound = None;
            }
        }
    }

    pub(crate) fn clear(&self) {
        self.objects.replace(Vec::new());
    }
}
