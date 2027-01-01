/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use hashbrown::HashSet;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::gc::weak_container::WeakContainer;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, ObjectMethods};
use crate::runtime::realm::Realm;
use crate::snapshot::{RealmLoader, expect, weak};

/// The values of a WeakSet. This stores cell pointers instead of object pointers to aide with sweeping. The values are
/// weak: the VM's sweep callback removes the ones that died.
#[derive(Default)]
struct WeakSetValues(HashSet<Gc<CellHeader>, foldhash::fast::RandomState>);

// SAFETY: Visits nothing, since every value is held weakly and removed in remove_dead_cells() once it dies, which then
//         also hands the slots of the surviving values to a collection that moves cells.
unsafe impl Trace for WeakSetValues {
    fn trace(&self, _: &mut Visitor) {}
}

impl SnapshotField for WeakSetValues {
    fn wire() -> Wire {
        Wire::list(Value::wire())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let values = weak::entries_to_keep(self.0.iter().map(|&value| (value, Value::UNDEFINED)), writer);
        writer.write_unsigned(values.len() as u64);
        for &(value, _) in values.iter() {
            weak::write_key(value, writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let mut values = Self::default();
        for _ in 0..loader.read_count()? {
            let is_new = values.0.insert(weak::read_key(loader)?);
            expect(is_new, "a collection has a key twice")?;
        }
        Ok(values)
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "WeakSet", after = WeakSet::register_loaded)]
pub struct WeakSet {
    base: Object,
    #[snapshot("[[WeakSetData]]")]
    values: GcRefCell<WeakSetValues>,
}

static WEAK_SET_METHODS: ObjectMethods = ObjectMethods {
    initialize: WeakSet::initialize,
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(
    WeakSet,
    Object,
    extends: [Object],
    methods: WEAK_SET_METHODS,
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for WeakSet {
    fn external_memory_size(&self) -> usize {
        self.values.borrow().0.allocation_size()
    }
}

impl Finalize for WeakSet {
    fn finalize(&self) {
        drop(self.values.replace(WeakSetValues::default()));
    }
}

impl WeakSet {
    fn register_loaded(&self, loader: &mut Loader<'_>) {
        let RealmLoader { vm, realm, .. } = RealmLoader::of(loader);
        WeakSet::initialize(self, vm, *realm);
    }

    pub fn new(_: &DeferGc<'_>, vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> WeakSet {
        WeakSet {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            values: GcRefCell::new(WeakSetValues::default()),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<WeakSet> {
        realm.create_object(vm, |defer_gc| {
            WeakSet::new(defer_gc, vm, realm, realm.intrinsics().weak_set_prototype(vm))
        })
    }

    /// Registers the new WeakSet as a weak container.
    fn initialize(object: &Object, vm: &Vm, _: Gc<Realm>) {
        vm.register_weak_container(WeakContainer::new(object.as_gc(), WeakSet::remove_dead_cells));
    }

    pub fn weak_set_has(&self, value: Gc<CellHeader>) -> bool {
        self.values.borrow().0.contains(&value)
    }

    pub fn weak_set_add(&self, vm: &Vm, value: Gc<CellHeader>) {
        let mut values = self.values.borrow_mut(vm);
        let old_size = values.0.allocation_size();
        values.0.insert(value);
        let new_size = values.0.allocation_size();
        drop(values);
        vm.heap().account_external_memory_change(old_size, new_size);
    }

    pub fn weak_set_remove(&self, vm: &Vm, value: Gc<CellHeader>) -> bool {
        self.values.borrow_mut(vm).0.remove(&value)
    }

    pub fn weak_set_size(&self) -> usize {
        self.values.borrow().0.len()
    }

    fn remove_dead_cells(object: &Object, sweep: &Sweep<'_>) {
        let weak_set = object
            .as_gc()
            .downcast::<WeakSet>()
            .expect("the weak container is a WeakSet");
        let mut values = weak_set.values.borrow_mut_in_sweep(sweep);
        values.0.retain(|&cell| !sweep.is_dead(cell));
        if sweep.moves_cells() {
            // NB: The values are hashed by their identity hash, which moves do not change, so the table stays as it is.
            for value in &values.0 {
                // SAFETY: Only the set's own methods change the table, and none runs until the collection is over.
                unsafe { sweep.record_slot(value) };
            }
        }
    }
}
