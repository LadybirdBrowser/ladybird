/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bytes that a platform object owns, which script of each wrapper world reads and writes through an ArrayBuffer of
//! its own.

use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, DataBlock, EmbedderCell, EmbedderClass, EmbedderValue, ExternalMemorySize,
    ExternalPrimitiveStorage, ForeignCellSlot, Gc, GcRefCell, Object, OwnedBackingStore, Trace, Value, Vm,
};

use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::world::{BrandedCallContext, StoredValue};
use crate::bindings::wrapper_world::WrapperWorld;

/// The ArrayBuffer over the bytes that script of one wrapper world gets.
#[derive(Trace)]
struct WorldObject {
    world: WrapperWorld,
    object: StoredValue,
}

/// Bytes that a platform object owns, and the object over them of each wrapper world that asked for one. A platform
/// object has a wrapper in each world, and what it returns there is an object of that world over the same bytes, so
/// script of every world reads and writes the same bytes without getting an object of another world.
///
/// NB: The buffer of each world is one of its own. Detaching it, as transferring it does, detaches that buffer only:
///     the transfer takes a copy of the bytes, which stay where they are for the buffers of the other worlds. That copy
///     makes it fit only small bytes that script rarely transfers, such as those of Web Authentication.
#[derive(Trace)]
pub(crate) struct WorldBytes {
    #[gc(untraced)]
    store: OwnedBackingStore,
    objects: GcRefCell<Vec<WorldObject>>,
}

static WORLD_BYTES_CLASS: EmbedderClass<WorldBytes> = EmbedderClass::new_with_external_memory_size("WorldBytes");

impl EmbedderValue for WorldBytes {
    const CLASS: &'static EmbedderClass<Self> = &WORLD_BYTES_CLASS;
}

impl ExternalMemorySize for WorldBytes {
    fn external_memory_size(&self) -> usize {
        self.store.capacity()
    }
}

pub(crate) type WorldBytesRef = Gc<EmbedderCell<WorldBytes>>;

impl WorldBytes {
    /// New bytes that hold a copy of the bytes.
    pub(crate) fn create(vm: &Vm, bytes: &[u8]) -> WorldBytesRef {
        let store = OwnedBackingStore::create_uninitialized(bytes.len()).expect("allocating the bytes succeeds");
        if !bytes.is_empty() {
            // SAFETY: The store has room for the bytes, and nothing else refers to it yet.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), store.data(), bytes.len()) };
        }
        let size = store.capacity();
        let world_bytes = WORLD_BYTES_CLASS.allocate(vm, |_| Self {
            store,
            objects: GcRefCell::new(Vec::new()),
        });
        vm.heap().did_allocate_external_memory(size);
        world_bytes
    }

    fn len(&self) -> usize {
        self.store.size()
    }

    /// A copy of the bytes as they are now. Script of each world writes them through its own buffer, but cannot detach
    /// them: detaching a buffer over them takes a copy.
    pub(crate) fn to_vec(&self) -> Vec<u8> {
        let length = self.len();
        let mut bytes = vec![0; length];
        if length != 0 {
            // SAFETY: The store has `length` bytes, and nothing writes them while they are copied.
            unsafe { core::ptr::copy_nonoverlapping(self.store.data(), bytes.as_mut_ptr(), length) };
        }
        bytes
    }

    /// The ArrayBuffer over the bytes of the wrapper world of the call, which the first call in the world creates in
    /// the realm of the call.
    pub(crate) fn array_buffer(this: WorldBytesRef, cx: &BrandedCallContext<'_>) -> Gc<ArrayBuffer> {
        let world = wrapper_world_of(cx.vm(), cx.realm());
        let existing = this
            .objects
            .borrow()
            .iter()
            .find_map(|entry| (entry.world == world).then_some(entry.object));
        if let Some(buffer) = existing {
            // NB: The buffer is of the world of the call, in which it loads as it is.
            return buffer
                .load(cx)
                .raw()
                .as_object()
                .downcast::<ArrayBuffer>()
                .expect("the object of a world is its ArrayBuffer");
        }

        let buffer = if this.len() == 0 {
            ArrayBuffer::create_from_bytes(cx.vm(), cx.realm(), &[], ArrayBufferShared::No)
        } else {
            // NB: The buffer names the cell as the owner of the bytes, so the bytes live as long as any buffer does.
            let owner = ForeignCellSlot::empty();
            // SAFETY: The cell is live, and the slot keeps it so.
            unsafe { owner.set(Some(this.as_non_null().cast())) };
            let storage = ExternalPrimitiveStorage::new(owner, this.store.handle(), Some(this.len()));
            ArrayBuffer::create_from_data_block(
                cx.vm(),
                cx.realm(),
                DataBlock::external(storage, ArrayBufferShared::No),
            )
        };
        this.objects.borrow_mut(cx.vm()).push(WorldObject {
            world,
            object: Value::from_object(buffer.upcast::<Object>()).into(),
        });
        buffer
    }
}
