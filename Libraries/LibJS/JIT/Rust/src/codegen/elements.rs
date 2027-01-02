/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of element accesses: checks of the elements kind, bounds and
//! holes, and loads and stores of elements.

use super::Codegen;
use super::InputValue;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::code::Repr;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::TypedArrayElement;
use crate::ir::value;

/// Whether a `StoreElementAt` of `kind` takes a temp, for the address of the elements or of the element.
pub(super) fn store_takes_temp(kind: ElementsKind) -> bool {
    match kind {
        ElementsKind::Packed | ElementsKind::Holey => true,
        ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared => unreachable!("a store requires private elements"),
        ElementsKind::TypedArray(element) => element == TypedArrayElement::Uint8Clamped,
    }
}

pub(super) fn scale(element: TypedArrayElement) -> Scale {
    match element {
        TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped | TypedArrayElement::Int8 => Scale::One,
        TypedArrayElement::Uint16 | TypedArrayElement::Int16 => Scale::Two,
        TypedArrayElement::Int32 | TypedArrayElement::Uint32 | TypedArrayElement::Float32 => Scale::Four,
        TypedArrayElement::Float64 => Scale::Eight,
    }
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The `TypedArrayBase::Kind` value of `element`.
    pub(super) fn typed_array_kind_value(&self, element: TypedArrayElement) -> u8 {
        let layout = &self.runtime.layout;
        match element {
            TypedArrayElement::Uint8 => layout.typed_array_kind_uint8,
            TypedArrayElement::Uint8Clamped => layout.typed_array_kind_uint8_clamped,
            TypedArrayElement::Int8 => layout.typed_array_kind_int8,
            TypedArrayElement::Uint16 => layout.typed_array_kind_uint16,
            TypedArrayElement::Int16 => layout.typed_array_kind_int16,
            TypedArrayElement::Int32 => layout.typed_array_kind_int32,
            TypedArrayElement::Uint32 => layout.typed_array_kind_uint32,
            TypedArrayElement::Float32 => layout.typed_array_kind_float32,
            TypedArrayElement::Float64 => layout.typed_array_kind_float64,
        }
    }

    /// Continues where the object at `object` is a typed array, of any
    /// kind, and branches to `fail` otherwise.
    fn branch_unless_typed_array(&mut self, object: Gpr, fail: Label) {
        self.branch_on_object_flags(
            Condition::Zero,
            object,
            self.runtime.layout.object_flag_is_typed_array,
            fail,
        );
    }

    /// Continues where the elements of the object at `object` are of `kind`,
    /// and branches to `fail` otherwise.
    pub(super) fn branch_unless_elements_kind(&mut self, object: Gpr, kind: ElementsKind, fail: Label) {
        let layout = self.runtime.layout;
        if let ElementsKind::TypedArray(element) = kind {
            self.masm.branch8_memory_imm(
                Condition::NotEqual,
                &Address::new(object, self.runtime.offsets.object_class_bits as i32),
                layout.typed_array_kind_tag | self.typed_array_kind_value(element),
                fail,
            );
            return;
        }
        let flags = layout.object_flag_is_typed_array | layout.object_flag_may_interfere;
        let storage = Address::new(object, layout.object_indexed_storage_kind as i32);
        let ok = self.masm.new_label();
        let allows_holes = matches!(kind, ElementsKind::Holey | ElementsKind::HoleyOrShared);

        // Packed is zero and Holey differs in just one bit. With the low byte of
        // the flags next to the storage kind, one test checks both requirements.
        let combined = cfg!(target_endian = "little")
            && layout.object_indexed_storage_kind + 1 == self.runtime.offsets.object_flags
            && layout.indexed_storage_kind_packed == 0
            && layout.indexed_storage_kind_holey.is_power_of_two()
            && u8::try_from(flags).is_ok();
        if combined {
            let ignored = if allows_holes {
                layout.indexed_storage_kind_holey
            } else {
                0
            };
            let mask = flags << 8 | u16::from(!ignored);
            self.masm.branch_test16_memory(Condition::Zero, &storage, mask, ok);
        }
        self.branch_on_object_flags(Condition::NonZero, object, flags, fail);
        if !combined {
            self.masm
                .branch8_memory_imm(Condition::Equal, &storage, layout.indexed_storage_kind_packed, ok);
            if allows_holes {
                self.masm
                    .branch8_memory_imm(Condition::Equal, &storage, layout.indexed_storage_kind_holey, ok);
            }
        }
        if matches!(kind, ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared) {
            self.masm
                .branch8_memory_imm(Condition::Equal, &storage, layout.indexed_storage_kind_shared, ok);
        }

        // A hoisted check can run before the loop tests its length. Treat an empty array as packed
        // with zero capacity. A plain object can use the elements pointer for a named property.
        self.masm
            .branch8_memory_imm(Condition::NotEqual, &storage, layout.indexed_storage_kind_none, fail);
        self.branch_on_object_flags(Condition::Zero, object, layout.object_flag_has_magical_length, fail);
        self.masm.bind(ok);
    }

    pub(super) fn emit_check_elements(&mut self, node: NodeId, kind: ElementsKind) {
        let exit = self.exit_site(node);
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, exit);
        self.branch_unless_elements_kind(self.input(node, 1), kind, exit);
    }

    /// A `CheckTypedArray` node.
    pub(super) fn emit_check_typed_array(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let object = self.temp(node, 0);
        self.unbox_object_input_or_branch(object, node, 0, exit);
        self.branch_unless_typed_array(object, exit);
    }

    /// A `CheckArray` node. The magical length flag is set when an array is
    /// created and never changes, regardless of its elements storage kind.
    pub(super) fn emit_check_array(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let object = self.input(node, 1);
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, exit);
        self.branch_on_object_flags(
            Condition::Zero,
            object,
            self.runtime.layout.object_flag_has_magical_length,
            exit,
        );
    }

    /// A branch on `BranchCondition::ElementsKind`: to `target` where it
    /// holds, or where it does not, with `invert`.
    pub(super) fn emit_branch_on_elements_kind(
        &mut self,
        node: NodeId,
        kind: ElementsKind,
        target: Label,
        invert: bool,
    ) {
        let object = self.input(node, 1);
        if invert {
            self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, target);
            self.branch_unless_elements_kind(object, kind, target);
            return;
        }
        let other = self.masm.new_label();
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, other);
        self.branch_unless_elements_kind(object, kind, other);
        self.masm.jump(target);
        self.masm.bind(other);
    }

    /// A `LoadTypedArrayLength` node.
    pub(super) fn emit_load_typed_array_length(&mut self, node: NodeId) {
        let (object, output) = (self.input(node, 0), self.output(node));
        let offset = self.runtime.layout.typed_array_indexable_length as i32;
        self.masm.load32(output, &Address::new(object, offset));
    }

    /// A `CheckTypedArrayBounds` node.
    pub(super) fn emit_check_typed_array_bounds(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let address = Address::new(
            self.input(node, 1),
            self.runtime.layout.typed_array_indexable_length as i32,
        );
        self.branch_on_bound(node, &address, Condition::BelowOrEqual, exit);
    }

    fn branch_on_bound(&mut self, node: NodeId, address: &Address, condition: Condition, exit: Label) {
        match self.input_value(node, 0) {
            InputValue::Register(index) => self.masm.branch32_memory(condition, address, index, exit),
            InputValue::Constant(index) => self.masm.branch32_memory_imm(condition, address, index as i32, exit),
        }
    }

    /// An unsigned bounds check, with either operand possibly constant.
    pub(super) fn emit_check_bounds(&mut self, node: NodeId, condition: Condition, swapped: Condition) {
        let exit = self.exit_site(node);
        if let Some(address) = self.input_address(node, 1) {
            return self.branch_on_bound(node, &address, swapped, exit);
        }
        match (self.input_value(node, 0), self.input_value(node, 1)) {
            (InputValue::Register(index), InputValue::Register(count)) => {
                self.masm.branch32(condition, index, count, exit);
            }
            (InputValue::Register(index), InputValue::Constant(count)) => {
                self.masm.branch32_imm(condition, index, count as i32, exit);
            }
            (InputValue::Constant(index), InputValue::Register(count)) => {
                self.masm.branch32_imm(swapped, count, index as i32, exit);
            }
            (InputValue::Constant(index), InputValue::Constant(count)) => {
                let scratch = self.pinned.scratch;
                self.masm.move_imm32(scratch, index as u32);
                self.masm.branch32_imm(condition, scratch, count as i32, exit);
            }
        }
    }

    /// A `CheckBothBounds` node.
    pub(super) fn emit_check_both_bounds(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (first, second) = (self.input(node, 1), self.input(node, 2));
        match self.input_value(node, 0) {
            InputValue::Register(index) => self.masm.branch32_unless_below_both(index, first, second, exit),
            InputValue::Constant(index) => {
                for count in [first, second] {
                    self.masm
                        .branch32_imm(Condition::BelowOrEqual, count, index as i32, exit);
                }
            }
        }
    }

    /// A `CheckNotHole` node.
    pub(super) fn emit_check_not_hole(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let value = self.input(node, 0);
        self.masm
            .branch64_imm(Condition::Equal, value, value::EMPTY as i64, exit);
    }

    /// The address of the element a load or store accesses, folding constant indices into offsets. Uses `temp`, which
    /// holds no input.
    fn element_address(&mut self, node: NodeId, temp: Gpr, kind: ElementsKind) -> Address {
        let layout = self.runtime.layout;
        let storage = self.input(node, 0);
        let index = self.input_value(node, 1);
        match kind {
            ElementsKind::Packed | ElementsKind::Holey | ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared => {
                self.masm
                    .load64(temp, &Address::new(storage, layout.object_indexed_elements as i32));
                match index {
                    InputValue::Register(index) => M::address_with_extended_index32(temp, index, Scale::Eight, 0),
                    InputValue::Constant(index) => {
                        let offset = u64::from(index as u32) << Scale::Eight.log2();
                        if let Ok(offset) = i32::try_from(offset) {
                            Address::new(temp, offset)
                        } else {
                            self.masm.add64_imm(temp, temp, offset as i64);
                            Address::new(temp, 0)
                        }
                    }
                }
            }
            // NB: The storage is a `TypedArrayDataAddress`, from which the
            //     zero-extended index stays within the cage or its guard.
            ElementsKind::TypedArray(element) => match index {
                InputValue::Register(index) => M::address_with_extended_index32(storage, index, scale(element), 0),
                InputValue::Constant(index) => {
                    let offset = u64::from(index as u32) << scale(element).log2();
                    if let Ok(offset) = i32::try_from(offset) {
                        Address::new(storage, offset)
                    } else {
                        self.masm.add64_imm(temp, storage, offset as i64);
                        Address::new(temp, 0)
                    }
                }
            },
        }
    }

    /// Keep the storage in the output register until the load.
    fn load_ordinary_element(&mut self, node: NodeId, missing: Label) {
        let (object, index, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let layout = self.runtime.layout;
        self.masm
            .load64(output, &Address::new(object, layout.object_indexed_elements as i32));
        self.masm.branch_test64(Condition::Zero, output, u64::MAX, missing);
        let capacity = Address::new(output, layout.indexed_elements_capacity);
        // The capacity fits in an int32, so the unsigned comparison also rejects negative indices.
        self.masm
            .branch32_memory(Condition::BelowOrEqual, &capacity, index, missing);
        let address = M::address_with_extended_index32(output, index, Scale::Eight, 0);
        self.masm.load64(output, &address);
    }

    /// A `LoadElementChecked` node.
    pub(super) fn emit_load_element_checked(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let length = Address::new(
            self.input(node, 0),
            self.runtime.layout.object_indexed_array_like_size as i32,
        );
        self.masm
            .branch32_memory(Condition::BelowOrEqual, &length, self.input(node, 1), exit);
        self.load_ordinary_element(node, exit);
    }

    /// A `LoadElementOrEmpty` node.
    pub(super) fn emit_load_element_or_empty(&mut self, node: NodeId) {
        let (missing, done) = (self.masm.new_label(), self.masm.new_label());
        self.load_ordinary_element(node, missing);
        self.masm.bind(done);
        self.deferred_missing_elements.push((node, missing, done));
    }

    /// A load without storage or outside the capacity returns the same empty value as a hole.
    pub(super) fn emit_deferred_missing_elements(&mut self) {
        for (node, missing, done) in self.deferred_missing_elements.take() {
            self.annotate(super::CodeAnnotation::Deferred(node));
            self.masm.bind(missing);
            self.masm.move_imm64(self.output(node), value::EMPTY);
            self.masm.jump(done);
        }
    }

    /// A `LoadElementAt` node.
    pub(super) fn emit_load_element_at(&mut self, node: NodeId, kind: ElementsKind) {
        let ElementsKind::TypedArray(element) = kind else {
            // NB: The output, which is in no input, holds the address of the elements first.
            let output = self.output(node);
            let address = self.element_address(node, output, kind);
            self.masm.load64(output, &address);
            return;
        };
        let scratch = self.pinned.scratch;
        let address = self.element_address(node, scratch, kind);
        if kind.loaded_repr() == Repr::Float64 {
            let output = self.float_output(node);
            match element {
                TypedArrayElement::Uint32 => {
                    self.masm.load32(scratch, &address);
                    self.masm.convert_int64_to_double(output, scratch);
                }
                TypedArrayElement::Float32 => self.masm.load_float_as_double(output, &address),
                _ => self.masm.load_double(output, &address),
            }
            return;
        }
        let output = self.output(node);
        match element {
            TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped => self.masm.load8(output, &address),
            TypedArrayElement::Int8 => self.masm.load8_sign_extend(output, &address),
            TypedArrayElement::Uint16 => self.masm.load16(output, &address),
            TypedArrayElement::Int16 => self.masm.load16_sign_extend(output, &address),
            _ => self.masm.load32(output, &address),
        }
    }

    /// A `StoreElementAt` node.
    pub(super) fn emit_store_element_at(&mut self, node: NodeId, kind: ElementsKind) {
        let scratch = self.pinned.scratch;
        // NB: Stores of cells and clamped values use the scratch register for them.
        let temp = if store_takes_temp(kind) {
            self.temp(node, 0)
        } else {
            scratch
        };
        let slot = self.element_address(node, temp, kind);
        let ElementsKind::TypedArray(element) = kind else {
            self.store_input_in_cell(&slot, node, 2);
            return;
        };
        let address = StoreAddress::outside_heap(slot);
        if kind.stored_repr() == Repr::Float64 {
            let source = self.float_input(node, 2);
            if element == TypedArrayElement::Float32 {
                self.masm.store_double_as_float(&address, source);
            } else {
                self.masm.store_double(&address, source);
            }
            return;
        }
        if let InputValue::Constant(bits) = self.input_value(node, 2) {
            let integer = (bits as u32).cast_signed();
            match element {
                TypedArrayElement::Uint8Clamped => self.masm.store_imm8(&address, integer.clamp(0, 255) as u8),
                TypedArrayElement::Uint8 | TypedArrayElement::Int8 => self.masm.store_imm8(&address, integer as u8),
                TypedArrayElement::Uint16 | TypedArrayElement::Int16 => {
                    self.masm.store_imm16(&address, integer as u16);
                }
                _ => self.masm.store_imm32(&address, integer.cast_unsigned()),
            }
            return;
        }
        let source = self.input(node, 2);
        match element {
            TypedArrayElement::Uint8Clamped => {
                let store = self.masm.new_label();
                self.masm.move32(scratch, source);
                self.masm.branch32_imm(Condition::BelowOrEqual, scratch, 255, store);
                // Out of range, a negative value stores zero. A positive
                // value stores 255, the low byte of -1.
                self.masm.shr32_imm(scratch, scratch, 31);
                self.masm.sub32_imm(scratch, scratch, 1);
                self.masm.bind(store);
                self.masm.store8(&address, scratch);
            }
            TypedArrayElement::Uint8 | TypedArrayElement::Int8 => self.masm.store8(&address, source),
            TypedArrayElement::Uint16 | TypedArrayElement::Int16 => self.masm.store16(&address, source),
            _ => self.masm.store32(&address, source),
        }
    }
}
