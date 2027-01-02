/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Allocation in JIT code, per the allocation contract (see
//! `ObjectAllocationInfo`). Take one of the size class's local free cells
//! inline and call the runtime when there is none or the heap wants to
//! collect garbage.

use ak::ZoneVec;

use super::Codegen;
use super::InputValue;
use super::call::ConstantField;
use super::call::Field;
use super::call::NewMemory;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::NewCell;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::ir::BlockId;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::relocation::CompressedCell;
use crate::snapshot::CellId;
use crate::snapshot::CellSlot;
use crate::snapshot::CellSlotHolds;
use crate::snapshot::List;
use crate::snapshot::SampleSlot;

/// The runtime call that allocates what an allocation node allocates.
#[derive(Clone, Copy)]
pub(super) enum AllocationCall {
    /// `ObjectAllocationInfo::slow_path` with the shape and the properties
    /// to make room for.
    Object(CellId, u32),
    /// `ArrayAllocationInfo::slow_path` with the element count.
    Array(u32, Option<CellId>),
    /// `FunctionAllocationInfo::slow_path` with the sample slot and
    /// the environments in the node's inputs.
    Function(SampleSlot),
    /// `RuntimeInfo::create_lexical_environment` with the parent in the
    /// node's input and the environment layout index.
    Environment(u32),
    /// `RuntimeInfo::create_function_environment` with the parent and the
    /// `this` value in the node's inputs, and the environment layout index.
    FunctionEnvironment(u32),
    /// `RopeAllocationInfo::slow_path` with the strings in the node's
    /// inputs.
    Rope,
}

/// The out of line part of an allocation: the runtime call.
pub(super) struct DeferredAllocation<'a> {
    node: NodeId,
    call: AllocationCall,
    entry: Label,
    resume: Label,
    /// Constants the allocation stores for initialization nodes, which emit
    /// nothing then, as (byte offset, value). Offsets are relative to the
    /// object for named properties and to the first element for arrays.
    constant_fields: &'a [(u32, u64)],
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// `dst` = the value with tag `tag` of the cell pointer `src`, which is
    /// `src` with what the two differ in flipped: cells are in the heap
    /// region, which is aligned to its size, so a cell pointer is the
    /// region's base or its offset, and the value is the tag or the offset.
    /// NB: Flipping a value would keep any bits between its offset and its
    ///     tag, which a forged value may have set, so values are only ever
    ///     decoded with `emit_unbox_cell()`, which masks them.
    pub(super) fn box_cell_with_tag(&mut self, dst: Gpr, src: Gpr, tag: u16) {
        let difference = (u64::from(tag) << value::TAG_SHIFT) | self.runtime.heap_region_base;
        self.masm.xor64_imm_of_u48(dst, src, difference);
    }

    /// `dst = the object value of the cell pointer in dst`.
    pub(super) fn box_object(&mut self, dst: Gpr) {
        self.box_cell_with_tag(dst, dst, value::OBJECT_TAG);
    }

    /// `dst = the cell value of the cell pointer src`, for cells that are no
    /// objects, like environments.
    pub(super) fn box_cell(&mut self, dst: Gpr, src: Gpr) {
        self.masm.replace_high_bits64(
            dst,
            src,
            self.runtime.heap_region_offset_mask,
            self.runtime.shifted_is_cell_pattern,
        );
    }

    /// The entry and resume labels of the out-of-line call that allocates
    /// for `node` where its inline allocation cannot (see
    /// `emit_deferred_allocations()`).
    pub(super) fn defer_allocation(&mut self, node: NodeId, call: AllocationCall) -> (Label, Label) {
        let entry = self.masm.new_label();
        let resume = self.masm.new_label();
        self.deferred_allocations.push(DeferredAllocation {
            node,
            call,
            entry,
            resume,
            constant_fields: &[],
        });
        (entry, resume)
    }

    pub(super) fn emit_allocate_object(
        &mut self,
        node: NodeId,
        shape: CellId,
        reserve: u32,
    ) -> Result<(), CompileFailure> {
        let info = &self.runtime.object_allocation;
        let (entry, resume) = self.defer_allocation(node, AllocationCall::Object(shape, reserve));
        // NB: The fallback to the runtime call takes no temps, but the lowering declares them for the fast path.
        let (heap, next) = (self.temp(node, 0), self.temp(node, 1));
        // NB: The cell's fields up to the inline storage come from the
        //     template, patched with the shape and the inline capacity.
        let template_bytes = 8 * info.template.len() as u64;
        let fields_fit = u64::from(info.plain_inline_storage_offset) <= template_bytes
            && info.plain_inline_storage_offset.is_multiple_of(8)
            && info.named_properties_offset.is_multiple_of(8)
            && info.shape_offset + 4 <= info.plain_inline_storage_offset
            && info.inline_capacity_offset < info.plain_inline_storage_offset;
        let size_class = info
            .size_class_for(self.snapshot, reserve)
            .copied()
            .filter(|_| fields_fit);
        let Some(size_class) = size_class else {
            self.masm.jump(entry);
            self.masm.bind(resume);
            return Ok(());
        };

        let cell = self.output(node);
        let info = self.runtime.object_allocation;
        let at = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        self.emit_check_heap_threshold(size_class.cell_size, cell, heap, entry);
        let new_cell = self.emit_pop_free_list(size_class.allocator, cell, next, entry);
        self.emit_count_allocation(size_class.cell_size, heap, true);

        // The template, with the shape, the inline capacity and every inline
        // value undefined. The pointer to the inline storage is stored last.
        let inline_capacity = u8::try_from(size_class.inline_capacity).map_err(|_| CompileFailure::CodeGeneration)?;
        let mut fields = self.spare_fields.take();
        fields.clear();
        let words = info.plain_inline_storage_offset as usize / 8;
        fields.extend(
            (0u32..)
                .zip(&self.snapshot[info.template][..words])
                .map(|(index, word)| (8 * index, 8, Field::Bits(*word))),
        );
        set_field_bytes(&mut fields, info.inline_capacity_offset as usize, &[inline_capacity]);
        fields.retain(|(offset, _, _)| *offset != info.named_properties_offset);
        hold_image_slots(&mut fields, &self.snapshot[info.template_slots])?;
        set_compressed_cell(&mut fields, info.shape_offset, shape.compressed())?;
        // NB: Of several initializations of a property, the last one wins.
        //     If it is a constant, the allocation stores it, and none of
        //     them runs; otherwise they all run.
        let rest = nodes_after(self.graph, self.block, node);
        let initialized = initializations_without_gc(self.graph, rest, node);
        self.inline_initializations
            .extend(initialized.clone().map(|(_, initialization, _)| initialization));
        // NB: The values of the stores that directly follow the allocation were
        //     live while it ran, or are the object itself. If the allocation
        //     collected, and the object is old already, so are these values.
        //     Any other node could be a value that is still young.
        self.fresh_initializations.extend(
            rest.iter()
                .filter(|&&id| self.graph.node(id).op != Op::CellAddress)
                .zip(initialized.clone())
                .map_while(|(&id, (_, initialization, _))| (id == initialization).then_some(id)),
        );
        let last_initialization = |index: u32| initialized.clone().rev().find(|(offset, _, _)| *offset == index);
        for index in 0..size_class.inline_capacity {
            let value = match last_initialization(index) {
                // NB: Stored right after allocating, before anything could
                //     look at the object.
                Some((_, _, None)) => continue,
                Some((_, _, Some(bits))) => bits,
                None => value::UNDEFINED,
            };
            fields.push((info.plain_inline_storage_offset + 8 * index, 8, Field::Value(value)));
        }
        let is_absorbed = |offset: u32| matches!(last_initialization(offset), Some((_, _, Some(_))));
        self.absorbed_initializations.extend(
            initialized
                .clone()
                .filter(|(offset, _, _)| is_absorbed(*offset))
                .map(|(_, initialization, _)| initialization),
        );
        let constant_fields =
            self.work
                .alloc_slice_from_iter(initialized.clone().filter_map(|(offset, initialization, _)| {
                    let (_, last, bits) = last_initialization(offset)?;
                    (last == initialization).then_some((info.plain_inline_storage_offset + 8 * offset, bits?))
                }));
        self.deferred_allocations
            .last_mut()
            .expect("the allocation's slow path was deferred")
            .constant_fields = constant_fields;
        self.emit_constant_fields(NewMemory::Cell(new_cell), next, &mut fields)?;
        self.spare_fields = fields;
        self.masm
            .load_effective_address(next, &at(cell, info.plain_inline_storage_offset));
        self.masm
            .store64(&new_cell.at(info.named_properties_offset as i32), next);
        self.box_object(cell);
        self.masm.bind(resume);
        Ok(())
    }

    /// Calls the runtime for every allocation node that did not allocate
    /// inline, saving the registers the call clobbers.
    pub(super) fn emit_deferred_allocations(&mut self) {
        for allocation in self.deferred_allocations.take() {
            self.annotate(super::CodeAnnotation::Deferred(allocation.node));
            let output = self.output(allocation.node);
            self.masm.bind(allocation.entry);
            let saved = self.registers_live_across_call(allocation.node);
            self.emit_save_across_call(allocation.node, &saved);
            let arguments = M::ARGUMENT_GPRS;
            match allocation.call {
                AllocationCall::Object(shape, reserve) => {
                    self.masm.move64(arguments[0], self.pinned.vm);
                    self.move_cell(arguments[1], shape);
                    self.masm.move_imm32(arguments[2], reserve);
                    self.masm.call_absolute(self.runtime.object_allocation.slow_path);
                }
                AllocationCall::Array(count, shared) => {
                    self.masm.move64(arguments[0], self.pinned.vm);
                    self.masm
                        .move_imm32(arguments[1], if shared.is_some() { 0 } else { count });
                    self.masm.call_absolute(self.runtime.array_allocation.slow_path);
                    if let Some(storage) = shared {
                        // The embedded cell was live across the allocation.
                        let array = self.masm.new_cell(M::RETURN_GPRS[0]);
                        let layout = self.runtime.layout;
                        self.masm.store_imm8(
                            &array.at(layout.object_indexed_storage_kind as i32),
                            layout.indexed_storage_kind_shared,
                        );
                        self.masm
                            .store_imm32(&array.at(layout.object_indexed_array_like_size as i32), count);
                        self.set_shared_elements(array, arguments[1], storage);
                    }
                }
                AllocationCall::Function(sample_slot) => {
                    // NB: The inputs may be in any argument register but
                    //     the first two.
                    let scratch = self.pinned.scratch;
                    self.masm.move64(scratch, self.input(allocation.node, 1));
                    self.masm.move64(arguments[2], self.input(allocation.node, 0));
                    self.masm.move64(arguments[3], scratch);
                    self.masm.move64(arguments[0], self.pinned.vm);
                    // NB: The slot is not a cell, and stays where it is.
                    self.masm.move_imm64(arguments[1], sample_slot.0);
                    self.masm.call_absolute(self.runtime.function_allocation.slow_path);
                }
                AllocationCall::Environment(layout) => {
                    let parent = self.input(allocation.node, 0);
                    let scratch = self.pinned.scratch;
                    self.emit_unbox_cell(scratch, parent);
                    self.masm.move64(arguments[1], scratch);
                    self.masm.move64(arguments[0], self.pinned.vm);
                    // NB: The executable is the running frame's, as the code does not embed it, and collections
                    //     move it.
                    let running = self.frame_field(self.runtime.offsets.execution_context_executable);
                    self.masm.load64(arguments[2], &running);
                    self.masm.move_imm32(arguments[3], layout);
                    self.masm.call_absolute(self.runtime.create_lexical_environment);
                }
                AllocationCall::FunctionEnvironment(layout) => {
                    // NB: The parent is read before the argument registers are written, as it may be in one of them.
                    let scratch = self.pinned.scratch;
                    self.emit_unbox_cell(scratch, self.input(allocation.node, 0));
                    match self.input_value(allocation.node, 1) {
                        InputValue::Register(this_value) => self.masm.move64(arguments[2], this_value),
                        InputValue::Constant(this_value) => self.move_value(arguments[2], this_value),
                    }
                    self.masm.move64(arguments[1], scratch);
                    self.masm.move64(arguments[0], self.pinned.vm);
                    self.masm.move_imm32(arguments[3], layout);
                    self.masm.call_absolute(self.runtime.create_function_environment);
                }
                AllocationCall::Rope => {
                    // NB: Each input is read before the argument register
                    //     that may hold it is written.
                    let scratch = self.pinned.scratch;
                    self.emit_unbox_cell(scratch, self.input(allocation.node, 1));
                    self.emit_unbox_cell(arguments[1], self.input(allocation.node, 0));
                    self.masm.move64(arguments[2], scratch);
                    self.masm.move64(arguments[0], self.pinned.vm);
                    self.masm.call_absolute(self.runtime.rope_allocation.slow_path);
                }
            }
            // NB: These constants were live before the allocation. If it collected, they are old too.
            //     No collection can intervene before the stores.
            let mut base = M::RETURN_GPRS[0];
            if matches!(allocation.call, AllocationCall::Array(_, None)) && !allocation.constant_fields.is_empty() {
                let storage = Address::new(base, self.runtime.layout.object_indexed_elements as i32);
                base = arguments[1];
                self.masm.load64(base, &storage);
            }
            let new_cell = self.masm.new_cell(base);
            for (offset, bits) in allocation.constant_fields {
                self.store_value(&new_cell.at(*offset as i32), *bits);
            }
            self.masm.move64(output, M::RETURN_GPRS[0]);
            match allocation.call {
                AllocationCall::Environment(..) | AllocationCall::FunctionEnvironment(..) => {
                    self.box_cell(output, output);
                }
                AllocationCall::Rope => self.box_cell_with_tag(output, output, value::STRING_TAG),
                _ => self.box_object(output),
            }
            self.emit_restore_after_call(allocation.node, &saved);
            self.masm.jump(allocation.resume);
        }
    }

    /// Stores into a named property of an object being initialized, which
    /// is a plain data property (see `Op::InitializeNamed`).
    pub(super) fn emit_initialize_named(&mut self, node: NodeId, offset: u32) -> Result<(), CompileFailure> {
        let storage = self.temp(node, 0);
        // NB: The allocation stored constants already.
        if self.absorbed_initializations.contains(&node) {
            return Ok(());
        }
        let object = self.cell_address_of(node, storage, 2);
        // NB: Objects allocated in a size class keep their properties inline, until their first indexed property. A
        //     computed key of the literal can give them one, but only further down than right after the allocation.
        let inline_storage = self.inline_initializations.contains(&node);
        let slot = if inline_storage {
            let offset = u64::from(self.runtime.object_allocation.plain_inline_storage_offset) + 8 * u64::from(offset);
            let offset = super::checked_i32(offset)?;
            if self.fresh_initializations.contains(&node) {
                self.store_input_in_new_cell(object, offset, node, 1);
                return Ok(());
            }
            Address::new(object, offset)
        } else {
            let storage_field = Address::new(object, self.runtime.offsets.object_named_properties as i32);
            self.masm.load64(storage, &storage_field);
            self.named_property_address(storage, offset)?
        };
        self.store_input_in_cell(&slot, node, 1);
        Ok(())
    }

    /// Branches to `slow` if taking a cell of `cell_size` bytes would take
    /// the heap past its threshold for the next collection, which the slow
    /// path starts. Clobbers `temp` and `heap`.
    pub(super) fn emit_check_heap_threshold(&mut self, cell_size: u32, temp: Gpr, heap: Gpr, slow: Label) {
        let info = &self.runtime.object_allocation;
        let (heap_address, allocated, threshold) = (
            info.heap,
            info.heap_allocated_bytes_offset as i32,
            info.heap_threshold_offset as i32,
        );
        self.masm.move_imm64(heap, heap_address);
        self.masm.load64(temp, &Address::new(heap, threshold));
        self.masm.sub64_imm(temp, temp, i64::from(cell_size));
        // NB: Both counts are far below 2^63.
        self.masm
            .branch64_memory(Condition::GreaterThan, &Address::new(heap, allocated), temp, slow);
    }

    /// Counts cells of `bytes` bytes taken from local free lists towards the
    /// next collection. `heap` holds the heap if
    /// `emit_check_heap_threshold()` left it there, and is clobbered
    /// otherwise.
    pub(super) fn emit_count_allocation(&mut self, bytes: u32, heap: Gpr, heap_loaded: bool) {
        let info = &self.runtime.object_allocation;
        let (heap_address, allocated) = (info.heap, info.heap_allocated_bytes_offset as i32);
        let bytes = i32::try_from(bytes).expect("cells are smaller than 2 GiB");
        if !heap_loaded {
            self.masm.move_imm64(heap, heap_address);
        }
        self.masm
            .add64_to_memory_imm(&StoreAddress::outside_heap(Address::new(heap, allocated)), bytes);
    }

    /// Allocate a cell, branching to the slow path if a collection or a refill is due.
    pub(super) fn emit_allocate_cell(
        &mut self,
        allocator: u64,
        cell_size: u32,
        [cell, temp]: [Gpr; 2],
        slow: Label,
    ) -> NewCell {
        self.emit_check_heap_threshold(cell_size, cell, temp, slow);
        let new_cell = self.emit_pop_free_list(allocator, cell, temp, slow);
        self.emit_count_allocation(cell_size, temp, false);
        new_cell
    }

    /// Initialize a cell from a template, leaving the fields in `stored` for the caller.
    pub(super) fn emit_template_fields(
        &mut self,
        cell: NewCell,
        temp: Gpr,
        words: List<u64>,
        slots: List<CellSlot>,
        stored: &[(u32, u32)],
    ) -> Result<(), CompileFailure> {
        let mut fields = self.spare_fields.take();
        template_fields(&self.snapshot[words], &self.snapshot[slots], stored, &mut fields)?;
        self.emit_constant_fields(NewMemory::Cell(cell), temp, &mut fields)?;
        self.spare_fields = fields;
        Ok(())
    }

    /// Takes a local free cell of `allocator` into `cell`, or branches to
    /// `slow` if there is none. Clobbers `temp` and the scratch register.
    pub(super) fn emit_pop_free_list(&mut self, allocator: u64, cell: Gpr, temp: Gpr, slow: Label) -> NewCell {
        let scratch = self.pinned.scratch;
        self.masm.move_imm64(scratch, allocator);
        self.emit_pop_free_list_of(scratch, cell, temp, slow)
    }

    /// Takes a local free cell of the allocator in `allocator` into `cell`,
    /// or branches to `slow` if there is none. Clobbers `temp`.
    pub(super) fn emit_pop_free_list_of(&mut self, allocator: Gpr, cell: Gpr, temp: Gpr, slow: Label) -> NewCell {
        let done = self.emit_pop_free_list_up_to_label(allocator, cell, temp, slow);
        self.masm.bind(done);
        self.masm.new_cell(cell)
    }

    /// Like `emit_pop_free_list()`, while `other` is a new cell too, which it stays.
    fn emit_pop_free_list_with_new_cell(
        &mut self,
        allocator: u64,
        [cell, temp]: [Gpr; 2],
        slow: Label,
        other: &mut NewCell,
    ) -> NewCell {
        let scratch = self.pinned.scratch;
        self.masm.move_imm64(scratch, allocator);
        let done = self.emit_pop_free_list_up_to_label(scratch, cell, temp, slow);
        self.masm.bind_with_new_cell(done, other);
        self.masm.new_cell(cell)
    }

    /// `emit_pop_free_list_of()` up to the label that the code ends with.
    fn emit_pop_free_list_up_to_label(&mut self, allocator: Gpr, cell: Gpr, temp: Gpr, slow: Label) -> Label {
        let info = &self.runtime.object_allocation;
        let cursor = StoreAddress::outside_heap(Address::new(allocator, info.local_cursor_offset as i32));
        let end = Address::new(allocator, info.local_end_offset as i32);
        let stride = Address::new(allocator, info.local_stride_offset as i32);
        let done = self.masm.new_label();
        self.masm.load64(cell, &cursor);
        self.masm.branch64_memory(Condition::BelowOrEqual, &end, cell, slow);
        self.masm.load64(temp, &stride);
        self.masm.store_sum64(&cursor, cell, temp);
        // A word stride steps through addresses instead of cells.
        self.masm.branch64_imm(Condition::NotEqual, temp, 8, done);
        self.masm.load64(cell, &Address::new(cell, 0));
        done
    }

    /// Branches to `slow` unless the allocator in `allocator` has a local
    /// free cell. Clobbers `temp`.
    fn emit_branch_if_no_local_free_cell(&mut self, allocator: Gpr, temp: Gpr, slow: Label) {
        let info = &self.runtime.object_allocation;
        let cursor = Address::new(allocator, info.local_cursor_offset as i32);
        let end = Address::new(allocator, info.local_end_offset as i32);
        self.masm.load64(temp, &cursor);
        self.masm.branch64_memory(Condition::BelowOrEqual, &end, temp, slow);
    }

    /// Store the interior pointer computed from the relocatable cell
    /// address. A moving collection can update the embedded address.
    fn set_shared_elements(&mut self, array: NewCell, temp: Gpr, storage: CellId) {
        self.move_cell(temp, storage);
        self.masm.load_effective_address(
            temp,
            &Address::new(temp, self.runtime.array_allocation.storage_values_offset as i32),
        );
        self.masm
            .store64(&array.at(self.runtime.layout.object_indexed_elements as i32), temp);
    }

    /// The array of `count` packed elements, all undefined (see
    /// `ArrayAllocationInfo`).
    pub(super) fn emit_allocate_array(
        &mut self,
        node: NodeId,
        count: u32,
        shared: Option<CellId>,
    ) -> Result<(), CompileFailure> {
        // Larger arrays are rare, and filling their storage takes longer
        // than the runtime call.
        const MAX_INLINE_ELEMENTS: u32 = 64;
        let info = self.runtime.array_allocation;
        let (entry, resume) = self.defer_allocation(node, AllocationCall::Array(count, shared));
        // NB: The fallback to the runtime call takes no temps, but the lowering declares them for the fast path.
        let (storage, temp) = (self.temp(node, 0), self.temp(node, 1));
        let storage_size_class = self.snapshot[info.storage_size_classes]
            .iter()
            .find(|size_class| size_class.capacity >= count)
            .copied();
        let objects = self.runtime.object_allocation;
        let layout = self.runtime.layout;
        let template_bytes = 8 * info.template.len() as u64;
        let array_fields = [
            objects.named_properties_offset,
            layout.object_indexed_elements,
            layout.object_indexed_storage_kind,
            layout.object_indexed_array_like_size,
        ];
        let fits = info.allocator != 0
            && (shared.is_some() || (count <= MAX_INLINE_ELEMENTS && (count == 0 || storage_size_class.is_some())))
            && template_bytes <= u64::from(info.cell_size)
            && array_fields
                .iter()
                .all(|offset| u64::from(*offset) + 8 <= template_bytes)
            && objects.named_properties_offset.is_multiple_of(8)
            && layout.object_indexed_elements.is_multiple_of(8)
            && info.storage_values_offset as usize == 8 * info.storage_template.len()
            && info.storage_capacity_offset + 4 <= info.storage_values_offset;
        if !fits {
            self.masm.jump(entry);
            self.masm.bind(resume);
            return Ok(());
        }

        let array = self.output(node);
        let scratch = self.pinned.scratch;
        let at = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        // NB: Both allocators must have a free cell before either gives one.
        let storage_size_class = storage_size_class.filter(|_| count != 0 && shared.is_none());
        let storage_cell_size = storage_size_class.map_or(0, |size_class| size_class.cell_size);
        self.emit_check_heap_threshold(info.cell_size + storage_cell_size, array, temp, entry);
        if let Some(size_class) = storage_size_class {
            self.masm.move_imm64(scratch, size_class.allocator);
            self.emit_branch_if_no_local_free_cell(scratch, temp, entry);
        }
        let mut new_array = self.emit_pop_free_list(info.allocator, array, temp, entry);
        let new_storage = storage_size_class.map(|size_class| {
            let new_storage =
                self.emit_pop_free_list_with_new_cell(size_class.allocator, [storage, temp], entry, &mut new_array);
            (size_class, new_storage)
        });
        self.emit_count_allocation(info.cell_size + storage_cell_size, temp, false);

        // The array, with its packed elements if it has any.
        let mut fields = self.spare_fields.take();
        fields.clear();
        fields.extend(
            (0u32..)
                .zip(&self.snapshot[info.template])
                .map(|(index, word)| (8 * index, 8, Field::Bits(*word))),
        );
        if count != 0 {
            set_field_bytes(
                &mut fields,
                layout.object_indexed_storage_kind as usize,
                &[if shared.is_some() {
                    layout.indexed_storage_kind_shared
                } else {
                    layout.indexed_storage_kind_packed
                }],
            );
            set_field_bytes(
                &mut fields,
                layout.object_indexed_array_like_size as usize,
                &count.to_le_bytes(),
            );
        }
        fields.retain(|(offset, _, _)| {
            *offset != objects.named_properties_offset && (count == 0 || *offset != layout.object_indexed_elements)
        });
        hold_image_slots(&mut fields, &self.snapshot[info.template_slots])?;
        self.emit_constant_fields(NewMemory::Cell(new_array), temp, &mut fields)?;
        self.masm
            .load_effective_address(temp, &at(array, objects.inline_storage_offset));
        self.masm
            .store64(&new_array.at(objects.named_properties_offset as i32), temp);

        if let Some(storage) = shared {
            self.set_shared_elements(new_array, temp, storage);
        } else if let Some((size_class, new_storage)) = new_storage {
            fields.clear();
            // NB: The header of value storage holds no cells.
            fields.extend(
                (0u32..)
                    .zip(&self.snapshot[info.storage_template])
                    .map(|(index, word)| (8 * index, 8, Field::Bits(*word))),
            );
            // The literal initializes consecutive elements right after
            // allocating. Store constants here and leave the other slots
            // for the stores that follow before anything can collect.
            let initializations = nodes_after(self.graph, self.block, node)
                .iter()
                .take(count as usize)
                .enumerate()
                .map_while(|(index, &id)| {
                    let next = self.graph.node(id);
                    let index = index as u32;
                    (next.op == Op::InitializeElement { index } && next.inputs[0] == node)
                        .then(|| (index, id, self.graph.constant_value(next.inputs[1])))
                });
            let constant_fields = self.work.alloc_slice_from_iter(
                initializations
                    .clone()
                    .filter_map(|(index, _, bits)| Some((8 * index, bits?))),
            );
            self.deferred_allocations
                .last_mut()
                .expect("the allocation's slow path was deferred")
                .constant_fields = constant_fields;
            let mut initializations = initializations.fuse();
            for index in 0..size_class.capacity {
                let element = match initializations.next() {
                    Some((_, id, Some(bits))) => {
                        self.absorbed_initializations.push(id);
                        bits
                    }
                    Some((_, id, None)) => {
                        self.fresh_initializations.insert(id);
                        continue;
                    }
                    None if index < count => value::UNDEFINED,
                    None => value::EMPTY,
                };
                fields.push((info.storage_values_offset + 8 * index, 8, Field::Value(element)));
            }
            self.emit_constant_fields(NewMemory::Cell(new_storage), temp, &mut fields)?;
            self.masm.move_imm32(temp, size_class.capacity);
            self.masm
                .store32(&new_storage.at(info.storage_capacity_offset as i32), temp);
            self.masm
                .load_effective_address(temp, &at(storage, info.storage_values_offset));
            self.masm
                .store64(&new_array.at(layout.object_indexed_elements as i32), temp);
        }
        self.spare_fields = fields;
        self.box_object(array);
        self.masm.bind(resume);
        Ok(())
    }

    /// Stores into an element of an array being initialized (see
    /// `Op::InitializeElement`).
    pub(super) fn emit_initialize_element(&mut self, node: NodeId, index: u32) -> Result<(), CompileFailure> {
        let elements = self.temp(node, 0);
        if self.absorbed_initializations.contains(&node) {
            return Ok(());
        }
        let slot = self.named_property_address(elements, index)?;
        self.emit_unbox_cell(elements, self.input(node, 0));
        let elements_field = Address::new(elements, self.runtime.layout.object_indexed_elements as i32);
        self.masm.load64(elements, &elements_field);
        if self.fresh_initializations.contains(&node) {
            self.store_input_in_new_cell(slot.base, slot.displacement, node, 1);
        } else {
            self.store_input_in_cell(&slot, node, 1);
        }
        Ok(())
    }

    /// A declarative environment of the compiled function with layout `layout`
    /// (see `LexicalEnvironmentTemplateSnapshot`).
    pub(super) fn emit_allocate_environment(&mut self, node: NodeId, layout: u32) -> Result<(), CompileFailure> {
        let template = self.snapshot[self.snapshot.executables[0].lexical_environment_templates]
            .get(layout as usize)
            .copied()
            .flatten()
            .ok_or(CompileFailure::CodeGeneration)?;
        let call = match template.function_fields {
            Some(_) => AllocationCall::FunctionEnvironment(layout),
            None => AllocationCall::Environment(layout),
        };
        let (entry, resume) = self.defer_allocation(node, call);
        // NB: The fallback to the runtime call takes no temps, but the lowering declares them for the fast path.
        let (environment, temp) = (self.temp(node, 0), self.temp(node, 1));
        let template_bytes = 8 * template.words.len() as u64;
        let environment_fields = [(template.binding_values_offset, 8), (template.outer_offset, 4)];
        let mut stored = [(0, 0); 4];
        stored[..2].copy_from_slice(&environment_fields);
        let stored = match template.function_fields {
            Some(fields) => {
                stored[2..].copy_from_slice(&[(fields.this_value_offset, 8), (fields.function_object_offset, 4)]);
                &stored[..]
            }
            None => &stored[..2],
        };
        let fits = template.allocator != 0
            && template_bytes <= u64::from(template.cell_size)
            && stored_fields_fit(stored, template_bytes);
        if !fits {
            self.masm.jump(entry);
            self.masm.bind(resume);
            return Ok(());
        }

        // NB: The output may be in the register of the input.
        let output = self.output(node);
        let parent = self.input(node, 0);
        let offsets = self.runtime.offsets;

        if template.function_fields.is_some() {
            // NB: The runtime makes the environments of constructs, which have a new target.
            self.masm
                .load64(temp, &self.frame_field(offsets.execution_context_new_target));
            self.masm
                .branch64_imm(Condition::NotEqual, temp, value::UNDEFINED as i64, entry);
        }
        let new_environment =
            self.emit_allocate_cell(template.allocator, template.cell_size, [environment, temp], entry);
        self.emit_template_fields(new_environment, temp, template.words, template.slots, stored)?;
        if let Some(fields) = template.function_fields {
            self.store_input_in_new_cell(environment, fields.this_value_offset as i32, node, 1);
            self.masm
                .load64(temp, &self.frame_field(offsets.execution_context_function));
            self.emit_store_compressed_cell(&new_environment.at(fields.function_object_offset as i32), temp, temp);
        }
        if template.inline_values_offset != 0 {
            self.masm
                .load_effective_address(temp, &Address::new(environment, template.inline_values_offset as i32));
            self.masm
                .store64(&new_environment.at(template.binding_values_offset as i32), temp);
        } else {
            self.masm
                .store_imm64(&new_environment.at(template.binding_values_offset as i32), 0);
        }
        // NB: A cell value has the cell's offset into the heap region below its tag, so its low 32 bits shifted like
        //     a cell pointer are the cell's compressed pointer.
        self.emit_store_compressed_cell(&new_environment.at(template.outer_offset as i32), parent, temp);
        self.masm.move64(output, environment);
        self.box_cell(output, output);
        self.masm.bind(resume);
        Ok(())
    }

    /// A closure of the compiled function's `NewFunction` of
    /// `shared_function_data_index` (see `FunctionAllocationInfo`).
    pub(super) fn emit_allocate_function(
        &mut self,
        node: NodeId,
        executable: u32,
        shared_function_data_index: u32,
    ) -> Result<(), CompileFailure> {
        let info = self.runtime.function_allocation;
        let closure_templates = self
            .snapshot
            .executables
            .get(executable as usize)
            .ok_or(CompileFailure::CodeGeneration)?
            .closure_templates;
        let closure = self.snapshot[closure_templates]
            .get(shared_function_data_index as usize)
            .copied()
            .flatten()
            .ok_or(CompileFailure::CodeGeneration)?;
        let (entry, resume) = self.defer_allocation(node, AllocationCall::Function(closure.sample_slot));
        // NB: The fallback to the runtime call takes no temps, but the lowering declares them for the fast path.
        let (function, temp) = (self.temp(node, 0), self.temp(node, 1));
        let objects = self.runtime.object_allocation;
        let offsets = self.runtime.offsets;
        let stored = [
            (objects.named_properties_offset, 8),
            (offsets.ecmascript_function_environment, 4),
        ];
        let template_bytes = 8 * closure.words.len() as u64;
        let fits = info.allocator != 0
            && template_bytes <= u64::from(info.cell_size)
            && stored_fields_fit(&stored, template_bytes);
        if !fits {
            self.masm.jump(entry);
            self.masm.bind(resume);
            return Ok(());
        }

        // NB: The output may be in the register of an input.
        let output = self.output(node);
        let (environment, private_environment) = (self.input(node, 0), self.input(node, 1));
        let at = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        // NB: Functions with a private environment have rare data, unlike the template.
        self.masm
            .branch_test64(Condition::NonZero, private_environment, u64::MAX, entry);
        let new_function = self.emit_allocate_cell(info.allocator, info.cell_size, [function, temp], entry);
        self.emit_template_fields(new_function, temp, closure.words, closure.slots, &stored)?;
        self.masm
            .load_effective_address(temp, &at(function, objects.inline_storage_offset));
        self.masm
            .store64(&new_function.at(objects.named_properties_offset as i32), temp);
        self.emit_store_compressed_cell(
            &new_function.at(offsets.ecmascript_function_environment as i32),
            environment,
            temp,
        );
        self.box_cell_with_tag(output, function, value::OBJECT_TAG);
        self.masm.bind(resume);
        Ok(())
    }
}

/// The nodes after `node` in `block`.
fn nodes_after<'g>(graph: &'g Graph<'g>, block: BlockId, node: NodeId) -> &'g [NodeId] {
    let body = &graph.block(block).body;
    let position = body
        .iter()
        .position(|id| *id == node)
        .expect("the node is in the block");
    &body[position + 1..]
}

/// The `InitializeNamed` nodes among `rest`, the nodes right after the
/// `AllocateObject` `node`, before anything that could collect garbage or look
/// at the object (a call, an allocation or an exit): their offsets, and their
/// values if they are constants.
fn initializations_without_gc<'g>(
    graph: &'g Graph<'g>,
    rest: &'g [NodeId],
    node: NodeId,
) -> impl DoubleEndedIterator<Item = (u32, NodeId, Option<u64>)> + Clone + 'g {
    let initialization = move |id: NodeId| {
        let next = graph.node(id);
        match next.op {
            Op::InitializeNamed { offset } if next.inputs[0] == node => {
                Some((offset, id, graph.constant_value(next.inputs[1])))
            }
            _ => None,
        }
    };
    let end = rest
        .iter()
        .position(|id| {
            let properties = graph.node(*id).op.properties();
            initialization(*id).is_none()
                && (properties.is_call
                    || properties.allocates
                    || graph.node(*id).op.can_eager_exit()
                    || properties.can_lazy_exit)
        })
        .unwrap_or(rest.len());
    rest[..end].iter().filter_map(move |id| initialization(*id))
}

/// Writes `bytes` at byte `offset` of the cell whose words `fields` hold, one
/// field of 8 bytes of plain bits for each word from the first on.
fn set_field_bytes(fields: &mut [ConstantField], offset: usize, bytes: &[u8]) {
    for (index, byte) in bytes.iter().enumerate() {
        let at = offset + index;
        let shift = 8 * (at % 8);
        let Field::Bits(word) = &mut fields[at / 8].2 else {
            unreachable!("the fields are plain bits until hold_image_slots() says what they hold");
        };
        *word = (*word & !(0xff << shift)) | (u64::from(*byte) << shift);
    }
}

/// Makes `cell` the value of the field at `offset`, which must be one the slots of the image say holds a compressed
/// cell (see `hold_image_slots()`).
fn set_compressed_cell(fields: &mut [ConstantField], offset: u32, cell: CompressedCell) -> Result<(), CompileFailure> {
    match fields.iter_mut().find(|(field_offset, _, _)| *field_offset == offset) {
        Some((_, 4, field @ Field::CompressedCell(_))) => {
            *field = Field::CompressedCell(cell);
            Ok(())
        }
        _ => Err(CompileFailure::CodeGeneration),
    }
}

/// Whether the fields at `stored` (offsets and sizes of 4 or 8 bytes), which
/// allocation stores itself, are aligned to their sizes and within the first
/// `template_bytes` bytes of a cell.
pub(super) fn stored_fields_fit(stored: &[(u32, u32)], template_bytes: u64) -> bool {
    stored.iter().all(|&(offset, size)| {
        matches!(size, 4 | 8) && offset.is_multiple_of(size) && u64::from(offset) + u64::from(size) <= template_bytes
    })
}

/// Makes `fields` the constant fields of a cell image `words` with the slots
/// `slots` without the fields at `stored` (see `stored_fields_fit()`): whole
/// words, and the halves of the words that share theirs with a 4-byte stored
/// field, which say what they hold (see `hold_image_slots()`).
fn template_fields(
    words: &[u64],
    slots: &[CellSlot],
    stored: &[(u32, u32)],
    fields: &mut ZoneVec<'_, ConstantField>,
) -> Result<(), CompileFailure> {
    let is_stored = |offset: u32, size: u32| {
        stored
            .iter()
            .any(|&(start, length)| start < offset + size && offset < start + length)
    };
    fields.clear();
    for (offset, word) in (0u32..).step_by(8).zip(words) {
        if !is_stored(offset, 8) {
            fields.push((offset, 8, Field::Bits(*word)));
            continue;
        }
        for (half_offset, half) in [(offset, *word & 0xffff_ffff), (offset + 4, *word >> 32)] {
            if !is_stored(half_offset, 4) {
                fields.push((half_offset, 4, Field::Bits(half)));
            }
        }
    }
    hold_image_slots(fields, slots)
}

/// Has the fields of a cell image, words or halves of words of plain bits,
/// say what the slots of the image `slots` hold, splitting the words that a
/// 4-byte slot is half of. Fails if a field keeps a pointer into the cell
/// the image comes from. Slots that no field covers are stored otherwise.
pub(super) fn hold_image_slots(
    fields: &mut ZoneVec<'_, ConstantField>,
    slots: &[CellSlot],
) -> Result<(), CompileFailure> {
    for slot in slots {
        let size = match slot.holds {
            CellSlotHolds::CompressedCell => 4,
            CellSlotHolds::Value | CellSlotHolds::Cell | CellSlotHolds::SelfPointer => 8,
        };
        let Some(index) = fields
            .iter()
            .position(|&(offset, field_size, _)| offset < slot.offset + size && slot.offset < offset + field_size)
        else {
            continue;
        };
        let typed = |bits: u64| match slot.holds {
            CellSlotHolds::Value => Ok(Field::Value(bits)),
            CellSlotHolds::Cell => Ok(Field::Cell(CellId::from_address(bits))),
            CellSlotHolds::CompressedCell => Ok(Field::CompressedCell(CompressedCell::from_bits(bits as u32))),
            CellSlotHolds::SelfPointer => Err(CompileFailure::CodeGeneration),
        };
        let (offset, field_size, Field::Bits(bits)) = fields[index] else {
            return Err(CompileFailure::CodeGeneration);
        };
        if offset > slot.offset || slot.offset + size > offset + field_size {
            return Err(CompileFailure::CodeGeneration);
        }
        match (field_size, size) {
            (8, 8) | (4, 4) => fields[index].2 = typed(bits)?,
            (8, 4) => {
                let (low, high) = (bits & 0xffff_ffff, bits >> 32);
                let (low, high) = if slot.offset == offset {
                    (typed(low)?, Field::Bits(high))
                } else {
                    (Field::Bits(low), typed(high)?)
                };
                fields[index] = (offset, 4, low);
                fields.push((offset + 4, 4, high));
            }
            _ => return Err(CompileFailure::CodeGeneration),
        }
    }
    Ok(())
}
