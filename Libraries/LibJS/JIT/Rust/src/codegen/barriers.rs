/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stores into cells that may be old, with the write barrier that tells the
//! next minor collection to look at them again (see `StoreAddress`).

use super::Codegen;
use super::InputValue;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::asm::WriteBarrier;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::relocation::CellConstant;
use crate::relocation::CompressedCell;

/// Says that a store takes the write barrier it needs.
#[derive(Clone, Copy)]
struct TakesBarrier;

impl WriteBarrier for TakesBarrier {}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Stores a value into a cell, including named properties, array elements and environment bindings. Use
    /// the address of the slot, so a minor collection only reads the changed part of a large storage cell.
    /// Clobbers the scratch register, which can be part of the address.
    pub(super) fn store_value_in_cell(&mut self, slot: &Address, value: Gpr) {
        self.masm
            .store64(&StoreAddress::with_barrier(*slot, TakesBarrier), value);
        if self.runtime.card_table == 0 {
            return;
        }
        let done = self.masm.new_label();
        // NB: The cell pattern is a run of high bits, so an unsigned comparison tests all of them at once.
        //     Compare to the last non-cell to avoid embedding a constant that looks like a tagged cell.
        let pattern = self.runtime.shifted_is_cell_pattern;
        debug_assert_eq!(pattern.leading_ones() + pattern.trailing_zeros(), 64);
        self.masm
            .branch64_imm(Condition::BelowOrEqual, value, (pattern - 1) as i64, done);
        self.dirty_card(slot);
        self.masm.bind(done);
    }

    /// Like `store_value_in_cell()`, for the tagged input `index` of `node`, which may be a constant. Leaves the barrier
    /// out if the input is never a cell.
    pub(super) fn store_input_in_cell(&mut self, slot: &Address, node: NodeId, index: usize) {
        let value = match self.input_value(node, index) {
            InputValue::Constant(value) => return self.store_constant_value_in_cell(slot, value),
            InputValue::Register(value) => value,
        };
        let input = self.graph.node(node).inputs[index];
        if matches!(self.graph.node(input).op, Op::BoxInt32 | Op::BoxBool | Op::BoxFloat64) {
            self.masm
                .store64(&StoreAddress::with_barrier(*slot, TakesBarrier), value);
        } else {
            self.store_value_in_cell(slot, value);
        }
    }

    /// Stores an input `offset` bytes into the new cell at `base`, without a write barrier (see
    /// `PortableMacroAssembler::new_cell()`).
    pub(super) fn store_input_in_new_cell(&mut self, base: Gpr, offset: i32, node: NodeId, index: usize) {
        let slot = self.masm.new_cell(base).at(offset);
        match self.input_value(node, index) {
            InputValue::Constant(value) => self.store_value(&slot, value),
            InputValue::Register(value) => self.masm.store64(&slot, value),
        }
    }

    /// Like `store_value_in_cell()`, for a constant value.
    pub(super) fn store_constant_value_in_cell(&mut self, slot: &Address, value: u64) {
        let address = StoreAddress::with_barrier(*slot, TakesBarrier);
        if self.cell_encoding.is_cell_value(value) {
            self.masm.store_cell64(&address, CellConstant::value(value));
            self.dirty_card(slot);
        } else {
            self.masm.store_imm64(&address, value);
        }
    }

    /// Stores the address `pointer`, which is in another cell that this one keeps alive, into a field of a cell.
    /// Clobbers the scratch register.
    pub(super) fn store_pointer_in_cell(&mut self, field: &Address, pointer: Gpr) {
        self.masm
            .store64(&StoreAddress::with_barrier(*field, TakesBarrier), pointer);
        self.dirty_card(field);
    }

    /// Stores null into a field of a cell that holds a pointer.
    pub(super) fn store_null_pointer_in_cell(&mut self, field: &Address) {
        self.masm
            .store_imm64(&StoreAddress::with_barrier(*field, TakesBarrier), 0);
    }

    /// Stores the cell pointer `cell` to the compressed cell pointer field `field` of a cell, through `temp`, which may
    /// be `cell`. Clobbers the scratch register.
    pub(super) fn store_compressed_cell_in_cell(&mut self, field: &Address, cell: Gpr, temp: Gpr) {
        self.emit_store_compressed_cell(&StoreAddress::with_barrier(*field, TakesBarrier), cell, temp);
        self.dirty_card(field);
    }

    /// Like `store_compressed_cell_in_cell()`, for a cell the code embeds.
    pub(super) fn store_constant_compressed_cell_in_cell(&mut self, field: &Address, cell: CompressedCell) {
        self.masm
            .store_cell32(&StoreAddress::with_barrier(*field, TakesBarrier), cell);
        self.dirty_card(field);
    }

    /// Dirties the card of a store of a cell pointer, using only the scratch register.
    fn dirty_card(&mut self, slot: &Address) {
        if self.runtime.card_table == 0 {
            return;
        }
        let scratch = self.pinned.scratch;
        let slot = if slot.index.is_none() && slot.displacement == 0 {
            slot.base
        } else {
            self.masm.load_effective_address(scratch, slot);
            scratch
        };
        // NB: Every slot is in the heap region, whose base is card-aligned. Fold the base's card
        //     index into the address of the table so the barrier needs only one shift.
        let shift = self.runtime.card_shift;
        let table = self
            .runtime
            .card_table
            .wrapping_sub(self.runtime.heap_region_base >> shift);
        self.masm.shr64_imm(scratch, slot, shift);
        self.masm.store_imm8_in_table(table, scratch, 1);
    }
}
