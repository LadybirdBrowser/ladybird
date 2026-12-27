/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the ops of for-in loops, which read the keys of the property
//! iterator cache (`ObjectPropertyIteratorCacheData`) of the object they
//! iterate over, like the interpreter's `ObjectPropertyIteratorNext`
//! handler.

use super::Codegen;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::ir::NodeId;
use crate::ir::value;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// `OpenPropertyIteration`: the keys that the shape of the receiver has cached, if they are the keys of the
    /// receiver, or the empty value.
    ///
    /// OPTIMIZATION: Most receivers are ordinary objects with only named properties, whose shape has the keys from an
    ///               earlier loop. Find those here, and leave all others to the helper, which makes the same checks.
    pub(in crate::codegen) fn emit_open_property_iteration(&mut self, node: NodeId) {
        let layout = self.runtime.layout;
        let (slow, done) = (self.masm.new_label(), self.masm.new_label());
        if layout.class_object_methods != 0 {
            self.emit_open_cached_property_iteration(node, slow);
            self.masm.jump(done);
        }
        self.masm.bind(slow);
        self.emit_open_iteration(node, self.runtime.open_property_iteration);
        self.masm.bind(done);
    }

    fn emit_open_cached_property_iteration(&mut self, node: NodeId, slow: Label) {
        let (receiver, output) = (self.input(node, 0), self.output(node));
        let (object, current, keys) = (self.temp(node, 0), self.temp(node, 1), self.temp(node, 2));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let object_shape = self.runtime.offsets.object_shape as i32;
        let indexed_size = layout.object_indexed_array_like_size as i32;

        // The receiver has no say in the enumeration of its properties, no indexed ones and no magical length.
        self.branch_on_tag(Condition::NotEqual, receiver, value::OBJECT_TAG, scratch, slow);
        self.emit_unbox_cell(object, receiver);
        self.emit_load_class(scratch, object);
        self.masm
            .load64(scratch, &Address::new(scratch, layout.class_object_methods as i32));
        self.masm.branch64_memory_imm(
            Condition::NotEqual,
            &Address::new(scratch, layout.object_methods_property_enumeration_check as i32),
            0,
            slow,
        );
        self.masm
            .branch32_memory_imm(Condition::NotEqual, &Address::new(object, indexed_size), 0, slow);
        self.masm
            .load16(scratch, &Address::new(object, self.runtime.offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.object_flag_has_magical_length),
            slow,
        );

        // The keys are those of a plain receiver of this shape.
        self.emit_load_compressed_cell(current, &Address::new(object, object_shape));
        self.masm
            .load64(keys, &Address::new(current, layout.shape_storage as i32));
        self.masm
            .branch_test64(Condition::Zero, keys, layout.shape_extra_tag, slow);
        let keys_of_extra = layout.shape_extra_property_iterator_cache as i32 - layout.shape_extra_tag as i32;
        self.emit_load_compressed_cell_or_branch(keys, &Address::new(keys, keys_of_extra), slow);
        self.masm.load32(scratch, &Address::new(object, object_shape));
        self.masm.branch32_memory(
            Condition::NotEqual,
            &Address::new(keys, layout.property_iterator_shape as i32),
            scratch,
            slow,
        );
        self.masm
            .load8(scratch, &Address::new(keys, layout.property_iterator_fast_path as i32));
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            i32::from(layout.property_iterator_fast_path_plain_named),
            slow,
        );
        for unusual in [
            layout.property_iterator_shape_is_dictionary,
            layout.property_iterator_receiver_has_magical_length,
            layout.property_iterator_prototype_chain_needs_enumeration_check,
        ] {
            self.masm
                .branch_test8_memory(Condition::NonZero, &Address::new(keys, unusual as i32), slow);
        }

        // The prototype chain is unchanged, and still has no indexed properties, which do not change shapes.
        let (walk, found) = (self.masm.new_label(), self.masm.new_label());
        let validity = Address::new(keys, layout.property_iterator_prototype_chain_validity as i32);
        self.emit_load_compressed_cell_or_branch(scratch, &validity, walk);
        self.branch_unless_prototype_chain_valid(scratch, slow);
        self.masm.bind(walk);
        let prototype = Address::new(current, layout.shape_prototype as i32);
        self.emit_load_compressed_cell_or_branch(current, &prototype, found);
        self.masm
            .branch32_memory_imm(Condition::NotEqual, &Address::new(current, indexed_size), 0, slow);
        self.emit_load_compressed_cell(current, &Address::new(current, object_shape));
        self.masm.jump(walk);

        self.masm.bind(found);
        self.masm.replace_high_bits64(
            output,
            keys,
            self.runtime.heap_region_offset_mask,
            value::tagged(value::CELL_TAG_BITS),
        );
    }

    /// Falls through or jumps to `yes` if the property iterator cache `keys` still holds the
    /// keys of the object at `object`: the cache has a fast path, the
    /// receiver has the shape (and for dictionaries, its generation) the
    /// keys were taken from, as many packed indexed properties if the keys
    /// include those, and the prototype chain is unchanged if the cache
    /// depends on it. Jumps to `no` otherwise.
    pub(in crate::codegen) fn emit_property_iterator_cache_test(
        &mut self,
        node: NodeId,
        object: Gpr,
        keys: Gpr,
        yes: Label,
        no: Label,
    ) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let temp = self.temp(node, 0);

        // The receiver's shape, and for dictionaries its generation.
        // OPTIMIZATION: Both shapes are compressed, so they compare before the receiver's decodes.
        self.masm
            .load32(temp, &Address::new(object, self.runtime.offsets.object_shape as i32));
        self.masm
            .load32(scratch, &Address::new(keys, layout.property_iterator_shape as i32));
        self.masm.branch32(Condition::NotEqual, temp, scratch, no);
        let not_dictionary = self.masm.new_label();
        self.masm.branch_test8_memory(
            Condition::Zero,
            &Address::new(keys, layout.property_iterator_shape_is_dictionary as i32),
            not_dictionary,
        );
        self.emit_decompress_cell(temp);
        let expected = Address::new(keys, layout.property_iterator_shape_dictionary_generation as i32);
        self.branch_unless_dictionary_generation_is(temp, expected, temp, no);
        self.masm.bind(not_dictionary);

        // Read the kind once. Plain named properties need no further receiver checks.
        // Otherwise only a packed snapshot with the original element count is usable.
        let check_prototype = self.masm.new_label();
        self.masm
            .load8(scratch, &Address::new(keys, layout.property_iterator_fast_path as i32));
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.property_iterator_fast_path_plain_named),
            check_prototype,
        );
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            i32::from(layout.property_iterator_fast_path_packed_indexed),
            no,
        );
        self.masm.load8(
            scratch,
            &Address::new(object, layout.object_indexed_storage_kind as i32),
        );
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            i32::from(layout.indexed_storage_kind_packed),
            no,
        );
        self.masm.load32(
            temp,
            &Address::new(object, layout.object_indexed_array_like_size as i32),
        );
        self.masm.load32(
            scratch,
            &Address::new(keys, layout.property_iterator_indexed_property_count as i32),
        );
        self.masm.branch32(Condition::NotEqual, temp, scratch, no);
        self.masm.bind(check_prototype);

        // The prototype chain, if the keys depend on it.
        self.emit_load_compressed_cell_or_branch(
            scratch,
            &Address::new(keys, layout.property_iterator_prototype_chain_validity as i32),
            yes,
        );
        self.branch_unless_prototype_chain_valid(scratch, no);
    }

    /// `LoadPropertyIteratorKeyCount`: the unsigned number of keys of a property iterator cache.
    pub(in crate::codegen) fn emit_load_property_iterator_key_count(&mut self, node: NodeId) {
        let (keys, output) = (self.input(node, 0), self.output(node));
        self.masm.load32(
            output,
            &Address::new(keys, self.runtime.layout.property_iterator_property_value_count as i32),
        );
    }

    /// `LoadPropertyIteratorKey`: the key of a property iterator cache at
    /// an index below their number.
    pub(in crate::codegen) fn emit_load_property_iterator_key(&mut self, node: NodeId) {
        let (keys, index, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let layout = self.runtime.layout;
        self.masm.load64(
            output,
            &Address::new(keys, layout.property_iterator_property_values as i32),
        );
        let value = M::address_with_extended_index32(output, index, Scale::Eight, 0);
        self.masm.load64(output, &value);
    }
}
