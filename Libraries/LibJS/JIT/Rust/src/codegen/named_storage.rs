/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Growing the named property storage of objects in JIT code, for property
//! additions the storage has no room for, like
//! `Object::ensure_named_storage_capacity()`: a storage cell of the size
//! class for `Shape::capacity_for_storage_growth()`, allocated per the
//! allocation contract (see `ArrayAllocationInfo`), with the old values
//! copied over and the rest `undefined`. Storage cells never start a
//! collection, so nothing can collect between the allocation and the store of
//! the new shape.
//!
//! Every addition that may need it calls one stub that all code shares, which
//! keeps every register but the scratch register, in which it gets the address
//! of its two inputs and returns the new storage pointer or null on failure.
//! The addition takes its slow path, on capacities beyond the largest storage
//! cell and on empty free lists.

use super::Codegen;
use super::RegisterList;
use super::call_stub::generate_stub;
use super::probes::CacheRegisters;
use super::slow_path_calls::slow_path_saved_registers;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::NewCell;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::ir::NodeId;
use crate::ir::value;
use crate::snapshot::RuntimeInfo;
use crate::snapshot::Snapshot;
use ak::Column;

/// The registers the stub works with, which it saves in its locals after its two inputs.
const WORK_REGISTER_COUNT: usize = 5;

/// The words the stub's inputs take: the object and its new shape.
const INPUT_COUNT: usize = 2;

/// Generates the stub that grows named property storage, or nothing if JIT code cannot do that.
pub fn generate_storage_growth_stub<M: PortableMacroAssembler>(
    runtime: &RuntimeInfo,
    snapshot: &Snapshot,
) -> Result<Option<Column<u8>>, CompileFailure> {
    let Some(registers) = growth_registers::<M>().filter(|_| can_grow_named_storage(runtime, snapshot)) else {
        return Ok(None);
    };
    // NB: The size of the locals keeps the stack aligned.
    let locals_size = (8 * (INPUT_COUNT + WORK_REGISTER_COUNT) as u32).next_multiple_of(16);
    generate_stub::<M>(runtime, snapshot, locals_size, |codegen| {
        codegen.emit_storage_growth_stub(&registers);
        Ok(())
    })
    .map(Some)
}

fn growth_registers<M: PortableMacroAssembler>() -> Option<RegisterList<Gpr>> {
    let registers = slow_path_saved_registers::<M>().iter().collect::<RegisterList<_>>();
    (registers.len() >= WORK_REGISTER_COUNT).then_some(registers)
}

/// Whether JIT code can grow named property storage itself.
fn can_grow_named_storage(runtime: &RuntimeInfo, snapshot: &Snapshot) -> bool {
    let info = &runtime.array_allocation;
    info.allocator != 0
        && !info.storage_size_classes.is_empty()
        && info.storage_values_offset as usize == 8 * info.storage_template.len()
        && info.storage_capacity_offset + 4 <= info.storage_values_offset
        && i64::from(runtime.layout.named_properties_capacity)
            == i64::from(info.storage_capacity_offset) - i64::from(info.storage_values_offset)
        && snapshot[info.storage_size_classes]
            .iter()
            .all(|size_class| size_class.cell_size == info.storage_values_offset + 8 * size_class.capacity)
}

/// The out of line part of a property addition that grows the storage.
pub(super) struct DeferredStorageGrowth {
    node: NodeId,
    entry: Label,
    /// Where the addition continues once the storage has room.
    resume: Label,
    miss: Label,
    object: Gpr,
    storage: Gpr,
    shape: Gpr,
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The label that grows the named property storage of the object in
    /// `registers.object` to fit `registers.shape` and continues at `resume`
    /// with the new storage pointer in `storage`, or goes to `miss`. Or
    /// `miss` itself if JIT code cannot grow storage.
    pub(super) fn storage_growth(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        storage: Gpr,
        resume: Label,
        miss: Label,
    ) -> Label {
        if self.runtime.storage_growth_stub == 0 {
            return miss;
        }
        let entry = self.masm.new_label();
        self.deferred_storage_growths.push(DeferredStorageGrowth {
            node,
            entry,
            resume,
            miss,
            object: registers.object,
            storage,
            shape: registers.shape,
        });
        entry
    }

    pub(super) fn emit_deferred_storage_growths(&mut self) {
        for growth in self.deferred_storage_growths.take() {
            self.annotate(super::CodeAnnotation::Deferred(growth.node));
            self.masm.bind(growth.entry);
            let scratch = self.pinned.scratch;
            let (object_input, shape_input) = (self.save_address(0), self.save_address(1));
            self.masm.store64(&object_input, growth.object);
            self.masm.store64(&shape_input, growth.shape);
            self.masm.load_effective_address(scratch, &object_input);
            self.masm.call_absolute(self.runtime.storage_growth_stub);
            self.masm.branch64_imm(Condition::Equal, scratch, 0, growth.miss);
            self.masm.move64(growth.storage, scratch);
            self.masm.jump(growth.resume);
        }
    }

    fn emit_storage_growth_stub(&mut self, registers: &[Gpr]) {
        let info = self.runtime.array_allocation;
        let objects = self.runtime.object_allocation;
        let offsets = self.runtime.offsets;
        let scratch = self.pinned.scratch;
        let at = |base: Gpr, offset: u32| Address::new(base, offset as i32);
        let work = &registers[..WORK_REGISTER_COUNT];
        let (object, storage, old_capacity, capacity, cell) = (work[0], work[1], work[2], work[3], work[4]);
        let local = |codegen: &Self, index: usize| codegen.stub_local(8 * index as u32);

        let frame = self.frame;
        self.masm.emit_prologue(&frame);
        for (index, register) in work.iter().enumerate() {
            let address = local(self, INPUT_COUNT + index);
            self.masm.store64(&address, *register);
        }
        // NB: The code never needs the shape and the storage at once.
        let shape = storage;
        self.masm.load64(object, &at(scratch, 0));
        self.masm.load64(shape, &at(scratch, 8));
        let (object_input, shape_input) = (local(self, 0), local(self, 1));
        self.masm.store64(&object_input, object);
        self.masm.store64(&shape_input, shape);
        let fail = self.masm.new_label();
        let done = self.masm.new_label();

        // The capacity of the old storage, inline or a storage cell.
        let heap_storage = self.masm.new_label();
        let have_capacity = self.masm.new_label();
        self.masm.load64(storage, &at(object, offsets.object_named_properties));
        // NB: Inline storage starts at one of two offsets, within the object. Heap storage is outside of it.
        self.masm.sub64(scratch, storage, object);
        self.masm.branch64_imm(
            Condition::Above,
            scratch,
            i64::from(objects.inline_storage_offset),
            heap_storage,
        );
        self.masm
            .load8(old_capacity, &at(object, objects.inline_capacity_offset));
        self.masm.jump(have_capacity);
        self.masm.bind(heap_storage);
        let capacity_offset = self.runtime.layout.named_properties_capacity;
        self.masm.load32(old_capacity, &Address::new(storage, capacity_offset));
        self.masm.bind(have_capacity);

        // The size class for half again the old capacity, or for the new property count if that is more, with room for
        // more properties if objects of the new shape are known to get more. Runtime code notes that in the shape.
        let layout = self.runtime.layout;
        self.masm.load64(shape, &shape_input);
        self.masm
            .load32(capacity, &Address::new(shape, layout.shape_property_count as i32));
        let have_needed_capacity = self.masm.new_label();
        self.masm
            .load8(scratch, &Address::new(shape, layout.shape_flags as i32));
        self.masm.branch_test32(
            Condition::Zero,
            scratch,
            layout.shape_flag_objects_outgrow_storage.into(),
            have_needed_capacity,
        );
        self.masm
            .add32_imm(capacity, capacity, layout.room_for_more_properties.into());
        self.masm.bind(have_needed_capacity);
        self.masm.shr32_imm(scratch, old_capacity, 1);
        self.masm.add32(scratch, scratch, old_capacity);
        let at_least_needed = self.masm.new_label();
        self.masm
            .branch32(Condition::AboveOrEqual, capacity, scratch, at_least_needed);
        self.masm.move32(capacity, scratch);
        self.masm.bind(at_least_needed);
        let found = self.masm.new_label();
        let snapshot = self.snapshot;
        for size_class in &snapshot[info.storage_size_classes] {
            let next = self.masm.new_label();
            self.masm
                .branch32_imm(Condition::Above, capacity, size_class.capacity as i32, next);
            self.masm.move_imm32(capacity, size_class.capacity);
            self.masm.move_imm64(scratch, size_class.allocator);
            self.masm.jump(found);
            self.masm.bind(next);
        }
        self.masm.jump(fail);
        self.masm.bind(found);

        // The cell, off the size class's local free list.
        let mut new_cell = self.emit_pop_free_list_of(scratch, cell, storage, fail);
        // NB: Storage cells count towards the next collection without checking for it, since storage never collects.
        self.masm.move32(object, capacity);
        self.masm.shl64_imm(object, object, 3);
        self.masm
            .add64_imm(object, object, i64::from(info.storage_values_offset));
        self.masm.move_imm64(scratch, objects.heap);
        let counter = StoreAddress::outside_heap(at(scratch, objects.heap_allocated_bytes_offset));
        self.masm.load64(storage, &counter);
        self.masm.add64(storage, storage, object);
        self.masm.store64(&counter, storage);

        // The header, then the values: undefined beyond the old ones.
        for (index, word) in snapshot[info.storage_template].iter().enumerate() {
            self.masm.store_imm64(&new_cell.at(8 * index as i32), *word);
        }
        self.masm
            .store32(&new_cell.at(info.storage_capacity_offset as i32), capacity);
        let values = scratch;
        self.masm
            .load_effective_address(values, &at(cell, info.storage_values_offset));
        let value_at = |cell: NewCell, index: Gpr| cell.through(values).at_index(index, Scale::Eight, 0);
        // NB: The storage grows because the new shape has more properties than it has room for, so there is at least one
        //     new value.
        let undefined = storage;
        self.masm.move_imm64(undefined, value::UNDEFINED);
        let fill = self.masm.new_label();
        self.masm.bind_with_new_cell(fill, &mut new_cell);
        self.masm.sub32_imm(capacity, capacity, 1);
        self.masm.store64(&value_at(new_cell, capacity), undefined);
        self.masm.branch32(Condition::Above, capacity, old_capacity, fill);
        self.masm.load64(object, &object_input);
        self.masm.load64(storage, &at(object, offsets.object_named_properties));
        let copy = self.masm.new_label();
        let copied = self.masm.new_label();
        let copied_value = capacity;
        self.masm.branch_test32(Condition::Zero, old_capacity, u32::MAX, copied);
        self.masm.bind_with_new_cell(copy, &mut new_cell);
        self.masm.sub32_imm(old_capacity, old_capacity, 1);
        self.masm
            .load64(copied_value, &Address::indexed(storage, old_capacity, Scale::Eight, 0));
        self.masm.store64(&value_at(new_cell, old_capacity), copied_value);
        self.masm
            .branch_test32(Condition::NonZero, old_capacity, u32::MAX, copy);
        self.masm.bind(copied);
        // NB: The inline storage of a plain object overlaps the indexed elements word, which is free again now.
        let no_overlap = self.masm.new_label();
        let plain_inline_storage = capacity;
        self.masm
            .load_effective_address(plain_inline_storage, &at(object, objects.plain_inline_storage_offset));
        self.masm
            .branch64(Condition::NotEqual, storage, plain_inline_storage, no_overlap);
        self.store_null_pointer_in_cell(&at(object, self.runtime.layout.object_indexed_elements));
        self.masm.bind(no_overlap);
        // NB: The write barrier clobbers the scratch register.
        self.masm.move64(storage, values);
        let field = at(object, offsets.object_named_properties);
        self.store_pointer_in_cell(&field, storage);
        self.masm.move64(scratch, storage);
        self.masm.jump(done);

        self.masm.bind(fail);
        self.masm.move_imm32(scratch, 0);
        self.masm.bind(done);
        for (index, register) in work.iter().enumerate() {
            let address = local(self, INPUT_COUNT + index);
            self.masm.load64(*register, &address);
        }
        self.masm.emit_epilogue(&frame);
        self.masm.ret();
    }
}
