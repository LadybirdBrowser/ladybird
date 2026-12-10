/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SourceBufferList, https://w3c.github.io/media-source/#sourcebufferlist

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, GcRefCell, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::media_source_extensions::source_buffer::{AnySourceBuffer, SourceBuffer};

// https://w3c.github.io/media-source/#dom-sourcebufferlist
#[derive(Trace)]
pub(crate) struct SourceBufferList {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    buffers: GcRefCell<Vec<Ref<SourceBuffer>>>,
}

impl Wrappable for SourceBufferList {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for SourceBufferList {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl SourceBufferList {
    /// A new, empty list of a MediaSource in the realm.
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>) -> Ref<Self> {
        let list = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            buffers: GcRefCell::new(Vec::new()),
        });
        list.event_target.set_owner(list);
        list
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn buffers(&self) -> core::cell::Ref<'_, Vec<Ref<SourceBuffer>>> {
        self.buffers.borrow()
    }

    pub(crate) fn append(&self, vm: &Vm, buffer: Ref<SourceBuffer>) {
        self.buffers.borrow_mut(vm).push(buffer);
    }

    /// Inserts the buffer where it keeps the order that the buffers have in the ordered list, which has it.
    pub(crate) fn insert_in_order_of(&self, vm: &Vm, buffer: Ref<SourceBuffer>, ordered_list: &SourceBufferList) {
        assert!(!self.contains(&buffer));
        assert!(ordered_list.contains(&buffer));

        let mut insertion_index = 0;
        for ordered_buffer in ordered_list.buffers().iter() {
            if ordered_buffer.as_ptr() == buffer.as_ptr() {
                break;
            }
            if self.contains(ordered_buffer) {
                insertion_index += 1;
            }
        }
        self.buffers.borrow_mut(vm).insert(insertion_index, buffer);
    }

    pub(crate) fn remove(&self, vm: &Vm, buffer: &Ref<SourceBuffer>) {
        let mut buffers = self.buffers.borrow_mut(vm);
        let index = buffers
            .iter()
            .position(|contained_buffer| contained_buffer.as_ptr() == buffer.as_ptr())
            .expect("the list has the buffer");
        buffers.remove(index);
    }

    pub(crate) fn remove_all_buffers(&self, vm: &Vm) {
        self.buffers.borrow_mut(vm).clear();
    }

    pub(crate) fn contains(&self, buffer: &Ref<SourceBuffer>) -> bool {
        self.buffers
            .borrow()
            .iter()
            .any(|contained_buffer| contained_buffer.as_ptr() == buffer.as_ptr())
    }

    /// The buffer of the list that is the object, if the list has it.
    pub(crate) fn find(&self, buffer: &AnySourceBuffer) -> Option<Ref<SourceBuffer>> {
        let buffer: &SourceBuffer = buffer;
        self.buffers
            .borrow()
            .iter()
            .find(|contained_buffer| {
                let contained_buffer: &SourceBuffer = contained_buffer;
                core::ptr::eq(contained_buffer, buffer)
            })
            .copied()
    }

    // https://w3c.github.io/media-source/#dom-sourcebufferlist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.buffers.borrow().len()).expect("a list has fewer buffers than an index can name"))
    }

    // https://w3c.github.io/media-source/#dfn-sourcebufferlist-getter
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Ref<SourceBuffer>> {
        // 1. If index is greater than or equal to the length attribute then return undefined and abort these steps.
        // NB: The bindings only ask for the buffers at the indices that the list supports.

        // 2. Return the index'th SourceBuffer object in the list.
        Ok(self.buffers.borrow()[index as usize])
    }
}
