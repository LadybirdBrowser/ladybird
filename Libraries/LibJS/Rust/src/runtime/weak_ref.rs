/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{GcCell, define_cell};
use crate::gc::sweep::Sweep;
use crate::gc::weak_container::WeakContainer;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::preserve_identity_of_value_held_weakly;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::realm::Realm;
use crate::snapshot::{RealmLoader, weak};

/// Empty once it died.
struct Target(Cell<Value>);

impl SnapshotField for Target {
    fn wire() -> Wire {
        Wire::optional(Value::wire())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let target = self.0.get();
        weak::write_held((!target.is_empty()).then(|| target.as_cell()), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let target = weak::read_held(loader)?;
        Ok(Self(Cell::new(target.map_or(Value::EMPTY, weak::value_of))))
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "WeakRef", after = WeakRef::register_loaded)]
pub struct WeakRef {
    base: Object,
    /// The object or symbol the WeakRef refers to, which is empty once it died. It is held weakly, and
    /// remove_dead_cells() hands its slot to a collection that moves cells.
    #[gc(untraced = "remove_dead_cells() clears it once the target dies")]
    #[snapshot("[[WeakRefTarget]]")]
    value: Target,
    /// The execution generation in which the WeakRef last added its target to the kept objects of the VM.
    #[gc(untraced)]
    #[snapshot(made_again = "no job of the loading process asked for the target", init = Cell::new(u64::MAX))]
    last_execution_generation: Cell<u64>,
}

define_object_class!(WeakRef, extends: [Object], methods: {
    initialize: WeakRef::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl WeakRef {
    fn register_loaded(&self, loader: &mut Loader<'_>) {
        let RealmLoader { vm, realm, .. } = RealmLoader::of(loader);
        WeakRef::initialize(self, vm, *realm);
    }

    /// A WeakRef to `value`, an object or a symbol.
    pub fn new(vm: &Vm, realm: Gc<Realm>, value: Value, prototype: Gc<Object>) -> WeakRef {
        assert!(value.is_object() || value.is_symbol());
        preserve_identity_of_value_held_weakly(value);
        vm.add_to_kept_objects(value);
        WeakRef {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            value: Target(Cell::new(value)),
            last_execution_generation: Cell::new(vm.head.execution_generation.get()),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, value: Value) -> Gc<WeakRef> {
        realm.create_object(vm, |_| {
            WeakRef::new(vm, realm, value, realm.intrinsics().weak_ref_prototype(vm))
        })
    }

    /// Registers the new WeakRef as a weak container.
    fn initialize(object: &Object, vm: &Vm, _: Gc<Realm>) {
        vm.register_weak_container(WeakContainer::new(object.as_gc(), WeakRef::remove_dead_cells));
    }

    /// The target, or empty once it died, without keeping it alive for the rest of the job as deref_target() does.
    pub fn value(&self) -> Value {
        self.value.0.get()
    }

    // 26.1.4.1 WeakRefDeref ( weakRef ), https://tc39.es/ecma262/#sec-weakrefderef
    /// The target, or empty once it died.
    pub fn deref_target(&self, vm: &Vm) -> Value {
        // 1. Let target be weakRef.[[WeakRefTarget]].
        let target = self.value.0.get();

        // 2. If target is not empty, then
        // NB: The WeakRef adds its target only once in a job, so that a loop does not grow the list.
        let execution_generation = vm.head.execution_generation.get();
        if !target.is_empty() && self.last_execution_generation.replace(execution_generation) != execution_generation {
            // a. Perform AddToKeptObjects(target).
            vm.add_to_kept_objects(target);
        }

        // b. Return target.
        // 3. Return undefined.
        target
    }

    fn remove_dead_cells(object: &Object, sweep: &Sweep<'_>) {
        let weak_ref = object
            .as_gc()
            .downcast::<WeakRef>()
            .expect("the weak container is a WeakRef");
        let value = weak_ref.value.0.get();
        let is_alive = value.is_empty() || !sweep.is_dead(value.as_cell());
        if !is_alive {
            weak_ref.value.0.set(Value::EMPTY);
            return;
        }
        if sweep.moves_cells() {
            // SAFETY: The slot is in the WeakRef, which nothing changes until the collection is over.
            unsafe { sweep.record_value_slot(&*weak_ref.value.0.as_ptr()) };
        }
    }
}
