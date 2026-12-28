/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of `ConcatenateStrings` and `IntegerToString`. Two strings make
//! a rope string, allocated inline per the allocation contract (see
//! `RopeAllocationInfo`), or by a call of the runtime out of line where
//! there is no local free cell, unless one of them is empty (then the
//! result is the other one). Concatenations short enough to become short
//! flat strings (whose ASCII bytes are in their storage word) find them in
//! the VM's cache of fly strings if both strings are short. Cache misses
//! use the same runtime call as rope allocation to make the string.
//! A concatenation that is the key of a property access looks for the
//! string that it made before in the VM's cache of such concatenations
//! first.

use super::Codegen;
use super::allocation::AllocationCall;
use super::allocation::stored_fields_fit;
use super::allocation::template_fields;
use super::call::NewMemory;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::ir::NodeId;
use crate::ir::value;
use crate::snapshot::RopeAllocationInfo;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// `ConcatenateStrings`: the concatenation of two strings, or the empty
    /// value, as the key of a property access if `key`. Needs three temps.
    pub(in crate::codegen) fn emit_concatenate_strings(
        &mut self,
        node: NodeId,
        key: bool,
    ) -> Result<(), CompileFailure> {
        let (lhs, rhs, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let temps = [self.temp(node, 0), self.temp(node, 1), self.temp(node, 2)];
        let (slow, done) = (self.masm.new_label(), self.masm.new_label());
        let mut resume = None;
        if self.runtime.rope_allocation.allocator != 0 && self.rope_template_fits() {
            let allocate = if self.runtime.rope_allocation.slow_path != 0 {
                let (entry, resume_label) = self.defer_allocation(node, AllocationCall::Rope);
                resume = Some(resume_label);
                entry
            } else {
                slow
            };
            self.emit_concatenation_of_strings(node, [lhs, rhs], temps, key, allocate, slow, done)?;
        }
        self.masm.bind(slow);
        self.masm.move_imm64(output, value::EMPTY);
        self.masm.bind(done);
        if let Some(resume) = resume {
            self.masm.bind(resume);
        }
        Ok(())
    }

    /// `IntegerToString`: the VM's string of an int32, as
    /// `PrimitiveString::create_from_unsigned_integer()` finds it, which is
    /// what ToString makes of it, or the empty value for integers the VM has
    /// no string of yet (and negative ones).
    pub(in crate::codegen) fn emit_integer_to_string(&mut self, node: NodeId) {
        let (integer, string) = (self.input(node, 0), self.output(node));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let (large, found, missing, done) = (
            self.masm.new_label(),
            self.masm.new_label(),
            self.masm.new_label(),
            self.masm.new_label(),
        );
        if layout.numeric_string_cache == 0 {
            self.masm.jump(missing);
        }
        // NB: Negative integers are above every size.
        self.masm.move32(scratch, integer);
        self.masm.branch32_imm(
            Condition::AboveOrEqual,
            scratch,
            layout.numeric_string_cache_size as i32,
            large,
        );
        self.masm.move_imm64(string, layout.numeric_string_cache);
        self.masm
            .load64(string, &Address::indexed(string, scratch, Scale::Eight, 0));
        self.masm.jump(found);

        // Larger integers have an entry of the cache of their strings, which
        // has the string of the integer it names.
        self.masm.bind(large);
        let entry_size = layout.large_numeric_string_cache_entry_size;
        if layout.large_numeric_string_cache == 0 || !entry_size.is_power_of_two() {
            self.masm.jump(missing);
        }
        // NB: The scratch register keeps the integer, zero-extended, for the
        //     comparison with the entry's.
        self.masm.branch32_imm(Condition::LessThan, scratch, 0, missing);
        self.masm
            .and32_imm(string, scratch, layout.large_numeric_string_cache_mask);
        self.masm.shl64_imm(string, string, entry_size.trailing_zeros() as u8);
        self.masm
            .add64_imm(string, string, layout.large_numeric_string_cache as i64);
        self.masm.branch64_memory(
            Condition::NotEqual,
            &Address::new(string, layout.large_numeric_string_cache_number as i32),
            scratch,
            missing,
        );
        self.masm.load64(
            string,
            &Address::new(string, layout.large_numeric_string_cache_string as i32),
        );

        self.masm.bind(found);
        self.masm.branch_test64(Condition::Zero, string, u64::MAX, missing);
        self.box_cell_with_tag(string, string, value::STRING_TAG);
        self.masm.jump(done);
        self.masm.bind(missing);
        self.masm.move_imm64(string, value::EMPTY);
        self.masm.bind(done);
    }

    /// Whether the fields JIT code stores into a new rope string are within
    /// its template, and the template within its cell.
    fn rope_template_fits(&self) -> bool {
        let rope = &self.runtime.rope_allocation;
        let bytes = 8 * rope.template.len() as u64;
        bytes <= u64::from(rope.cell_size)
            && stored_fields_fit(&rope_stored_fields(rope), bytes)
            && u64::from(rope.length_offset) + 4 <= bytes
    }

    /// The concatenation of the strings `lhs` and `rhs` into the node's
    /// output, continuing at `done`, with the temps `cell`, `other` and
    /// `length`, as the key of a property access if `key`. Branches to
    /// `allocate` where the result cannot be obtained inline.
    #[allow(clippy::too_many_arguments)]
    fn emit_concatenation_of_strings(
        &mut self,
        node: NodeId,
        [lhs, rhs]: [Gpr; 2],
        [cell, other, length]: [Gpr; 3],
        key: bool,
        allocate: Label,
        slow: Label,
        done: Label,
    ) -> Result<(), CompileFailure> {
        let output = self.output(node);
        let rope = self.runtime.rope_allocation;
        let string_length = |string: Gpr| Address::new(string, rope.length_offset as i32);

        // An empty string concatenates to the other one.
        let lhs_not_empty = self.masm.new_label();
        let rhs_not_empty = self.masm.new_label();
        self.emit_unbox_cell(length, lhs);
        self.masm.load32(length, &string_length(length));
        self.emit_unbox_cell(other, rhs);
        self.masm.load32(other, &string_length(other));
        self.masm
            .branch_test32(Condition::NonZero, length, u32::MAX, lhs_not_empty);
        self.masm.move64(output, rhs);
        self.masm.jump(done);
        self.masm.bind(lhs_not_empty);
        self.masm
            .branch_test32(Condition::NonZero, other, u32::MAX, rhs_not_empty);
        self.masm.move64(output, lhs);
        self.masm.jump(done);
        self.masm.bind(rhs_not_empty);

        // A rope, unless the result could be a short flat string, or is too
        // long for a string.
        self.masm.add64(length, length, other);
        let short = self.masm.new_label();
        self.masm
            .branch64_imm(Condition::Below, length, i64::from(rope.min_length), short);
        if key {
            self.emit_key_concatenation_cache_lookup(node, [lhs, rhs], [cell, other], done);
        }
        self.masm
            .branch64_imm(Condition::Above, length, i64::from(rope.max_length), slow);

        // The cell, per the allocation contract.
        self.emit_check_heap_threshold(rope.cell_size, cell, other, allocate);
        let new_rope = self.emit_pop_free_list(rope.allocator, cell, other, allocate);
        self.emit_count_allocation(rope.cell_size, other, false);

        let mut fields = self.spare_fields.take();
        template_fields(
            &self.snapshot[rope.template],
            &self.snapshot[rope.template_slots],
            &rope_stored_fields(&rope),
            &mut fields,
        )?;
        self.emit_constant_fields(NewMemory::Cell(new_rope), other, &mut fields)?;
        self.spare_fields = fields;
        self.masm
            .store32(&new_rope.at(string_length(cell).displacement), length);
        // NB: The halves are compressed from their string values, whose tag
        //     the 32-bit stores drop.
        self.emit_store_compressed_cell(&new_rope.at(rope.lhs_offset as i32), lhs, other);
        self.emit_store_compressed_cell(&new_rope.at(rope.rhs_offset as i32), rhs, other);
        self.box_cell_with_tag(output, cell, value::STRING_TAG);
        self.masm.jump(done);

        self.masm.bind(short);
        self.emit_short_string_concatenation(node, [lhs, rhs], [cell, other, length], allocate, done);
        Ok(())
    }

    /// The string that the concatenation of the strings `lhs` and `rhs` made
    /// when it became a property key, into the node's output if the VM's
    /// cache of such concatenations has it (see
    /// `RuntimeLayout::key_concatenation_cache`), continuing at `done`; falls
    /// through otherwise. Uses `entry` and `other`.
    fn emit_key_concatenation_cache_lookup(
        &mut self,
        node: NodeId,
        [lhs, rhs]: [Gpr; 2],
        [entry, other]: [Gpr; 2],
        done: Label,
    ) {
        let layout = self.runtime.layout;
        let entry_size = layout.key_concatenation_cache_entry_size;
        if layout.key_concatenation_cache == 0 || !entry_size.is_power_of_two() {
            return;
        }
        let output = self.output(node);
        let miss = self.masm.new_label();
        // The index, ((lhs >> 4) ^ ((rhs >> 4) * 33)) & mask.
        self.masm.shr64_imm(entry, rhs, 4);
        self.masm.shl64_imm(other, entry, 5);
        self.masm.add64(entry, entry, other);
        self.masm.shr64_imm(other, lhs, 4);
        self.masm.xor64(entry, entry, other);
        self.masm.and32_imm(entry, entry, layout.key_concatenation_cache_mask);
        self.masm.shl64_imm(entry, entry, entry_size.trailing_zeros() as u8);
        self.masm.move_imm64(other, layout.key_concatenation_cache);
        self.masm.add64(entry, entry, other);
        let entry_lhs = Address::new(entry, layout.key_concatenation_cache_lhs as i32);
        let entry_rhs = Address::new(entry, layout.key_concatenation_cache_rhs as i32);
        let entry_string = Address::new(entry, layout.key_concatenation_cache_string as i32);
        self.masm.branch64_memory(Condition::NotEqual, &entry_lhs, lhs, miss);
        self.masm.branch64_memory(Condition::NotEqual, &entry_rhs, rhs, miss);
        self.masm.load64(output, &entry_string);
        self.masm.jump(done);
        self.masm.bind(miss);
    }

    /// The concatenation of the non-empty strings `lhs` and `rhs`, whose
    /// lengths add up to that of a short string, into the node's output if
    /// both are short strings and the VM's fly string cache has the result,
    /// continuing at `done`; branches to `slow` otherwise. Uses `word` and
    /// `other`, and `amount` once done with `lhs` and `rhs`.
    fn emit_short_string_concatenation(
        &mut self,
        node: NodeId,
        [lhs, rhs]: [Gpr; 2],
        [word, other, amount]: [Gpr; 3],
        slow: Label,
        done: Label,
    ) {
        let layout = self.runtime.layout;
        if layout.fly_string_cache == 0 {
            self.masm.jump(slow);
            return;
        }
        let scratch = self.pinned.scratch;
        let storage = layout.primitive_string_storage as i32;
        let short_flag = u32::from(layout.utf16_short_string_flag);
        let count_shift = layout.utf16_short_string_length_shift;

        self.emit_unbox_cell(word, lhs);
        self.branch_if_string_is_deferred(word, slow);
        self.masm.load64(word, &Address::new(word, storage));
        self.masm.branch_test32(Condition::Zero, word, short_flag, slow);
        self.emit_unbox_cell(other, rhs);
        self.branch_if_string_is_deferred(other, slow);
        self.masm.load64(other, &Address::new(other, storage));
        self.masm.branch_test32(Condition::Zero, other, short_flag, slow);

        // Like Utf16String::try_concatenate_short(), merge the one-byte
        // payloads. Static strings and UTF-16 need the runtime.
        self.masm.or64(scratch, word, other);
        let unsupported = (ak::SHORT_UTF16_FLAG | (ak::STATIC_STRING_TAG & !ak::SHORT_STRING_FLAG)) as u32;
        self.masm.branch_test32(Condition::NonZero, scratch, unsupported, slow);

        // Convert the left code unit count to a bit offset. Add only the
        // length bits of the right tag and OR in its Latin-1 flag.
        let length_mask = ak::SHORT_STRING_LENGTH_MASK as u32;
        self.masm.and32_imm(amount, word, length_mask);
        self.masm.shl32_imm(amount, amount, 3 - count_shift);
        self.masm.and32_imm(scratch, other, length_mask);
        self.masm.add64(word, word, scratch);
        self.masm.and32_imm(scratch, other, ak::SHORT_LATIN1_FLAG as u32);
        self.masm.or64(word, word, scratch);
        self.masm.and64_imm(other, other, !0xff);
        self.masm.shl64(other, other, amount);
        self.masm.or64(word, word, other);

        self.emit_cached_fly_string(node, [word, other, amount], slow, done);
    }

    /// The caller has a nonzero fly string cache and a word with the
    /// desired contents. A hit returns the boxed cached cell.
    pub(super) fn emit_cached_fly_string(
        &mut self,
        node: NodeId,
        [word, other, amount]: [Gpr; 3],
        slow: Label,
        done: Label,
    ) {
        let layout = self.runtime.layout;
        let storage = layout.primitive_string_storage as i32;
        let output = self.output(node);
        // See PrimitiveString::fly_string_cache_slot().
        self.masm.move_imm64(other, layout.fly_string_hash_multiplier);
        self.masm.mul64(other, word, other);
        self.masm.shr64_imm(other, other, layout.fly_string_hash_shift);
        self.masm.move_imm64(amount, layout.fly_string_cache);
        self.masm
            .load64(other, &Address::indexed(amount, other, Scale::Eight, 0));
        self.masm.branch_test64(Condition::Zero, other, u64::MAX, slow);
        self.masm
            .branch64_memory(Condition::NotEqual, &Address::new(other, storage), word, slow);
        self.box_cell_with_tag(output, other, value::STRING_TAG);
        self.masm.jump(done);
    }
}

/// The fields JIT code stores into a new rope string itself: its compressed
/// halves.
fn rope_stored_fields(rope: &RopeAllocationInfo) -> [(u32, u32); 2] {
    [(rope.lhs_offset, 4), (rope.rhs_offset, 4)]
}
