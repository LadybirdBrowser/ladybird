/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the ops on strings (equality, lengths, code units, single
//! character strings), of `typeof`, and of the tests of which builtin a
//! function is.

use super::Codegen;
use super::ComparisonUse;
use super::allocation::{stored_fields_fit, template_fields};
use super::call::NewMemory;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::ir::Builtin;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypeofKind;
use crate::ir::value;
use crate::snapshot::Intrinsic;

enum StringRead {
    Unit,
    Point { length: Gpr, lead: Gpr },
    Iterator { fallback: Label },
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Deferred strings use the storage word for their parts until they resolve.
    pub(in crate::codegen) fn branch_if_string_is_deferred(&mut self, string: Gpr, slow: Label) {
        let layout = self.runtime.layout;
        self.masm.branch_test8_memory(
            Condition::NonZero,
            &Address::new(string, layout.primitive_string_is_interned as i32),
            layout.primitive_string_deferred_kind_mask,
            slow,
        );
    }

    /// Map an inline ASCII word and return the input for unchanged text.
    /// A changed word probes the same cache as short concatenations.
    /// Keep the boxed receiver in the second argument register so the
    /// runtime can handle every miss, including deferred strings.
    pub(super) fn emit_short_ascii_case(&mut self, node: NodeId, uppercase: bool, helper: u64) {
        let layout = self.runtime.layout;
        let done = self.masm.new_label();
        let fallback = self.masm.new_label();
        let changed = self.masm.new_label();
        let receiver = M::ARGUMENT_GPRS[1];
        // A CallIntrinsic clobbers the argument registers on all targets.
        let word = M::ARGUMENT_GPRS[0];
        let first = M::ARGUMENT_GPRS[2];
        let last = M::ARGUMENT_GPRS[3];
        let result = self.output(node);
        self.emit_unbox_cell(word, receiver);
        self.masm.branch32_memory_imm(
            Condition::AboveOrEqual,
            &Address::new(word, layout.primitive_string_length as i32),
            size_of::<usize>() as i32,
            fallback,
        );
        self.branch_if_string_is_deferred(word, fallback);
        self.masm
            .load64(word, &Address::new(word, layout.primitive_string_storage as i32));
        let mask = ak::STATIC_STRING_TAG | ak::SHORT_UTF16_FLAG | ak::SHORT_LATIN1_FLAG;
        self.masm.and32_imm(first, word, mask as u32);
        self.masm
            .branch32_imm(Condition::NotEqual, first, ak::SHORT_STRING_FLAG as i32, fallback);

        // Like AK's change_short_ascii_case(). No byte can carry into its
        // neighbor. The two high bits differ exactly for letters to flip.
        let start = if uppercase { b'a' } else { b'A' };
        let threshold = |byte: u8| i64::from_ne_bytes([0x80 - byte; 8]);
        self.masm.add64_imm(first, word, threshold(start));
        self.masm.add64_imm(last, word, threshold(start + 26));
        self.masm.xor64(first, first, last);
        self.masm.and64_imm(first, first, 0x8080_8080_8080_8080);
        self.masm.branch_test64(Condition::NonZero, first, u64::MAX, changed);
        self.masm.move64(result, receiver);
        self.masm.jump(done);
        self.masm.bind(changed);
        self.masm.shr64_imm(first, first, 2);
        self.masm.xor64(word, word, first);
        // Single ASCII characters have their own cache.
        if layout.single_latin1_character_strings != 0 {
            let multiple = self.masm.new_label();
            self.masm.and32_imm(first, word, ak::SHORT_STRING_LENGTH_MASK as u32);
            self.masm
                .branch32_imm(Condition::NotEqual, first, 1 << ak::SHORT_STRING_LENGTH_SHIFT, multiple);
            self.masm.shr64_imm(first, word, 8);
            self.masm.and32_imm(first, first, 0x7f);
            self.load_single_character_string(first, result);
            self.masm.jump(done);
            self.masm.bind(multiple);
        }
        let miss = self.masm.new_label();
        self.emit_cached_fly_string(node, [word, first, last], miss, done);
        // Keep the mapped word on a cache miss. The runtime can use
        // it directly without converting the input again.
        self.masm.bind(miss);
        self.masm.move64(receiver, word);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(self.runtime.short_string_cache_miss);
        self.masm.jump(done);
        self.masm.bind(fallback);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(helper);
        self.masm.bind(done);
    }

    /// Strings with the same bits are equal. Other strings are unequal if both
    /// are interned or if their lengths differ. Compare short strings by their
    /// storage words. For longer strings, check for shared storage or a mismatch
    /// in the first word before calling out. With `check_rhs`, input 1 need
    /// not be a string. Input 0 is known to be interned if `lhs_is_interned`.
    pub(in crate::codegen) fn emit_strings_equal(
        &mut self,
        node: NodeId,
        equal: bool,
        check_rhs: bool,
        lhs_is_interned: bool,
    ) {
        let (lhs, rhs, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let left = self.temp(node, 0);
        let right = self.temp(node, 1);
        let (comparison_use, if_true, if_false) = self.comparison_use();
        let (same, different) = if equal {
            (if_true, if_false)
        } else {
            (if_false, if_true)
        };
        let slow = self.masm.new_label();
        self.masm.branch64(Condition::Equal, lhs, rhs, same);
        if check_rhs {
            self.branch_on_tag(Condition::NotEqual, rhs, value::STRING_TAG, right, different);
        }
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let is_interned = layout.primitive_string_is_interned as i32;
        let interned_mask = layout.primitive_string_interned_mask;
        let contents = self.masm.new_label();
        if !lhs_is_interned {
            self.emit_unbox_cell(left, lhs);
        }
        self.emit_unbox_cell(right, rhs);
        if !lhs_is_interned {
            self.masm.branch_test8_memory(
                Condition::Zero,
                &Address::new(left, is_interned),
                interned_mask,
                contents,
            );
        }
        self.masm.branch_test8_memory(
            Condition::NonZero,
            &Address::new(right, is_interned),
            interned_mask,
            different,
        );

        self.masm.bind(contents);
        if lhs_is_interned {
            self.emit_unbox_cell(left, lhs);
        }
        // NB: Deferred strings know their lengths too, so this comes before the calls for them.
        let length = layout.primitive_string_length as i32;
        self.masm.load32(scratch, &Address::new(left, length));
        self.masm
            .branch32_memory(Condition::NotEqual, &Address::new(right, length), scratch, different);
        // NB: Interned strings are never deferred.
        if !lhs_is_interned {
            self.branch_if_string_is_deferred(left, slow);
        }
        self.branch_if_string_is_deferred(right, slow);
        let long = self.masm.new_label();
        let storage = layout.primitive_string_storage as i32;
        let short_flag = u32::from(layout.utf16_short_string_flag);
        self.masm.load64(left, &Address::new(left, storage));
        self.masm.load64(right, &Address::new(right, storage));
        self.masm.branch_test32(Condition::Zero, left, short_flag, long);
        self.masm.branch_test32(Condition::Zero, right, short_flag, slow);
        self.masm.branch64(Condition::NotEqual, left, right, different);
        match comparison_use {
            ComparisonUse::Value { done } => {
                self.masm.bind(same);
                self.masm.move_imm64(output, u64::from(equal));
                self.masm.jump(done);
            }
            ComparisonUse::Branch { .. } => self.masm.jump(same),
        }

        // Only nonzero words without the short flag are pointers.
        self.masm.bind(long);
        self.masm.branch64_imm(Condition::Equal, left, 0, slow);
        self.masm.branch64(Condition::Equal, left, right, same);
        self.masm.branch64_imm(Condition::Equal, right, 0, slow);
        self.masm.branch_test32(Condition::NonZero, right, short_flag, slow);

        // Compare four bytes only for two Latin-1 strings with at least four code units each.
        self.masm.branch32_imm(Condition::Below, scratch, 4, slow);
        for data in [left, right] {
            self.masm
                .load32(scratch, &Address::new(data, layout.utf16_string_data_flags as i32));
            self.masm.branch_test32(
                Condition::NonZero,
                scratch,
                layout.utf16_string_data_has_utf16_storage,
                slow,
            );
        }
        let bytes = layout.utf16_string_data_storage as i32;
        self.masm.load32(scratch, &Address::new(left, bytes));
        self.masm
            .branch32_memory(Condition::Equal, &Address::new(right, bytes), scratch, slow);
        match comparison_use {
            ComparisonUse::Value { done } => {
                self.masm.bind(different);
                self.masm.move_imm64(output, u64::from(!equal));
                self.masm.bind(done);
            }
            ComparisonUse::Branch { if_true, if_false } => self.jump_to(if equal { if_false } else { if_true }),
        }
        self.deferred_equality_calls.push((node, slow, comparison_use));
    }

    /// `StringEqualsValue` where string 0 is the short string with the storage word `short_string`: compares the length
    /// and the storage word of value 1 to constants.
    pub(in crate::codegen) fn emit_short_string_equals_value(&mut self, node: NodeId, equal: bool, short_string: u64) {
        let (lhs, rhs, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let string = self.temp(node, 0);
        let (comparison_use, if_true, if_false) = self.comparison_use();
        let (same, different) = if equal {
            (if_true, if_false)
        } else {
            (if_false, if_true)
        };
        let slow = self.masm.new_label();
        let layout = self.runtime.layout;
        self.masm.branch64(Condition::Equal, lhs, rhs, same);
        self.branch_on_tag(Condition::NotEqual, rhs, value::STRING_TAG, string, different);
        self.emit_unbox_cell(string, rhs);
        let length = (short_string & ak::SHORT_STRING_LENGTH_MASK as u64) >> layout.utf16_short_string_length_shift;
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(string, layout.primitive_string_length as i32),
            length as i32,
            different,
        );
        self.branch_if_string_is_deferred(string, slow);
        self.masm
            .load64(string, &Address::new(string, layout.primitive_string_storage as i32));
        self.masm
            .branch64_imm(Condition::Equal, string, short_string.cast_signed(), same);
        // Short strings with other words are different. The runtime compares the others.
        self.masm
            .branch_test32(Condition::Zero, string, u32::from(layout.utf16_short_string_flag), slow);
        match comparison_use {
            ComparisonUse::Value { done } => {
                self.masm.bind(different);
                self.masm.move_imm64(output, u64::from(!equal));
                self.masm.jump(done);
                self.masm.bind(same);
                self.masm.move_imm64(output, u64::from(equal));
                self.masm.bind(done);
            }
            ComparisonUse::Branch { if_true, if_false } => self.jump_to(if equal { if_false } else { if_true }),
        }
        self.deferred_equality_calls.push((node, slow, comparison_use));
    }

    /// Object.is of unchanged values needs only a bit comparison. Different objects and
    /// different int32s can never compare equal. Other pairs may need value comparisons,
    /// including numbers represented as both an int32 and a double.
    pub(super) fn emit_same_value(&mut self, node: NodeId) {
        let (lhs, rhs, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let scratch = self.pinned.scratch;
        let (comparison_use, equal, different) = self.comparison_use();
        let slow = self.masm.new_label();

        self.masm.branch64(Condition::Equal, lhs, rhs, equal);
        self.extract_and_branch_on_tag(Condition::Equal, lhs, value::OBJECT_TAG, scratch, different);
        self.branch_on_extracted_tag(Condition::NotEqual, scratch, value::INT32_TAG, slow);
        self.branch_on_tag(Condition::NotEqual, rhs, value::INT32_TAG, scratch, slow);
        match comparison_use {
            ComparisonUse::Value { done } => {
                self.masm.bind(different);
                self.masm.move_imm64(output, 0);
                self.masm.jump(done);
                self.masm.bind(equal);
                self.masm.move_imm64(output, 1);
                self.masm.bind(done);
            }
            ComparisonUse::Branch { if_false, .. } => self.jump_to(if_false),
        }
        self.deferred_equality_calls.push((node, slow, comparison_use));
    }

    pub(super) fn emit_deferred_equality_calls(&mut self) {
        for (node, slow, comparison_use) in self.deferred_equality_calls.take() {
            self.annotate(super::CodeAnnotation::Deferred(node));
            self.masm.bind(slow);
            match self.graph.node(node).op {
                // Loosely equal strings are strictly equal too.
                Op::StringsEqual { equal } | Op::StringEqualsValue { equal, .. } => {
                    self.emit_comparison_call(node, self.runtime.strictly_equals, !equal);
                }
                _ => self.emit_same_value_call(node),
            }
            match comparison_use {
                ComparisonUse::Value { done } => self.masm.jump(done),
                ComparisonUse::Branch { if_true, if_false } => {
                    let (output, if_true, if_false) = (self.output(node), self.label(if_true), self.label(if_false));
                    self.masm.branch_test64(Condition::NonZero, output, 1, if_true);
                    self.masm.jump(if_false);
                }
            }
        }
    }

    /// SameValue cannot run JavaScript or collect.
    fn emit_same_value_call(&mut self, node: NodeId) {
        let output = self.output(node);
        let saved = self.registers_live_across_call(node);
        self.emit_save_across_call(node, &saved);
        // Either input may be in an argument register.
        let args = M::ARGUMENT_GPRS;
        self.masm.move64(self.pinned.scratch, self.input(node, 1));
        self.masm.move64(args[2], self.input(node, 0));
        self.masm.move64(args[3], self.pinned.scratch);
        self.masm.move64(args[0], self.pinned.vm);
        self.masm.move_imm64(args[1], value::UNDEFINED);
        let helper = (self.runtime.helper_calls.0)(crate::snapshot::Intrinsic::ObjectIs);
        self.masm.call_absolute(helper);
        self.masm.move32(output, M::RETURN_GPRS[0]);
        self.emit_restore_after_call(node, &saved);
    }

    /// Strict equality cannot run JavaScript or collect.
    pub(super) fn emit_comparison_call(&mut self, node: NodeId, helper: u64, invert: bool) {
        let output = self.output(node);
        let saved = self.registers_live_across_call(node);
        self.emit_save_across_call(node, &saved);
        // Either input may be in an argument register.
        let args = M::ARGUMENT_GPRS;
        self.masm.move64(self.pinned.scratch, self.input(node, 1));
        self.masm.move64(args[0], self.input(node, 0));
        self.masm.move64(args[1], self.pinned.scratch);
        self.masm.call_absolute(helper);
        if invert {
            self.masm.xor32_imm(output, M::RETURN_GPRS[0], 1);
        } else {
            self.masm.move32(output, M::RETURN_GPRS[0]);
        }
        self.emit_restore_after_call(node, &saved);
    }

    /// On UTF-16 storage, codePointAt needs the address to read the next
    /// unit. Share one decoder between the different kinds of storage.
    fn emit_wide_unit(&mut self, output: Gpr, unit: &Address, decode: Option<Label>, done: Label) {
        if let Some(decode) = decode {
            self.masm.load_effective_address(output, unit);
            self.masm.jump(decode);
        } else {
            self.masm.load16(output, unit);
            self.masm.jump(done);
        }
    }

    fn emit_code_point_at_address(&mut self, output: Gpr, lead: Gpr, index: Gpr, length: Gpr, done: Label) {
        let single = self.masm.new_label();
        let scratch = self.pinned.scratch;
        self.masm.load16(lead, &Address::new(output, 0));
        self.masm.shr32_imm(scratch, lead, 10);
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, 0xd800 >> 10, single);

        // A substring can end between the two units. Use the length and
        // index in the substring even though the address is in its source.
        self.masm.add32_imm(scratch, index, 1);
        self.masm.branch32(Condition::AboveOrEqual, scratch, length, single);
        self.masm.load16(output, &Address::new(output, 2));
        self.masm.shr32_imm(scratch, output, 10);
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, 0xdc00 >> 10, single);

        // NB: (lead - 0xd800) * 0x400 + (trail - 0xdc00) + 0x10000.
        const PAIR_BIAS: i32 = 0x10000 - (0xd800 << 10) - 0xdc00;
        self.masm.shl32_imm(lead, lead, 10);
        self.masm.add32(output, output, lead);
        self.masm.add32_imm(output, output, PAIR_BIAS);
        self.masm.jump(done);
        self.masm.bind(single);
        self.masm.move32(output, lead);
    }

    /// Read from long string data, adding a substring offset when needed.
    /// The original operands stay live in case the caller still needs them.
    fn emit_long_string_unit(
        &mut self,
        data: Gpr,
        index: Gpr,
        substring: Option<Gpr>,
        decode: Option<Label>,
        done: Label,
    ) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let wide = self.masm.new_label();
        self.masm
            .load32(scratch, &Address::new(data, layout.utf16_string_data_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            layout.utf16_string_data_has_utf16_storage,
            wide,
        );
        let address = |this: &mut Self, scale| {
            let index = if let Some(substring) = substring {
                this.masm
                    .load32(scratch, &Address::new(substring, layout.substring_start as i32));
                this.masm.add32(scratch, scratch, index);
                scratch
            } else {
                index
            };
            M::address_with_extended_index32(data, index, scale, layout.utf16_string_data_storage as i32)
        };
        let narrow_unit = address(self, Scale::One);
        self.masm.load8(data, &narrow_unit);
        self.masm.jump(done);
        self.masm.bind(wide);
        let wide_unit = address(self, Scale::Two);
        self.emit_wide_unit(data, &wide_unit, decode, done);
    }

    /// Load a code unit at an index in bounds. If the storage is deferred,
    /// branch to the helper or return -1 for a caller that tests the result.
    fn emit_string_read(&mut self, string: Gpr, index: Gpr, code_unit: Gpr, read: StringRead) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let inline = self.masm.new_label();
        let short = self.masm.new_label();
        let long = self.masm.new_label();
        let done = self.masm.new_label();
        let fallback = match read {
            StringRead::Iterator { fallback } => fallback,
            _ => self.masm.new_label(),
        };
        let decode = matches!(read, StringRead::Point { .. }).then(|| self.masm.new_label());
        let return_miss = !matches!(read, StringRead::Iterator { .. });
        let read_substring = return_miss && layout.primitive_string_deferred_kind_substring != 0;
        let deferred = if read_substring {
            self.masm.new_label()
        } else {
            fallback
        };
        let storage = layout.primitive_string_storage as i32;
        self.masm.load8(
            scratch,
            &Address::new(string, layout.primitive_string_is_interned as i32),
        );
        self.masm
            .and32_imm(scratch, scratch, u32::from(layout.primitive_string_deferred_kind_mask));
        self.masm.branch32_imm(
            Condition::AboveOrEqual,
            scratch,
            i32::from(layout.primitive_string_deferred_kind_inline),
            inline,
        );
        self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, deferred);
        self.masm.load64(code_unit, &Address::new(string, storage));
        self.masm.branch_test64(Condition::Zero, code_unit, u64::MAX, fallback);
        if layout.utf16_static_string_data == 0 {
            // NB: Without the table of static strings, their characters are not readable.
            self.masm.and32_imm(scratch, code_unit, 0xFF);
            self.masm.branch32_imm(
                Condition::Equal,
                scratch,
                i32::from(layout.utf16_static_string_tag),
                fallback,
            );
        }
        self.masm.branch_test32(
            Condition::NonZero,
            code_unit,
            u32::from(layout.utf16_short_string_flag),
            short,
        );

        // `code_unit` points at the string's data.
        self.masm.bind(long);
        self.emit_long_string_unit(code_unit, index, None, decode, done);

        // Inline strings of either width store the characters at the same offset.
        self.masm.bind(inline);
        let inline_wide = self.masm.new_label();
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.primitive_string_deferred_kind_inline_utf16),
            inline_wide,
        );
        let offset = layout.primitive_string_inline_storage as i32;
        let unit = M::address_with_extended_index32(string, index, Scale::One, offset);
        self.masm.load8(code_unit, &unit);
        self.masm.jump(done);
        self.masm.bind(inline_wide);
        let unit = M::address_with_extended_index32(string, index, Scale::Two, offset);
        self.emit_wide_unit(code_unit, &unit, decode, done);

        // The data of static strings is in the table of static strings, at the offset in 8-byte words above their tag
        // byte, with the layout of the data of a long string. Without the table, no static string is readable.
        self.masm.bind(short);
        if layout.utf16_static_string_data != 0 {
            let not_static = self.masm.new_label();
            self.masm.and32_imm(scratch, code_unit, 0xFF);
            self.masm.branch32_imm(
                Condition::NotEqual,
                scratch,
                i32::from(layout.utf16_static_string_tag),
                not_static,
            );
            self.masm
                .shr64_imm(code_unit, code_unit, ak::STATIC_STRING_OFFSET_SHIFT as u8);
            self.masm.shl64_imm(code_unit, code_unit, 3);
            self.masm.move_imm64(scratch, layout.utf16_static_string_data);
            self.masm.add64(code_unit, code_unit, scratch);
            self.masm.jump(long);
            self.masm.bind(not_static);
        }

        // A short string holds its first unit at the next aligned byte or u16 after the tag.
        let short_wide = self.masm.new_label();
        self.masm
            .branch_test32(Condition::NonZero, code_unit, ak::SHORT_UTF16_FLAG as u32, short_wide);
        let unit = M::address_with_extended_index32(string, index, Scale::One, storage + 1);
        self.masm.load8(code_unit, &unit);
        self.masm.jump(done);
        self.masm.bind(short_wide);
        let unit = M::address_with_extended_index32(string, index, Scale::Two, storage + 2);
        self.emit_wide_unit(code_unit, &unit, decode, done);
        if return_miss {
            if read_substring {
                // A substring of a long flat string reads the same data at
                // an offset. Check the source before treating it as a data
                // pointer. Other representations still use the helper.
                self.masm.bind(deferred);
                self.masm.branch32_imm(
                    Condition::NotEqual,
                    scratch,
                    i32::from(layout.primitive_string_deferred_kind_substring),
                    fallback,
                );
                self.emit_load_compressed_cell(code_unit, &Address::new(string, layout.substring_source as i32));
                self.masm.load8(
                    scratch,
                    &Address::new(code_unit, layout.primitive_string_is_interned as i32),
                );
                self.masm.branch_test32(
                    Condition::NonZero,
                    scratch,
                    u32::from(layout.primitive_string_deferred_kind_mask),
                    fallback,
                );
                self.masm.load64(code_unit, &Address::new(code_unit, storage));
                self.masm.branch_test64(Condition::Zero, code_unit, u64::MAX, fallback);
                self.masm.branch_test32(
                    Condition::NonZero,
                    code_unit,
                    u32::from(layout.utf16_short_string_flag),
                    fallback,
                );
                self.emit_long_string_unit(code_unit, index, Some(string), decode, done);
            }
            self.masm.bind(fallback);
            self.masm.move_imm32(code_unit, u32::MAX);
        }
        if let (StringRead::Point { length, lead }, Some(decode)) = (read, decode) {
            self.masm.jump(done);
            self.masm.bind(decode);
            self.emit_code_point_at_address(code_unit, lead, index, length, done);
        }
        self.masm.bind(done);
    }

    /// Jumps to `yes` if `value` is the function object of `builtin`, like
    /// `validate_builtin` checks it. Other values branch to `no` or fall through.
    pub(super) fn emit_builtin_test(&mut self, node: NodeId, value: Gpr, builtin: Builtin, yes: Label, no: Label) {
        let function = self.temp(node, 0);
        let layout = self.runtime.layout;
        self.unbox_object_or_branch(function, value, no);
        self.branch_on_object_flags(Condition::Zero, function, self.runtime.object_flag_is_function, no);
        // The builtin byte reserves zero for functions without a builtin.
        const { assert!(Builtin::ALL.len() <= u8::MAX as usize) };
        self.masm.branch8_memory_imm(
            Condition::Equal,
            &Address::new(function, layout.function_object_builtin as i32),
            builtin as u8 + 1,
            yes,
        );
    }

    /// `StringLength`: the length of a string.
    pub(super) fn emit_string_length(&mut self, node: NodeId) {
        let (string, output) = (self.input(node, 0), self.output(node));
        self.masm.load32(
            output,
            &Address::new(string, self.runtime.layout.primitive_string_length as i32),
        );
    }

    /// The indexed unit or code point, or -1 when the caller must read it another way.
    pub(super) fn emit_string_read_node(&mut self, node: NodeId) {
        let (string, index, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let read = if matches!(self.graph.node(node).op, Op::LoadStringCodePoint) {
            StringRead::Point {
                length: self.input(node, 2),
                lead: self.temp(node, 0),
            }
        } else {
            StringRead::Unit
        };
        self.emit_string_read(string, index, output, read);
    }

    fn substring_stored_fields(&self) -> [(u32, u32); 3] {
        let layout = self.runtime.layout;
        [
            (layout.primitive_string_length, 4),
            (layout.substring_source, 4),
            (layout.substring_start, 4),
        ]
    }

    pub(super) fn can_allocate_substring(&self, node: NodeId) -> bool {
        let info = self.runtime.substring_allocation;
        // Don't emit a range check and allocation that can never succeed.
        let inputs = &self.graph.node(node).inputs;
        if self.graph.int32_constant(inputs[1]).is_some_and(|start| start < 0)
            || self
                .graph
                .int32_constant(inputs[2])
                .is_some_and(|end| end <= info.inline_capacity as i32)
        {
            return false;
        }
        let bytes = 8 * info.template.len() as u64;
        info.allocator != 0
            && bytes <= u64::from(info.cell_size)
            && stored_fields_fit(&self.substring_stored_fields(), bytes)
    }

    /// The common non-negative range of slice, substring and substr.
    /// Keep the original three arguments until we have the cell, so
    /// any miss can still use the ordinary helper.
    pub(super) fn emit_substring(&mut self, method: Intrinsic, helper: u64) -> Result<(), CompileFailure> {
        let layout = self.runtime.layout;
        let info = self.runtime.substring_allocation;
        let fallback = self.masm.new_label();
        let done = self.masm.new_label();
        let receiver = M::ARGUMENT_GPRS[1];
        let start = M::ARGUMENT_GPRS[2];
        let end = M::ARGUMENT_GPRS[3];
        let cell = M::ARGUMENT_GPRS[0];
        let length = M::ARGUMENT_GPRS[4];
        let other = M::ARGUMENT_GPRS[5];

        self.emit_unbox_cell(cell, receiver);
        self.masm
            .load32(other, &Address::new(cell, layout.primitive_string_length as i32));
        // The unsigned check rejects negative starts too. Clamp before
        // subtracting so even a missing end (INT32_MAX) cannot overflow.
        self.masm.branch32(Condition::AboveOrEqual, start, other, fallback);
        if method == Intrinsic::StringPrototypeSubstr {
            self.masm.sub32(length, other, start);
            self.masm
                .select32(Condition::LessThan, length, end, length, length, end);
        } else {
            self.masm.branch32(Condition::LessThanOrEqual, end, start, fallback);
            self.masm.select32(Condition::LessThan, other, end, length, other, end);
            self.masm.sub32(length, length, start);
        }
        let partial = self.masm.new_label();
        self.masm.branch32(Condition::NotEqual, length, other, partial);
        self.masm.move64(M::RETURN_GPRS[0], receiver);
        self.masm.jump(done);
        self.masm.bind(partial);
        self.masm.branch32_imm(
            Condition::LessThanOrEqual,
            length,
            info.inline_capacity as i32,
            fallback,
        );
        self.branch_if_string_is_deferred(cell, fallback);

        self.emit_check_heap_threshold(info.cell_size, cell, other, fallback);
        let substring = self.emit_pop_free_list(info.allocator, cell, other, fallback);
        self.emit_count_allocation(info.cell_size, other, false);

        let mut fields = self.spare_fields.take();
        template_fields(
            &self.snapshot[info.template],
            &self.snapshot[info.template_slots],
            &self.substring_stored_fields(),
            &mut fields,
        )?;
        self.emit_constant_fields(NewMemory::Cell(substring), other, &mut fields)?;
        self.spare_fields = fields;
        self.masm
            .store32(&substring.at(layout.primitive_string_length as i32), length);
        self.masm.store32(&substring.at(layout.substring_start as i32), start);
        self.emit_store_compressed_cell(&substring.at(layout.substring_source as i32), receiver, other);
        self.box_cell_with_tag(M::RETURN_GPRS[0], cell, value::STRING_TAG);
        self.masm.jump(done);

        self.masm.bind(fallback);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(helper);
        self.masm.bind(done);
        Ok(())
    }

    /// Advance a String iterator over a cached character without calling
    /// out of the loop. Leave the receiver and its position intact until
    /// we know we can return the character.
    pub(super) fn emit_string_iterator_step(&mut self, node: NodeId, helper: u64) {
        let layout = self.runtime.layout;
        let fallback = self.masm.new_label();
        let done = self.masm.new_label();
        let receiver = M::ARGUMENT_GPRS[1];
        let iterator = M::ARGUMENT_GPRS[0];
        let string = M::ARGUMENT_GPRS[2];
        let position = M::ARGUMENT_GPRS[3];
        let scratch = self.pinned.scratch;
        self.extract_and_branch_on_tag(Condition::NotEqual, receiver, value::OBJECT_TAG, scratch, fallback);
        self.emit_unbox_cell(iterator, receiver);
        self.emit_load_class(scratch, iterator);
        self.masm.branch64_imm(
            Condition::NotEqual,
            scratch,
            layout.string_iterator_class as i64,
            fallback,
        );
        self.emit_load_compressed_cell(string, &Address::new(iterator, layout.string_iterator_string as i32));
        self.masm.load32(
            position,
            &Address::new(iterator, layout.string_iterator_position as i32),
        );
        self.masm.branch32_memory(
            Condition::BelowOrEqual,
            &Address::new(string, layout.primitive_string_length as i32),
            position,
            fallback,
        );

        let unit = iterator;
        self.emit_string_read(string, position, unit, StringRead::Iterator { fallback });
        let advance = self.masm.new_label();
        let wide = if layout.fly_string_cache != 0 {
            self.masm.new_label()
        } else {
            fallback
        };
        self.masm.branch32_imm(Condition::AboveOrEqual, unit, 256, wide);
        self.load_single_character_string(unit, self.output(node));

        self.masm.bind(advance);
        let iterator = string;
        self.emit_unbox_cell(iterator, receiver);
        self.masm.add32_imm(position, position, 1);
        self.masm.store32(
            &StoreAddress::without_cells(Address::new(iterator, layout.string_iterator_position as i32)),
            position,
        );
        self.masm.jump(done);

        if layout.fly_string_cache != 0 {
            self.masm.bind(wide);
            // NB: A lead surrogate may start a two-unit character.
            self.masm.and32_imm(string, unit, 0xfc00);
            self.masm.branch32_imm(Condition::Equal, string, 0xd800, fallback);
            self.emit_cached_wide_character(node, unit, string, fallback, advance);
        }

        self.masm.bind(fallback);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(helper);
        self.masm.bind(done);
    }

    /// Keep the unit in the helper's argument register for a cache miss.
    pub(super) fn emit_wide_character_string(&mut self, node: NodeId, helper: u64) {
        let unit = M::ARGUMENT_GPRS[0];
        let temp = M::ARGUMENT_GPRS[2];
        let miss = self.masm.new_label();
        let hit = self.masm.new_label();
        self.masm.move64(unit, M::ARGUMENT_GPRS[1]);
        self.emit_cached_wide_character(node, unit, temp, miss, hit);
        self.masm.bind(miss);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(helper);
        self.masm.bind(hit);
    }

    /// Look up the inline word for a non-Latin-1 code unit in the same
    /// cache as short concatenations. Like AK's Utf16String::from_short_wide,
    /// leave a padding byte between the tag and the aligned code unit.
    fn emit_cached_wide_character(&mut self, node: NodeId, unit: Gpr, temp: Gpr, miss: Label, hit: Label) {
        let tag = ak::SHORT_STRING_FLAG | ak::SHORT_UTF16_FLAG | (1 << ak::SHORT_STRING_LENGTH_SHIFT);
        self.masm.shl32_imm(unit, unit, 16);
        self.masm.or32_imm(unit, unit, tag as u32);
        self.emit_cached_fly_string(node, [unit, temp, self.pinned.scratch], miss, hit);
    }

    /// `SingleCharacterString`: the VM's string of a Latin-1 code unit.
    pub(super) fn emit_single_character_string(&mut self, node: NodeId) {
        self.load_single_character_string(self.input(node, 0), self.output(node));
    }

    fn load_single_character_string(&mut self, code_unit: Gpr, output: Gpr) {
        let scratch = self.pinned.scratch;
        self.masm
            .move_imm64(scratch, self.runtime.layout.single_latin1_character_strings);
        let string = M::address_with_extended_index32(scratch, code_unit, Scale::Eight, 0);
        self.masm.load64(output, &string);
        self.box_cell_with_tag(output, output, value::STRING_TAG);
    }

    /// `typeof` of input 0 of `node`, like `Value::typeof_()`: the VM's
    /// string for the kind of the value.
    pub(super) fn emit_typeof(&mut self, node: NodeId) {
        let scratch = self.pinned.scratch;
        let value = self.input(node, 0);
        let output = self.output(node);
        let strings = self.runtime.layout.typeof_strings;
        let done = self.masm.new_label();
        let object = self.masm.new_label();
        self.extract_and_branch_on_tag(Condition::Equal, value, value::OBJECT_TAG, scratch, object);
        let tags = [
            (value::STRING_TAG, strings.string),
            (value::UNDEFINED_TAG, strings.undefined),
            (value::BOOLEAN_TAG, strings.boolean),
            (value::INT32_TAG, strings.number),
            (value::NULL_TAG, strings.object),
            (value::SYMBOL_TAG, strings.symbol),
            (value::BIGINT_TAG, strings.bigint),
        ];
        for (tag, string) in tags {
            let next = self.masm.new_label();
            self.branch_on_extracted_tag(Condition::NotEqual, scratch, tag, next);
            self.move_value(output, string);
            self.masm.jump(done);
            self.masm.bind(next);
        }
        // Every other value is a double.
        self.move_value(output, strings.number);
        self.masm.jump(done);

        // Objects are "function" if they are callable, unless they are
        // `[[IsHTMLDDA]]` objects, which are "undefined".
        self.masm.bind(object);
        self.emit_unbox_cell(scratch, value);
        self.masm.load16(
            scratch,
            &Address::new(scratch, self.runtime.offsets.object_flags as i32),
        );
        let (not_htmldda, not_function) = (self.masm.new_label(), self.masm.new_label());
        if self.htmldda_objects_may_exist() {
            self.masm.branch_test32(
                Condition::Zero,
                scratch,
                u32::from(self.runtime.layout.object_flag_is_htmldda),
                not_htmldda,
            );
            self.move_value(output, strings.undefined);
            self.masm.jump(done);
        }
        self.masm.bind(not_htmldda);
        self.masm.branch_test32(
            Condition::Zero,
            scratch,
            u32::from(self.runtime.object_flag_is_function),
            not_function,
        );
        self.move_value(output, strings.function);
        self.masm.jump(done);
        self.masm.bind(not_function);
        self.move_value(output, strings.object);
        self.masm.bind(done);
    }

    /// Whether `typeof` of input 0 of `node` is the string of `kind` (or
    /// not, if not `equal`), without making the string.
    pub(super) fn emit_typeof_is(&mut self, node: NodeId, kind: TypeofKind, equal: bool) {
        let scratch = self.pinned.scratch;
        let value = self.input(node, 0);
        let output = self.output(node);
        let (comparison_use, if_true, if_false) = self.comparison_use();
        let (is, is_not) = if equal {
            (if_true, if_false)
        } else {
            (if_false, if_true)
        };
        let tag = match kind {
            TypeofKind::String => Some(value::STRING_TAG),
            TypeofKind::Symbol => Some(value::SYMBOL_TAG),
            TypeofKind::Bigint => Some(value::BIGINT_TAG),
            TypeofKind::Boolean => Some(value::BOOLEAN_TAG),
            TypeofKind::Undefined if !self.htmldda_objects_may_exist() => Some(value::UNDEFINED_TAG),
            _ => None,
        };
        if let Some(tag) = tag {
            self.branch_on_tag(Condition::Equal, value, tag, scratch, is);
        } else if kind == TypeofKind::Number {
            self.extract_tag(scratch, value);
            self.branch_on_extracted_tag(Condition::Equal, scratch, value::INT32_TAG, is);
            // NB: Canonical NaN has the tag bits other values have set.
            self.branch_on_extracted_tag(Condition::Equal, scratch, value::BASE_TAG, is);
            self.branch_on_base_tag_bits(Condition::NotEqual, scratch, is);
        } else {
            // Only test the non-object that can match. The object tag
            // check below already rejects every other non-object.
            match kind {
                TypeofKind::Undefined => self.branch_on_tag(Condition::Equal, value, value::UNDEFINED_TAG, scratch, is),
                TypeofKind::Object => self.branch_on_tag(Condition::Equal, value, value::NULL_TAG, scratch, is),
                _ => {}
            }
            self.unbox_object_or_branch(scratch, value, is_not);
            let htmldda = if self.htmldda_objects_may_exist() {
                self.runtime.layout.object_flag_is_htmldda
            } else {
                0
            };
            let function = self.runtime.object_flag_is_function;
            match kind {
                TypeofKind::Undefined => self.branch_on_object_flags(Condition::NonZero, scratch, htmldda, is),
                TypeofKind::Function => {
                    if htmldda != 0 {
                        self.branch_on_object_flags(Condition::NonZero, scratch, htmldda, is_not);
                    }
                    self.branch_on_object_flags(Condition::NonZero, scratch, function, is);
                }
                _ => self.branch_on_object_flags(Condition::Zero, scratch, htmldda | function, is),
            }
        }
        self.masm.jump(is_not);
        self.emit_comparison_result(comparison_use, output, if_true, if_false);
    }
}
