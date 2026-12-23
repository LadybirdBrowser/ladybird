/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{ArrayBuffer, Gc, MarkedVec, Value, Vm};

use crate::bindings::conversions::{ArrayBufferView, BufferSource};

/// A sequence<ArrayBuffer> rooted for the duration of the constructor call.
pub(crate) type ArrayBufferTransferList<'vm> = MarkedVec<'vm, Gc<ArrayBuffer>>;

pub(crate) fn validate_transfer_list(
    vm: &Vm,
    list: &ArrayBufferTransferList<'_>,
    source: Gc<ArrayBuffer>,
) -> Option<bool> {
    use crate::html::structured_serialize::memory::SerializationMemory;
    let seen = SerializationMemory::new(vm);
    for buffer in list.values().iter().copied() {
        let value = Value::from_object(buffer);
        if buffer.is_detached() || !buffer.detach_key().is_undefined() || seen.contains(value) {
            return None;
        }
        seen.set(value, seen.size());
    }
    Some(seen.contains(Value::from_object(source)))
}

/// The union of WebIDL/Buffers.idl, whose members the bindings convert.
#[derive(Clone, Copy)]
pub(crate) enum AllowSharedBufferSource {
    ArrayBuffer(Gc<ArrayBuffer>),
    SharedArrayBuffer(Gc<ArrayBuffer>),
    ArrayBufferView(ArrayBufferView),
}

impl From<AllowSharedBufferSource> for BufferSource {
    fn from(source: AllowSharedBufferSource) -> Self {
        match source {
            AllowSharedBufferSource::ArrayBuffer(buffer) | AllowSharedBufferSource::SharedArrayBuffer(buffer) => {
                Self::ArrayBuffer(buffer)
            }
            AllowSharedBufferSource::ArrayBufferView(view) => view.into(),
        }
    }
}
