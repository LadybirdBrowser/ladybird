/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Helpers that lowerings share for values: their tags, boxing, and
//! branching on their truthiness, and the registers lowerings compute in.

use super::Codegen;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Fpr;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::ir::NodeId;
use crate::ir::value;

/// How many floating point registers lowerings compute with (see
/// `Codegen::lowering_fpr()`).
pub const LOWERING_FPRS: usize = 3;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Floating point register `index` (below `LOWERING_FPRS`), which
    /// lowerings may clobber: the register allocator puts no values there.
    pub(super) fn lowering_fpr(index: usize) -> Fpr {
        debug_assert!(index < LOWERING_FPRS);
        M::ALLOCATABLE_FPRS
            .iter()
            .nth(index)
            .expect("the target has enough floating point registers")
    }

    pub(super) fn branch_on_object_flags(&mut self, condition: Condition, object: Gpr, mask: u16, target: Label) {
        let flags = Address::new(object, self.runtime.offsets.object_flags as i32);
        self.masm.branch_test16_memory(condition, &flags, mask, target);
    }

    /// Branches on the truthiness of `value`. Booleans, int32s, undefined, null
    /// and NaN are falsy if their low 32 bits are zero.
    pub(super) fn emit_truthiness(&mut self, value: Gpr, low_bits: Label, if_true: Label, if_false: Label) {
        const {
            assert!(value::BASE_TAG | 0b111 == i16::MAX as u16);
            assert!(value::CELL_TAG_BITS | 0b111 == u16::MAX);
        }
        let scratch = self.pinned.scratch;
        let not_string = self.masm.new_label();
        // NB: As signed numbers, NaN and the values that are neither doubles nor cells are greater than all others.
        self.masm.branch64_imm(
            Condition::GreaterThanOrEqual,
            value,
            value::CANONICAL_NAN as i64,
            low_bits,
        );
        self.masm.extract_high16_for_compare(scratch, value);
        if self.htmldda_objects_may_exist() {
            let not_object = self.masm.new_label();
            self.masm
                .branch_extracted_high16(Condition::NotEqual, scratch, value::OBJECT_TAG, not_object);
            self.emit_unbox_cell(scratch, value);
            self.branch_on_object_flags(
                Condition::Zero,
                scratch,
                self.runtime.layout.object_flag_is_htmldda,
                if_true,
            );
            self.masm.jump(if_false);
            self.masm.bind(not_object);
        } else {
            self.masm
                .branch_extracted_high16(Condition::Equal, scratch, value::OBJECT_TAG, if_true);
        }
        self.masm
            .branch_extracted_high16(Condition::NotEqual, scratch, value::STRING_TAG, not_string);
        self.emit_unbox_cell(scratch, value);
        self.masm.load32(
            scratch,
            &Address::new(scratch, self.runtime.layout.primitive_string_length as i32),
        );
        self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, if_true);
        self.masm.jump(if_false);
        self.masm.bind(not_string);
        let not_big_int = self.masm.new_label();
        self.masm
            .branch_extracted_high16(Condition::NotEqual, scratch, value::BIGINT_TAG, not_big_int);
        self.emit_unbox_cell(scratch, value);
        self.masm.branch8_memory_imm(
            Condition::Equal,
            &Address::new(scratch, self.runtime.layout.big_int_is_zero as i32),
            0,
            if_true,
        );
        self.masm.jump(if_false);
        self.masm.bind(not_big_int);
        // NB: What remains is a symbol (always truthy) or a double other than
        //     NaN (falsy only for +0 and -0). A symbol's tag passes this test.
        self.masm.branch_test64(Condition::NonZero, value, !(1 << 63), if_true);
        self.masm.jump(if_false);
    }

    /// Compare the tag for equality or inequality. Callers that need the extracted tag must use
    /// `extract_and_branch_on_tag`, since this may leave `temp` unchanged.
    pub(super) fn branch_on_tag(&mut self, condition: Condition, value: Gpr, tag: u16, temp: Gpr, target: Label) {
        const { assert!(value::TAG_SHIFT == 48) };
        if matches!(tag, value::NULL_TAG | value::UNDEFINED_TAG) {
            // These tags have no payload. Compare the whole value directly.
            self.masm
                .branch64_imm(condition, value, value::tagged(tag) as i64, target);
        } else if tag & value::CELL_TAG_BITS == value::CELL_TAG_BITS {
            self.masm.branch_high16(condition, value, tag, temp, target);
        } else {
            // NB: The values that are neither doubles nor cells, and NaN, have only zeros between their tag and the low
            //     32 bits. Those 32 bits make an immediate that x86-64 decodes fast, other than the tag alone.
            self.masm
                .branch_high32(condition, value, u32::from(tag) << 16, temp, target);
        }
    }

    /// Puts the tag of `value` in `dst`, which may be `value`, for `branch_on_extracted_tag()` and
    /// `branch_on_base_tag_bits()`.
    pub(super) fn extract_tag(&mut self, dst: Gpr, value: Gpr) {
        // OPTIMIZATION: With their sign, the tags of all cells are small negative immediates.
        self.masm.sar64_imm(dst, value, value::TAG_SHIFT);
    }

    /// Branches to `target` where `extracted`, a tag from `extract_tag()`, compares to `tag` by `condition` (`Equal` or
    /// `NotEqual`).
    pub(super) fn branch_on_extracted_tag(&mut self, condition: Condition, extracted: Gpr, tag: u16, target: Label) {
        self.masm
            .branch32_imm(condition, extracted, i32::from(tag.cast_signed()), target);
    }

    /// Branches to `target` if `extracted`, a tag from `extract_tag()`, has all the bits of `BASE_TAG` (`Equal`), like
    /// NaN and every value that is not a double, or lacks one of them (`NotEqual`). Clobbers `extracted`.
    pub(super) fn branch_on_base_tag_bits(&mut self, condition: Condition, extracted: Gpr, target: Label) {
        // OPTIMIZATION: Setting all the other bits makes this a comparison with -1, a small immediate.
        self.masm.or32_imm(extracted, extracted, !u32::from(value::BASE_TAG));
        self.masm.branch32_imm(condition, extracted, -1, target);
    }

    /// Branches to `target` where the tag of `value` compares to `tag` by
    /// `condition` (`Equal` or `NotEqual`). Leaves the tag in `temp`, which
    /// may be `value`, like `extract_tag()`.
    pub(super) fn extract_and_branch_on_tag(
        &mut self,
        condition: Condition,
        value: Gpr,
        tag: u16,
        temp: Gpr,
        target: Label,
    ) {
        self.extract_tag(temp, value);
        self.branch_on_extracted_tag(condition, temp, tag, target);
    }

    /// Branches to `target` if `value` is undefined or null for the condition `Equal`, or unless it is for `NotEqual`.
    pub(super) fn branch_on_nullish(&mut self, condition: Condition, value: Gpr, target: Label) {
        const { assert!(value::UNDEFINED_TAG + 1 == value::NULL_TAG && value::NULL_TAG == i16::MAX as u16) };
        // NB: As signed numbers, undefined and null are greater than all other values.
        let condition = match condition {
            Condition::Equal => Condition::GreaterThanOrEqual,
            Condition::NotEqual => Condition::LessThan,
            _ => unreachable!("a value is nullish or not"),
        };
        self.masm
            .branch64_imm(condition, value, value::UNDEFINED as i64, target);
    }

    /// Boxes a double the way `JS::Value(double)` does: as an int32 if it is
    /// one (but not -0), and with NaN canonicalized.
    pub(super) fn box_number(&mut self, dst: Gpr, number: Fpr) {
        let (not_int32, nan, done) = (self.masm.new_label(), self.masm.new_label(), self.masm.new_label());
        self.masm
            .branch_convert_double_to_int32_or_nan(dst, number, not_int32, nan);
        self.masm.xor64_imm_of_u48(dst, dst, value::tagged(value::INT32_TAG));
        self.masm.jump(done);
        self.masm.bind(nan);
        self.masm.move_imm64(dst, value::CANONICAL_NAN);
        self.masm.jump(done);
        self.masm.bind(not_int32);
        self.masm.move_double_to_gpr(dst, number);
        self.masm.bind(done);
    }

    /// Branches to `fail` unless input `index` of `node` has `tag`, which
    /// takes no code if the graph knows that it does.
    pub(super) fn branch_unless_input_has_tag(&mut self, node: NodeId, index: usize, tag: u16, fail: Label) {
        if self.graph.known_input_tag(node, index) != Some(tag) {
            let (value, scratch) = (self.input(node, index), self.pinned.scratch);
            self.branch_on_tag(Condition::NotEqual, value, tag, scratch, fail);
        }
    }

    /// Branches to `fail` unless input `index` of `node` is an object; puts
    /// the object's address in `dst` otherwise.
    pub(super) fn unbox_object_input_or_branch(&mut self, dst: Gpr, node: NodeId, index: usize, fail: Label) {
        self.branch_unless_input_has_tag(node, index, value::OBJECT_TAG, fail);
        // OPTIMIZATION: The code embeds the address of an object it embeds.
        let constant = self.graph.constant_value(self.graph.node(node).inputs[index]);
        if let Some(cell) = constant.and_then(|value| self.cell_encoding.cell_of_value(value)) {
            self.move_cell(dst, cell);
            return;
        }
        self.emit_unbox_cell(dst, self.input(node, index));
    }

    /// Branches to `fail` unless `value` is an object; puts the object's
    /// address in `dst` otherwise.
    pub(super) fn unbox_object_or_branch(&mut self, dst: Gpr, value: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, fail);
        self.emit_unbox_cell(dst, value);
    }
}
