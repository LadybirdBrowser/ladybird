/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the accesses of the bytes of DataViews, in either byte order.

use super::Codegen;
use super::InputValue;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::ir::NodeId;
use crate::ir::TypedArrayElement;

/// The byte order of an access of a DataView, as its byte order input says.
#[derive(Clone, Copy)]
enum ByteOrder {
    Little,
    Big,
    /// Little-endian where the register is not zero, and big-endian where it is.
    Either(Gpr),
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The byte order input `index` of the DataView access `node` says.
    fn byte_order(&self, node: NodeId, index: usize) -> ByteOrder {
        match self.input_value(node, index) {
            InputValue::Constant(bits) if bits as u32 != 0 => ByteOrder::Little,
            InputValue::Constant(_) => ByteOrder::Big,
            InputValue::Register(flag) => ByteOrder::Either(flag),
        }
    }

    /// Emits `little` for the little-endian byte order and `big` for the big-endian one: either, or both behind a
    /// branch on the flag where the order is not known.
    fn by_byte_order(&mut self, order: ByteOrder, little: impl FnOnce(&mut Self), big: impl FnOnce(&mut Self)) {
        match order {
            ByteOrder::Little => little(self),
            ByteOrder::Big => big(self),
            ByteOrder::Either(flag) => {
                let (is_little, done) = (self.masm.new_label(), self.masm.new_label());
                self.masm.branch32_imm(Condition::NotEqual, flag, 0, is_little);
                big(self);
                self.masm.jump(done);
                self.masm.bind(is_little);
                little(self);
                self.masm.bind(done);
            }
        }
    }

    /// The address of the first byte of the DataView access `node` of an `element`, whose input 0 is the data address
    /// of the view and input 1 the index of the last byte, using `temp`.
    fn data_view_address(&mut self, node: NodeId, temp: Gpr, element: TypedArrayElement) -> Address {
        let storage = self.input(node, 0);
        let span = u32::from(element.size()) - 1;
        // NB: The storage is a `TypedArrayDataAddress`, from which the zero-extended index stays within the cage or
        //     its guard. The bounds check of the last byte leaves at least `span` bytes before it.
        match self.input_value(node, 1) {
            InputValue::Register(last) => {
                self.masm.sub32_imm(temp, last, span as i32);
                Address::indexed(storage, temp, Scale::One, 0)
            }
            InputValue::Constant(last) => {
                let offset = i64::from(last as u32) - i64::from(span);
                if let Ok(offset) = i32::try_from(offset) {
                    Address::new(storage, offset)
                } else {
                    self.masm.add64_imm(temp, storage, offset);
                    Address::new(temp, 0)
                }
            }
        }
    }

    /// A `StoreDataViewValue` node: the bytes are stored as they are where the order is little-endian, and swapped in
    /// the scratch register otherwise, after the bits of floats are taken.
    pub(super) fn emit_store_data_view_value(&mut self, node: NodeId, element: TypedArrayElement) {
        let temp = self.temp(node, 0);
        let scratch = self.pinned.scratch;
        let address = StoreAddress::outside_heap(self.data_view_address(node, temp, element));
        let order = self.byte_order(node, 3);
        if element.is_float() {
            let source = self.float_input(node, 2);
            if element == TypedArrayElement::Float32 {
                self.by_byte_order(
                    order,
                    |codegen| codegen.masm.store_double_as_float(&address, source),
                    |codegen| {
                        codegen.masm.move_double_as_float_bits(scratch, source);
                        codegen.masm.byte_swap32(scratch, scratch);
                        codegen.masm.store32(&address, scratch);
                    },
                );
            } else {
                self.by_byte_order(
                    order,
                    |codegen| codegen.masm.store_double(&address, source),
                    |codegen| {
                        codegen.masm.move_double_to_gpr(scratch, source);
                        codegen.masm.byte_swap64(scratch, scratch);
                        codegen.masm.store64(&address, scratch);
                    },
                );
            }
            return;
        }
        let source = self.input(node, 2);
        match element.size() {
            1 => self.masm.store8(&address, source),
            2 => self.by_byte_order(
                order,
                |codegen| codegen.masm.store16(&address, source),
                // NB: The swapped low 16 bits are the upper half of the swapped 32 bits.
                |codegen| {
                    codegen.masm.byte_swap32(scratch, source);
                    codegen.masm.shr32_imm(scratch, scratch, 16);
                    codegen.masm.store16(&address, scratch);
                },
            ),
            _ => self.by_byte_order(
                order,
                |codegen| codegen.masm.store32(&address, source),
                |codegen| {
                    codegen.masm.byte_swap32(scratch, source);
                    codegen.masm.store32(&address, scratch);
                },
            ),
        }
    }

    /// A `LoadDataViewValue` node: the bytes are loaded as they are where the order is little-endian, the order of
    /// the targets, and swapped otherwise, before the bits of floats are converted.
    pub(super) fn emit_load_data_view_value(&mut self, node: NodeId, element: TypedArrayElement) {
        let temp = self.temp(node, 0);
        let address = self.data_view_address(node, temp, element);
        let order = self.byte_order(node, 2);
        match element {
            TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped => {
                self.masm.load8(self.output(node), &address);
            }
            TypedArrayElement::Int8 => self.masm.load8_sign_extend(self.output(node), &address),
            TypedArrayElement::Uint16 | TypedArrayElement::Int16 => {
                let output = self.output(node);
                let signed = element == TypedArrayElement::Int16;
                self.by_byte_order(
                    order,
                    |codegen| {
                        if signed {
                            codegen.masm.load16_sign_extend(output, &address);
                        } else {
                            codegen.masm.load16(output, &address);
                        }
                    },
                    // NB: The swapped bytes of the zero-extended 16 bits are the upper half of the swapped 32 bits.
                    |codegen| {
                        codegen.masm.load16(output, &address);
                        codegen.masm.byte_swap32(output, output);
                        if signed {
                            codegen.masm.sar32_imm(output, output, 16);
                        } else {
                            codegen.masm.shr32_imm(output, output, 16);
                        }
                    },
                );
            }
            TypedArrayElement::Int32 | TypedArrayElement::Uint32 => {
                let output = self.output(node);
                self.by_byte_order(
                    order,
                    |codegen| codegen.masm.load32(output, &address),
                    |codegen| {
                        codegen.masm.load32(output, &address);
                        codegen.masm.byte_swap32(output, output);
                    },
                );
            }
            TypedArrayElement::Float32 => {
                let output = self.float_output(node);
                self.by_byte_order(
                    order,
                    |codegen| codegen.masm.load_float_as_double(output, &address),
                    |codegen| {
                        codegen.masm.load32(temp, &address);
                        codegen.masm.byte_swap32(temp, temp);
                        codegen.masm.move_float_bits_to_double(output, temp);
                    },
                );
            }
            TypedArrayElement::Float64 => {
                let output = self.float_output(node);
                self.by_byte_order(
                    order,
                    |codegen| codegen.masm.load_double(output, &address),
                    |codegen| {
                        codegen.masm.load64(temp, &address);
                        codegen.masm.byte_swap64(temp, temp);
                        codegen.masm.move_gpr_to_double(output, temp);
                    },
                );
            }
        }
    }
}
