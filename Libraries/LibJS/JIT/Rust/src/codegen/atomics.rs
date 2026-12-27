/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the atomic accesses of the elements of integer typed arrays, and of where they find them.

use super::Codegen;
use super::elements::scale;
use crate::asm::Address;
use crate::asm::AtomicOperation;
use crate::asm::Condition;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::ir::AtomicsOperation;
use crate::ir::NodeId;
use crate::ir::TypedArrayElement;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// A `LoadAtomicTypedArrayLength` node: the length that `LoadTypedArrayLength` loads where the data offset is
    /// cached, and else where the buffer has a shared store.
    pub(super) fn emit_load_atomic_typed_array_length(&mut self, node: NodeId) {
        let (object, output) = (self.input(node, 0), self.output(node));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let invalid = layout.typed_array_cached_data_offset_invalid as i64;
        let (load, done) = (self.masm.new_label(), self.masm.new_label());
        self.masm.move_imm32(output, 0);
        self.masm.branch64_memory_imm(
            Condition::NotEqual,
            &Address::new(object, layout.typed_array_cached_data_offset as i32),
            invalid,
            load,
        );
        self.masm.load64(
            scratch,
            &Address::new(object, layout.typed_array_viewed_array_buffer as i32),
        );
        self.masm.branch64_memory_imm(
            Condition::Equal,
            &Address::new(scratch, layout.array_buffer_shared_store_data_offset as i32),
            invalid,
            done,
        );
        self.masm.bind(load);
        // NB: Both kinds of views have a fixed-length buffer, so the length is never auto. As for
        //     `LoadTypedArrayLength`, a length of 2^31 or more counts as 2^31, which no int32 index reaches: The bounds
        //     check compares the index as unsigned, so no negative one passes.
        self.masm
            .load64(output, &Address::new(object, layout.typed_array_array_length as i32));
        const LENGTH_CAP: u32 = 1 << 31;
        self.masm
            .branch64_imm(Condition::BelowOrEqual, output, i64::from(LENGTH_CAP), done);
        self.masm.move_imm32(output, LENGTH_CAP);
        self.masm.bind(done);
    }

    /// A `LoadAtomicTypedArrayDataOffset` node: the cached data offset, and else that of the buffer's shared store
    /// plus the typed array's byte offset, if it has one.
    pub(super) fn emit_load_atomic_typed_array_data_offset(&mut self, node: NodeId) {
        let (object, output) = (self.input(node, 0), self.output(node));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let invalid = layout.typed_array_cached_data_offset_invalid as i64;
        let done = self.masm.new_label();
        self.masm.load64(
            output,
            &Address::new(object, layout.typed_array_cached_data_offset as i32),
        );
        self.masm.branch64_imm(Condition::NotEqual, output, invalid, done);
        self.masm.load64(
            scratch,
            &Address::new(object, layout.typed_array_viewed_array_buffer as i32),
        );
        self.masm.load64(
            output,
            &Address::new(scratch, layout.array_buffer_shared_store_data_offset as i32),
        );
        self.masm.branch64_imm(Condition::Equal, output, invalid, done);
        self.masm
            .load64(scratch, &Address::new(object, layout.typed_array_byte_offset as i32));
        self.masm.add64(output, output, scratch);
        self.masm.bind(done);
    }

    /// An `AtomicsAccess` node.
    pub(super) fn emit_atomics_access(&mut self, node: NodeId, op: AtomicsOperation, element: TypedArrayElement) {
        let (data, index, temp) = (self.input(node, 0), self.input(node, 1), self.temp(node, 0));
        let size = u32::from(element.size());
        // NB: The data address is a `TypedArrayDataAddress`, from which the zero-extended index stays within the cage
        //     or its guard.
        self.masm.move32(temp, index);
        let address = StoreAddress::outside_heap(Address::indexed(data, temp, scale(element), 0));
        let rmw = match op {
            AtomicsOperation::Load => {
                let output = self.output(node);
                self.masm.atomic_load32(size, output, &address);
                None
            }
            AtomicsOperation::Store => {
                self.masm.atomic_store32(size, &address, self.input(node, 2));
                return;
            }
            AtomicsOperation::CompareExchange => {
                let (output, expected, replacement) = (self.output(node), self.input(node, 2), self.input(node, 3));
                self.masm
                    .atomic_compare_exchange32(size, output, &address, expected, replacement, temp);
                None
            }
            AtomicsOperation::Add => Some(AtomicOperation::Add),
            AtomicsOperation::Sub => Some(AtomicOperation::Sub),
            AtomicsOperation::And => Some(AtomicOperation::And),
            AtomicsOperation::Or => Some(AtomicOperation::Or),
            AtomicsOperation::Xor => Some(AtomicOperation::Xor),
            AtomicsOperation::Exchange => Some(AtomicOperation::Exchange),
        };
        let output = self.output(node);
        if let Some(operation) = rmw {
            self.masm
                .atomic_rmw32(operation, size, output, &address, self.input(node, 2), temp);
        }
        // NB: The old value comes back zero-extended, which signed elements of fewer than 32 bits extend by their sign.
        let bits = match element {
            TypedArrayElement::Int8 => 24,
            TypedArrayElement::Int16 => 16,
            _ => return,
        };
        self.masm.shl32_imm(output, output, bits);
        self.masm.sar32_imm(output, output, bits);
    }
}
