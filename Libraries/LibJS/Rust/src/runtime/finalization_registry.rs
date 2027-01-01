/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::hash::BuildHasher;

use hashbrown::HashTable;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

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
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::job_callback::JobCallback;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, ObjectMethods};
use crate::runtime::realm::Realm;
use crate::snapshot::{RealmLoader, weak};

struct FinalizationRecord {
    /// Held weakly, and cleared once it died.
    target: Option<Gc<CellHeader>>,
    /// Empty only for a removed record.
    held_value: Value,
    /// Held weakly, and cleared once it died: nothing can pass it to unregister() anymore.
    unregister_token: Option<Gc<CellHeader>>,
}

impl FinalizationRecord {
    const EMPTY: Self = Self {
        target: None,
        held_value: Value::EMPTY,
        unregister_token: None,
    };

    fn awaits_cleanup(&self) -> bool {
        self.target.is_none() && !self.held_value.is_empty()
    }
}

#[derive(Default)]
struct TokenIndex {
    latest: HashTable<usize>,
    hasher: foldhash::fast::RandomState,
    previous: Vec<usize>,
}

impl TokenIndex {
    fn insert(&mut self, records: &[FinalizationRecord], position: usize) {
        let Some(token) = records[position].unregister_token else {
            return;
        };
        let hasher = &self.hasher;
        self.latest
            .entry(
                hasher.hash_one(token),
                |&index| records[index].unregister_token == Some(token),
                |&index| {
                    hasher.hash_one(
                        records[index]
                            .unregister_token
                            .expect("every indexed record has a token"),
                    )
                },
            )
            .and_modify(|latest| {
                self.previous.resize(position + 1, usize::MAX);
                self.previous[position] = *latest;
                *latest = position;
            })
            .or_insert(position);
    }

    fn remove_record(&mut self, records: &[FinalizationRecord], position: usize) {
        let Some(token) = records[position].unregister_token else {
            return;
        };
        // Only the head of a token's chain has to point at a live record. Both walks skip cleared links.
        let Ok(mut entry) = self
            .latest
            .find_entry(self.hasher.hash_one(token), |&index| index == position)
        else {
            return;
        };
        let mut previous = position;
        while let Some(&index) = self.previous.get(previous) {
            if index == usize::MAX {
                break;
            }
            if !records[index].held_value.is_empty() {
                *entry.get_mut() = index;
                return;
            }
            previous = index;
        }
        entry.remove();
    }

    fn remove(&mut self, records: &mut [FinalizationRecord], token: Gc<CellHeader>) -> usize {
        let Ok(entry) = self.latest.find_entry(self.hasher.hash_one(token), |&index| {
            records[index].unregister_token == Some(token)
        }) else {
            return 0;
        };
        let mut position = entry.remove().0;
        let mut removed = 0;
        while position != usize::MAX {
            if !records[position].held_value.is_empty() {
                records[position] = FinalizationRecord::EMPTY;
                removed += 1;
            }
            position = self.previous.get(position).copied().unwrap_or(usize::MAX);
        }
        removed
    }
}

#[derive(Default)]
struct FinalizationRecords {
    entries: Vec<FinalizationRecord>,
    index: Option<Box<TokenIndex>>,
    /// Whether a token that the index has died.
    index_is_stale: bool,
    removed: usize,
    next_cleanup: usize,
}

impl FinalizationRecords {
    fn external_memory_size(&self) -> usize {
        let index_size = self.index.as_ref().map_or(0, |index| {
            size_of::<TokenIndex>() + index.latest.allocation_size() + index.previous.capacity() * size_of::<usize>()
        });
        self.entries.capacity() * size_of::<FinalizationRecord>() + index_size
    }

    /// Forgets the index if a token in it died. A sweep leaves this to the next change of the records, which accounts
    /// for the memory it frees.
    fn drop_stale_index(&mut self) {
        if core::mem::take(&mut self.index_is_stale) {
            self.index = None;
        }
    }

    fn push(&mut self, record: FinalizationRecord) {
        self.drop_stale_index();
        let position = self.entries.len();
        self.entries.push(record);
        if let Some(index) = &mut self.index {
            index.insert(&self.entries, position);
        }
    }

    fn compact(&mut self) {
        self.index = None;
        self.index_is_stale = false;
        self.entries.retain(|record| !record.held_value.is_empty());
        self.removed = 0;
        self.next_cleanup = 0;
    }

    fn pending_record(&self) -> Option<usize> {
        self.entries[self.next_cleanup..]
            .iter()
            .position(FinalizationRecord::awaits_cleanup)
            .map(|offset| self.next_cleanup + offset)
    }

    fn take_pending_value(&mut self) -> Option<Value> {
        self.drop_stale_index();
        let position = self.pending_record()?;
        if let Some(index) = &mut self.index {
            index.remove_record(&self.entries, position);
        }
        let value = core::mem::replace(&mut self.entries[position], FinalizationRecord::EMPTY).held_value;
        self.removed += 1;
        self.next_cleanup = position + 1;
        // The callback for the last value can throw, which ends the cleanup, so this can't wait for the next call.
        match self.pending_record() {
            Some(next) => self.next_cleanup = next,
            None => self.compact(),
        }
        Some(value)
    }

    fn remove_by_token(&mut self, token: Gc<CellHeader>) -> bool {
        const MIN_INDEXED_RECORD_COUNT: usize = 32;
        self.drop_stale_index();
        if self.entries.len() < MIN_INDEXED_RECORD_COUNT {
            let old_count = self.entries.len();
            self.entries.retain(|record| record.unregister_token != Some(token));
            self.next_cleanup = 0;
            return self.entries.len() != old_count;
        }
        let index = self.index.get_or_insert_with(|| {
            let mut index = Box::<TokenIndex>::default();
            for position in 0..self.entries.len() {
                index.insert(&self.entries, position);
            }
            index
        });
        let removed = index.remove(&mut self.entries, token);
        self.removed += removed;
        if self.removed * 2 >= self.entries.len() {
            self.compact();
        }
        removed != 0
    }
}

// SAFETY: Visits the held value of every record. The targets and the unregister tokens are held weakly, and cleared in
// remove_dead_cells() once they die, which also hands the slots of those that survived to a collection that moves cells.
unsafe impl Trace for FinalizationRecords {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for record in &self.entries {
            record.held_value.trace(visitor);
        }
    }
}

/// A target that nothing else leads to counts as collected, so that the loaded page cleans up after it.
impl SnapshotField for FinalizationRecords {
    fn wire() -> Wire {
        Wire::list(Wire::Record(vec![
            Field::new("[[WeakRefTarget]]", Wire::optional(Value::wire())),
            Field::new("[[HeldValue]]", Value::wire()),
            Field::new("[[UnregisterToken]]", Wire::optional(Value::wire())),
        ]))
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let is_removed = |record: &FinalizationRecord| record.held_value.is_empty();
        let records = || self.entries.iter().filter(|record| !is_removed(record));
        writer.write_unsigned(records().count() as u64);
        for record in records() {
            weak::write_held(record.target, writer);
            record.held_value.write(writer);
            weak::write_held(record.unregister_token, writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let mut records = Self::default();
        for _ in 0..loader.read_count()? {
            records.push(FinalizationRecord {
                target: weak::read_held(loader)?,
                held_value: Value::read(loader)?,
                unregister_token: weak::read_held(loader)?,
            });
        }
        Ok(records)
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "FinalizationRegistry", after = FinalizationRegistry::register_loaded)]
pub struct FinalizationRegistry {
    base: Object,
    #[snapshot("[[Realm]]")]
    realm: Gc<Realm>,
    #[snapshot("[[CleanupCallback]]")]
    cleanup_callback: Gc<JobCallback>,
    #[snapshot("[[Cells]]")]
    records: GcRefCell<FinalizationRecords>,
}

static FINALIZATION_REGISTRY_METHODS: ObjectMethods = ObjectMethods {
    initialize: FinalizationRegistry::initialize,
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(
    FinalizationRegistry,
    Object,
    extends: [Object],
    methods: FINALIZATION_REGISTRY_METHODS,
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for FinalizationRegistry {
    fn external_memory_size(&self) -> usize {
        self.records.borrow().external_memory_size()
    }
}

impl Finalize for FinalizationRegistry {
    fn finalize(&self) {
        drop(self.records.replace(FinalizationRecords::default()));
    }
}

impl FinalizationRegistry {
    fn register_loaded(&self, loader: &mut Loader<'_>) {
        let RealmLoader {
            vm,
            realm,
            registries_to_clean_up,
            ..
        } = RealmLoader::of(loader);
        FinalizationRegistry::initialize(self, vm, *realm);
        if self.has_empty_cells() {
            registries_to_clean_up.borrow_mut().push(Gc::from_ref(self));
        }
    }

    pub fn new(
        _: &DeferGc<'_>,
        vm: &Vm,
        realm: Gc<Realm>,
        cleanup_callback: Gc<JobCallback>,
        prototype: Gc<Object>,
    ) -> FinalizationRegistry {
        FinalizationRegistry {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            realm,
            cleanup_callback,
            records: GcRefCell::new(FinalizationRecords::default()),
        }
    }

    /// Registers the new FinalizationRegistry as a weak container.
    fn initialize(object: &Object, vm: &Vm, _: Gc<Realm>) {
        vm.register_weak_container(WeakContainer::new(
            object.as_gc(),
            FinalizationRegistry::remove_dead_cells,
        ));
    }

    pub fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    pub fn cleanup_callback(&self) -> Gc<JobCallback> {
        self.cleanup_callback
    }

    fn modify_records<R>(&self, vm: &Vm, modify: impl FnOnce(&mut FinalizationRecords) -> R) -> R {
        let mut records = self.records.borrow_mut(vm);
        let old_size = records.external_memory_size();
        let result = modify(&mut records);
        let new_size = records.external_memory_size();
        drop(records);
        vm.heap().account_external_memory_change(old_size, new_size);
        result
    }

    pub fn add_finalization_record(
        &self,
        vm: &Vm,
        target: Gc<CellHeader>,
        held_value: Value,
        unregister_token: Option<Gc<CellHeader>>,
    ) {
        assert!(!held_value.is_empty());
        self.modify_records(vm, |records| {
            records.push(FinalizationRecord {
                target: Some(target),
                held_value,
                unregister_token,
            });
        });
    }

    // Extracted from FinalizationRegistry.prototype.unregister ( unregisterToken )
    pub fn remove_by_token(&self, vm: &Vm, unregister_token: Gc<CellHeader>) -> bool {
        // 4. Let removed be false.
        // 5. For each Record { [[WeakRefTarget]], [[HeldValue]], [[UnregisterToken]] } cell of finalizationRegistry.[[Cells]], do
        //     a. If cell.[[UnregisterToken]] is not empty and SameValue(cell.[[UnregisterToken]], unregisterToken) is true, then
        //         i. Remove cell from finalizationRegistry.[[Cells]].
        //         ii. Set removed to true.
        // 6. Return removed.
        self.modify_records(vm, |records| records.remove_by_token(unregister_token))
    }

    pub fn has_empty_cells(&self) -> bool {
        self.records.borrow().pending_record().is_some()
    }

    fn remove_dead_cells(object: &Object, sweep: &Sweep<'_>) {
        let finalization_registry = object
            .as_gc()
            .downcast::<FinalizationRegistry>()
            .expect("the weak container is a FinalizationRegistry");
        let mut any_cells_were_removed = false;
        let moves_cells = sweep.moves_cells();
        let mut any_tokens_were_removed = false;
        // Clears the slot if its cell died, and returns whether it did.
        let clear_if_dead = |slot: &mut Option<Gc<CellHeader>>| {
            let Some(cell) = slot else {
                return false;
            };
            if sweep.is_dead(*cell) {
                *slot = None;
                return true;
            }
            if moves_cells {
                // SAFETY: Only the registry's own methods change its records, and none runs until the collection is
                //         over.
                unsafe { sweep.record_slot(cell) };
            }
            false
        };
        let mut records = finalization_registry.records.borrow_mut_in_sweep(sweep);
        for record in &mut records.entries {
            any_cells_were_removed |= clear_if_dead(&mut record.target);
            any_tokens_were_removed |= clear_if_dead(&mut record.unregister_token);
        }
        records.index_is_stale |= any_tokens_were_removed;
        drop(records);
        if any_cells_were_removed {
            // A collection during a callback can clear a target the walk already passed.
            finalization_registry.records.borrow_mut_in_sweep(sweep).next_cleanup = 0;
            // NOTE: The VM keeps the FinalizationRegistry alive even if a subsequent GC is triggered before the
            //       callback has a chance to run.
            sweep.enqueue_finalization_registry_cleanup_job(finalization_registry);
        }
    }

    // 9.13 CleanupFinalizationRegistry ( finalizationRegistry ), https://tc39.es/ecma262/#sec-cleanup-finalization-registry
    pub fn cleanup(&self, vm: &Vm, callback: Option<Gc<JobCallback>>) -> ThrowCompletionOr<()> {
        // 1. Assert: finalizationRegistry has [[Cells]] and [[CleanupCallback]] internal slots.
        // Note: Ensured by type.

        // 2. Let callback be finalizationRegistry.[[CleanupCallback]].
        let cleanup_callback = callback.unwrap_or(self.cleanup_callback);

        // 3. While finalizationRegistry.[[Cells]] contains a Record cell such that cell.[[WeakRefTarget]] is empty, an implementation may perform the following steps:
        // a. Choose any such cell.
        // b. Remove cell from finalizationRegistry.[[Cells]].
        while let Some(held_value) = self.modify_records(vm, FinalizationRecords::take_pending_value) {
            // c. Perform ? HostCallJobCallback(callback, undefined, « cell.[[HeldValue]] »).
            vm.host_call_job_callback()(vm, cleanup_callback, Value::UNDEFINED, &[held_value])?;
        }

        // 4. Return unused.
        Ok(())
    }
}
