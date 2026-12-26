/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Probes of the keyed property lookup caches of instructions and of the
//! VM, like the interpreter's `GetByValue` and `PutByValue` handlers do
//! them for string and symbol keys, and the property tests of
//! `hasOwnProperty`, `propertyIsEnumerable` and `in` (`ProbeHasProperty`).

use super::super::CodeAnnotation;
use super::super::Codegen;
use super::super::target_of_probe_answer;
use super::property::CacheRegisters;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::ir::NodeId;
use crate::ir::PropertyTest;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;
use libjs_abi::keyed_property_cache;

/// The runtime fallback of a property test.
pub(in crate::codegen) struct DeferredPropertyTest {
    node: NodeId,
    test: PropertyTest,
    entry: Label,
    hit: Label,
    miss: Label,
}

/// A name in a VM-wide keyed cache, either a string or symbol value in a register or the tagged
/// word of a property key in a register or known when compiling.
#[derive(Debug, Clone, Copy)]
pub(in crate::codegen) enum KeyName {
    Value(Gpr),
    /// Like `Value`, for a value that is known to be a string.
    String(Gpr),
    Word(Gpr),
    Identity(u64),
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The name that input `index` of `node` is for a lookup in a VM-wide
    /// keyed cache.
    fn key_name(&self, node: NodeId, index: usize) -> KeyName {
        let key = self.input(node, index);
        match self.graph.known_tag(self.graph.node(node).inputs[index]) {
            Some(value::STRING_TAG) => KeyName::String(key),
            _ => KeyName::Value(key),
        }
    }

    fn emit_key_name(&mut self, key_name: KeyName, name: Gpr, miss: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        // Compare the tagged word of the PropertyKey. No entry has the storage word of a string that
        // is not a fly string. A symbol key is the address of the symbol with its low bits tagged.
        match key_name {
            KeyName::Value(key) | KeyName::String(key) => {
                self.emit_unbox_cell(name, key);
                let have_name = self.masm.new_label();
                if matches!(key_name, KeyName::Value(_)) {
                    let string = self.masm.new_label();
                    self.branch_on_tag(Condition::Equal, key, value::STRING_TAG, scratch, string);
                    self.branch_on_tag(Condition::NotEqual, key, value::SYMBOL_TAG, scratch, miss);
                    self.masm
                        .or64_imm(name, name, libjs_abi::PROPERTY_KEY_SYMBOL_FLAG as u64);
                    self.masm.jump(have_name);
                    self.masm.bind(string);
                }
                self.branch_if_string_is_deferred(name, miss);
                self.masm
                    .load64(name, &Address::new(name, layout.primitive_string_storage as i32));
                self.masm.bind(have_name);
            }
            KeyName::Word(word) => self.masm.move64(name, word),
            KeyName::Identity(identity) => self.masm.move_imm64(name, identity),
        }
    }

    /// Finds the entry for `key_name` and the shape in the shape register in
    /// a VM-wide keyed cache with `entries`, for the shape's dictionary
    /// generation, and puts its address in the entry register. Its parts are
    /// where those of the entries of an access's own cache are, so the code
    /// for these can go on with it. Branches to `miss` if there is none, and
    /// returns false (having jumped to `miss`) if `entries` is 0. Clobbers
    /// the entry register and the scratch register, but not the others.
    pub(super) fn emit_vm_keyed_cache_entry(
        &mut self,
        key_name: KeyName,
        registers: &CacheRegisters,
        entries: u64,
        miss: Label,
    ) -> bool {
        let CacheRegisters { shape, entry, .. } = *registers;
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        if entries == 0 {
            self.masm.jump(miss);
            return false;
        }
        let name = entry;
        self.emit_key_name(key_name, name, miss);
        if let KeyName::Identity(identity) = key_name {
            self.masm
                .xor32_imm(scratch, shape, keyed_property_cache::fold_name(identity));
        } else {
            self.masm.shr64_imm(scratch, name, 32);
            self.masm.add32(scratch, scratch, name);
            self.masm.xor32(scratch, scratch, shape);
        }
        self.emit_keyed_cache_entry_address(scratch, entries);

        let other = self.masm.new_label();
        let found = self.masm.new_label();
        let key = Address::new(scratch, layout.keyed_lookup_cache_name as i32);
        let candidate = Address::new(scratch, layout.property_lookup_cache_entry_shape as i32);
        self.masm.branch64_memory(Condition::NotEqual, &key, name, other);
        self.masm.branch64_memory(Condition::Equal, &candidate, shape, found);
        // The second probe is only needed on a miss. See keyed_property_cache::indices().
        self.masm.bind(other);
        self.masm.shr64_imm(scratch, name, 32);
        self.masm.add32(scratch, scratch, shape);
        self.masm.mul32_imm(scratch, scratch, keyed_property_cache::MULTIPLIER);
        self.masm.add32(scratch, scratch, name);
        self.emit_keyed_cache_entry_address(scratch, entries);
        self.masm.branch64_memory(Condition::NotEqual, &key, name, miss);
        self.masm.branch64_memory(Condition::NotEqual, &candidate, shape, miss);
        self.masm.bind(found);

        self.masm.move64(entry, scratch);
        let expected = Address::new(entry, layout.property_lookup_cache_entry_dictionary_generation as i32);
        self.branch_unless_dictionary_generation_is(shape, expected, scratch, miss);
        true
    }

    /// Turn the mixed shape and name in `dst` into the address of a slot in the VM cache.
    fn emit_keyed_cache_entry_address(&mut self, dst: Gpr, entries: u64) {
        let layout = self.runtime.layout;
        let entry_size_log2 = layout.property_lookup_cache_entry_size.trailing_zeros();
        let bits = keyed_property_cache::INDEX_BITS;
        self.masm.mul32_imm(dst, dst, keyed_property_cache::MULTIPLIER);
        self.masm.shr32_imm(dst, dst, (32 - bits - entry_size_log2) as u8);
        self.masm.and32_imm(dst, dst, ((1u32 << bits) - 1) << entry_size_log2);
        self.masm.add64_imm(dst, dst, entries as i64);
    }
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Where a cache probe branches when it finds nothing: the target of the
    /// branch on its result that follows it, if code generation fused them,
    /// or a new label. Returns whether it is fused.
    pub(in crate::codegen) fn probe_failure_label(&mut self) -> (Label, bool) {
        match self.fused_probe_failure.take() {
            Some(label) => (label, true),
            None => (self.masm.new_label(), false),
        }
    }

    /// Binds `fail` to code that puts `value` into `output`, and `done`
    /// after it, unless the failure branches elsewhere (`fused`).
    pub(in crate::codegen) fn bind_probe_failure(
        &mut self,
        output: Gpr,
        value: u64,
        (fail, fused): (Label, bool),
        done: Label,
    ) {
        if fused {
            self.masm.bind(done);
            return;
        }
        self.masm.jump(done);
        self.masm.bind(fail);
        self.masm.move_imm64(output, value);
        self.masm.bind(done);
    }

    /// Ends the probe of a store that is done, whose result is whether it
    /// stored. No code reads the result if a branch fused with the probe.
    pub(in crate::codegen) fn finish_store_probe(&mut self, output: Gpr, failure: (Label, bool), done: Label) {
        let (_, fused) = failure;
        if !fused {
            self.masm.move_imm32(output, 1);
        }
        self.bind_probe_failure(output, 0, failure, done);
    }

    /// Ends a `ProbeHasProperty` that knows its answer: goes where a branch on
    /// that answer goes, or puts it in the output and goes to `done`.
    fn emit_probe_answer(&mut self, node: NodeId, answer: bool, done: Label) {
        let target = target_of_probe_answer(
            self.graph,
            self.allocation,
            self.landing_blocks,
            self.block,
            node,
            answer,
        );
        if let Some(target) = target {
            self.masm.jump(self.label(target));
            return;
        }
        let answer = if answer { value::TRUE } else { value::FALSE };
        self.masm.move_imm64(self.output(node), answer);
        self.masm.jump(done);
    }

    /// For a probe of a for-in loop's key at an index (whose inputs 2 and 3
    /// are the loop's property iterator cache and that index): goes to `hit`
    /// with the property's value in `output` (or `true`, unless `load`) where
    /// the object (decoded in `cell`) has the cache's shape and the cache has
    /// the offset of the own property the key names, and the property holds
    /// data if `load`. Goes to `miss` otherwise, having changed only `temps`
    /// and the scratch register.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::codegen) fn emit_enumerated_property(
        &mut self,
        node: NodeId,
        cell: Gpr,
        temps: [Gpr; 2],
        load: bool,
        output: Gpr,
        hit: Label,
        miss: Label,
    ) {
        let (keys, index) = (self.input(node, 2), self.input(node, 3));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let [cache, offset] = temps;
        // NB: Both shapes are compressed.
        self.masm
            .load32(scratch, &Address::new(cell, self.runtime.offsets.object_shape as i32));
        self.masm
            .load32(offset, &Address::new(keys, layout.property_iterator_shape as i32));
        self.masm.branch32(Condition::NotEqual, scratch, offset, miss);
        self.masm.load64(
            cache,
            &Address::new(keys, layout.property_iterator_property_offsets as i32),
        );
        self.masm.branch64_imm(Condition::Equal, cache, 0, miss);
        let cached_offset = M::address_with_extended_index32(cache, index, Scale::Four, 0);
        self.masm.load32(offset, &cached_offset);
        self.masm.branch32_imm(Condition::Equal, offset, -1, miss);
        if !load {
            self.emit_probe_answer(node, true, hit);
            return;
        }
        self.masm.load64(
            cache,
            &Address::new(cell, self.runtime.offsets.object_named_properties as i32),
        );
        self.masm
            .load64(scratch, &Address::indexed(cache, offset, Scale::Eight, 0));
        self.branch_on_tag(Condition::Equal, scratch, value::ACCESSOR_TAG, offset, miss);
        self.masm.move64(output, scratch);
        self.masm.jump(hit);
    }

    /// Any keyed access can hit in the VM cache. At a megamorphic site,
    /// skip the local entry and go straight to the shared cache.
    fn probe_keyed_cache_entry(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        executable: u32,
        cache: u32,
        vm_entries: u64,
        miss: Label,
    ) -> Result<(), CompileFailure> {
        self.emit_load_compressed_cell(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_shape as i32),
        );
        let found = self.masm.new_label();
        if !self.cache_was_megamorphic(executable, cache) {
            let shared = self.masm.new_label();
            self.probe_local_cache_entry(registers, executable, cache, Some(self.input(node, 1)), shared)?;
            self.masm.jump(found);
            self.masm.bind(shared);
        }
        self.emit_vm_keyed_cache_entry(self.key_name(node, 1), registers, vm_entries, miss);
        self.masm.bind(found);
        Ok(())
    }

    /// A `ProbeKeyedCache` node: an entry of the property lookup cache for
    /// a property or a missing property of the object (or the prototype of a
    /// number or boolean), or the VM's keyed lookup cache. Its
    /// accessors go through the dispatch of the property probe (see
    /// `emit_native_getter_dispatch()`).
    pub(in crate::codegen) fn emit_probe_keyed_cache(
        &mut self,
        node: NodeId,
        executable: u32,
        cache: u32,
        native_getters: &[(CellId, Option<&DirectGetter>)],
    ) -> Result<(), CompileFailure> {
        let (base, output) = (self.input(node, 0), self.output(node));
        let registers = self.cache_registers(node);
        let CacheRegisters { object, shape, entry } = registers;
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let fail = failure.0;
        let (primitive, have_object) = (self.masm.new_label(), self.masm.new_label());
        self.unbox_object_input_or_branch(object, node, 0, primitive);
        self.masm.bind(have_object);
        if self.graph.node(node).inputs.len() == 4 {
            let probe = self.masm.new_label();
            self.emit_enumerated_property(node, object, [shape, entry], true, output, done, probe);
            self.masm.bind(probe);
        }
        self.probe_keyed_cache_entry(
            node,
            &registers,
            executable,
            cache,
            self.runtime.layout.keyed_lookup_cache_entries,
            fail,
        )?;
        self.emit_cached_get(node, &registers, native_getters, done, fail);
        self.masm.jump(done);

        // Numbers and booleans have no own properties, so the caches have
        // entries for the shapes of their prototypes.
        // NB: Strings do have some, whose keys the caches know nothing of.
        self.masm.bind(primitive);
        if self.graph.known_input_tag(node, 0) != Some(value::OBJECT_TAG) {
            let snapshot = &self.snapshot.executables[executable as usize];
            let prototypes = [
                (value::INT32_TAG, snapshot.number_prototype),
                (value::BOOLEAN_TAG, snapshot.boolean_prototype),
            ];
            self.extract_tag(self.pinned.scratch, base);
            self.emit_primitive_prototype(object, prototypes, have_object, fail);
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
        Ok(())
    }

    /// A `ProbeKeyedStore` node: an entry of the property lookup cache for
    /// a writable own data property or a property addition, or the VM's
    /// keyed store cache.
    pub(in crate::codegen) fn emit_probe_keyed_store(
        &mut self,
        node: NodeId,
        executable: u32,
        cache: u32,
    ) -> Result<(), CompileFailure> {
        let source = self.input(node, 2);
        let output = self.output(node);
        let registers = self.cache_registers(node);
        let (failure, stored, done) = (self.probe_failure_label(), self.masm.new_label(), self.masm.new_label());
        let fail = failure.0;
        self.unbox_object_input_or_branch(registers.object, node, 0, fail);
        self.probe_keyed_cache_entry(
            node,
            &registers,
            executable,
            cache,
            self.runtime.layout.keyed_store_cache_entries,
            fail,
        )?;
        self.emit_cached_store(node, &registers, source, stored, fail);
        self.masm.bind(stored);
        self.finish_store_probe(output, failure, done);
        Ok(())
    }

    /// A `ProbeFieldDefinition` node: an entry of the property lookup cache
    /// for the addition of a field of the constructor in input 1.
    pub(in crate::codegen) fn emit_probe_field_definition(
        &mut self,
        node: NodeId,
        executable: u32,
        cache: u32,
    ) -> Result<(), CompileFailure> {
        let (key, source) = (self.input(node, 1), self.input(node, 2));
        let output = self.output(node);
        let registers = self.cache_registers(node);
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let fail = failure.0;
        self.unbox_object_input_or_branch(registers.object, node, 0, fail);
        // NB: The embedder has a say in what gets private elements.
        self.branch_on_object_flags(
            Condition::NonZero,
            registers.object,
            self.runtime.layout.object_flag_is_platform_object,
            fail,
        );
        self.emit_load_compressed_cell(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_shape as i32),
        );
        self.probe_local_cache_entry(&registers, executable, cache, Some(key), fail)?;
        self.branch_if_inherited_entry(registers.entry, fail);
        self.branch_unless_entry_adds_property(registers.entry, fail);
        self.emit_add_own_property(node, &registers, source, fail);
        self.finish_store_probe(output, failure, done);
        Ok(())
    }

    /// A `ProbeHasProperty` node: whether the object in input 0 has the
    /// property the key in input 1 names under `test`,
    /// where the VM can tell without running code. Inline: own properties
    /// the VM's keyed lookup cache has for the shape and a named key,
    /// absent ones of plain objects (which have only the properties of
    /// their shape), and elements of packed or holey storage. The
    /// runtime's helper answers out of line otherwise.
    pub(in crate::codegen) fn emit_probe_has_property(&mut self, node: NodeId, test: PropertyTest, short_name: u64) {
        let output = self.output(node);
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let registers = self.cache_registers(node);
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let probe = self.masm.new_label();
        self.deferred_property_tests.push(DeferredPropertyTest {
            node,
            test,
            entry: probe,
            hit: done,
            miss: failure.0,
        });
        // Own property tests can query a primitive's wrapper without allocating it.
        let non_object = if test == PropertyTest::Any { failure.0 } else { probe };
        self.unbox_object_input_or_branch(registers.object, node, 0, non_object);
        // An own property also answers `in`, even when the loop iterates over
        // a different object of the same shape.
        if self.graph.node(node).inputs.len() == 4 {
            let probe_cache = self.masm.new_label();
            self.emit_enumerated_property(
                node,
                registers.object,
                [registers.shape, registers.entry],
                false,
                output,
                done,
                probe_cache,
            );
            self.masm.bind(probe_cache);
        }
        // A known int32 key cannot name a property in the keyed cache.
        let key = self.graph.node(node).inputs[1];
        let key_tag = self.graph.known_tag(key);
        let check_index = short_name == 0 && matches!(key_tag, None | Some(value::INT32_TAG | value::STRING_TAG));
        if check_index {
            self.emit_has_element(node, &registers, test != PropertyTest::Any, probe, done);
            if key_tag == Some(value::INT32_TAG) {
                self.bind_probe_failure(output, value::EMPTY, failure, done);
                return;
            }
        }
        // A constant short string is its own cache identity. Array length is
        // always own and non-enumerable, and is absent from the shape.
        if short_name == ak::short_ascii_literal_raw("length") as u64 {
            let other = self.masm.new_label();
            self.branch_on_object_flags(
                Condition::Zero,
                registers.object,
                layout.object_flag_has_magical_length,
                other,
            );
            self.emit_probe_answer(node, test != PropertyTest::Enumerable, done);
            self.masm.bind(other);
        }
        let name = if short_name != 0 {
            KeyName::Identity(short_name)
        } else if check_index {
            KeyName::Word(registers.entry)
        } else {
            self.key_name(node, 1)
        };
        self.emit_load_compressed_cell(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_shape as i32),
        );
        if self.emit_vm_keyed_cache_entry(name, &registers, layout.keyed_lookup_cache_entries, probe) {
            let absent = self.masm.new_label();
            self.masm.branch32_memory_imm(
                Condition::NotEqual,
                &Address::new(registers.entry, layout.property_lookup_cache_entry_type as i32),
                layout.property_lookup_cache_entry_type_get_own_property as i32,
                absent,
            );
            if test == PropertyTest::Enumerable {
                let enumerable = self.masm.new_label();
                self.masm.load8(
                    scratch,
                    &Address::new(registers.entry, layout.keyed_lookup_cache_enumerable as i32),
                );
                self.masm.branch32_imm(Condition::NotEqual, scratch, 0, enumerable);
                self.emit_probe_answer(node, false, done);
                self.masm.bind(enumerable);
            }
            self.emit_probe_answer(node, true, done);
            self.masm.bind(absent);
            // NB: Plain objects have the own named properties of their
            //     shapes. Their prototypes may have it, which `in` leaves to
            //     the runtime.
            let object_class = layout.object_class;
            if test != PropertyTest::Any && object_class != 0 {
                let constant = self.graph.constant_value(self.graph.node(node).inputs[0]);
                if !constant.is_some_and(|bits| self.graph.plain_object_constants.contains(&bits)) {
                    self.branch_on_block_class(registers.object, object_class, Condition::NotEqual, probe);
                }
                self.emit_probe_answer(node, false, done);
            } else {
                self.masm.jump(probe);
            }
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
    }

    /// Put the element index in `index`, zero-extended to 64 bits.
    /// For other names, jump to `not_index` with the tagged property key word in `index` for the cache lookup.
    fn emit_element_index(&mut self, node: NodeId, index: Gpr, not_index: Label, probe: Label) {
        let name = self.key_name(node, 1);
        let scratch = self.pinned.scratch;
        let have_index = self.masm.new_label();
        if let KeyName::Value(key) = name {
            self.masm.move32(index, key);
            self.branch_on_tag(Condition::Equal, key, value::INT32_TAG, scratch, have_index);
        }

        self.emit_key_name(name, index, probe);
        // NB: For inline ASCII strings, the low byte encodes the tag and length.
        //     If the length is one, the next byte holds the entire string.
        let layout = self.runtime.layout;
        let one_character = i32::from(layout.utf16_short_string_flag) | (1 << layout.utf16_short_string_length_shift);
        self.masm.and32_imm(scratch, index, 0xff);
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, one_character, not_index);
        self.masm.shr32_imm(scratch, index, 8);
        self.masm.sub32_imm(scratch, scratch, i32::from(b'0'));
        self.masm.branch32_imm(Condition::Above, scratch, 9, not_index);
        self.masm.move32(index, scratch);
        self.masm.bind(have_index);
    }

    /// Test a nonnegative int32 or single-digit string key against dense
    /// storage, where all present entries are enumerable. Missing elements
    /// and holes answer an own property test, but require a prototype lookup
    /// for `in`. Other names fall through with the key in the entry register.
    fn emit_has_element(&mut self, node: NodeId, registers: &CacheRegisters, own: bool, probe: Label, done: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let (address, elements) = (registers.object, registers.shape);
        let index = self
            .graph
            .constant_value(self.graph.node(node).inputs[1])
            .and_then(value::as_int32);
        let not_index = self.masm.new_label();
        let key = match index {
            Some(i) if i < 0 => {
                self.masm.jump(probe);
                return;
            }
            Some(_) => self.input(node, 1),
            None => {
                let key = registers.entry;
                self.emit_element_index(node, key, not_index, probe);
                self.masm.branch_test32(Condition::NonZero, key, 0x8000_0000, probe);
                key
            }
        };
        let exotic = self.masm.new_label();
        self.branch_on_object_flags(
            Condition::NonZero,
            address,
            layout.object_flag_is_typed_array | layout.object_flag_may_interfere,
            exotic,
        );
        self.masm.load8(
            scratch,
            &Address::new(address, layout.object_indexed_storage_kind as i32),
        );
        let absent = self.masm.new_label();
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.indexed_storage_kind_dictionary),
            probe,
        );
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.indexed_storage_kind_none),
            absent,
        );
        self.masm.branch32_memory(
            Condition::BelowOrEqual,
            &Address::new(address, layout.object_indexed_array_like_size as i32),
            key,
            absent,
        );
        // A packed object has every index below the length. Only
        // holey storage needs the capacity check and element load.
        let present = self.masm.new_label();
        self.masm.branch_test32(
            Condition::Zero,
            scratch,
            u32::from(layout.indexed_storage_kind_holey),
            present,
        );
        self.masm
            .load64(elements, &Address::new(address, layout.object_indexed_elements as i32));
        self.masm.branch_test64(Condition::Zero, elements, u64::MAX, absent);
        self.masm.branch32_memory(
            Condition::BelowOrEqual,
            &Address::new(elements, layout.indexed_elements_capacity),
            key,
            absent,
        );
        let element = match index.and_then(|i| i.checked_mul(8)) {
            Some(offset) => Address::new(elements, offset),
            None => self.masm.address_with_index32(elements, key, scratch, Scale::Eight, 0),
        };
        self.masm.load64(scratch, &element);
        self.masm
            .branch64_imm(Condition::Equal, scratch, value::EMPTY as i64, absent);
        self.masm.bind(present);
        self.emit_probe_answer(node, true, done);
        if !own {
            self.masm.bind(absent);
            self.emit_branch_on_no_inherited_elements(address, elements, probe, true);
            self.emit_probe_answer(node, false, done);
        }
        // A typed array with cached data is attached and in bounds.
        // Its indexable length is capped at 2^31, enough for any
        // nonnegative int32 index.
        self.masm.bind(exotic);
        self.branch_on_object_flags(Condition::Zero, address, layout.object_flag_is_typed_array, probe);
        self.masm.branch64_memory_imm(
            Condition::Equal,
            &Address::new(address, layout.typed_array_cached_data_offset as i32),
            layout.typed_array_cached_data_offset_invalid as i64,
            probe,
        );
        self.masm.branch32_memory(
            Condition::Above,
            &Address::new(address, layout.typed_array_indexable_length as i32),
            key,
            present,
        );
        // Typed arrays never inherit integer indices, even for "in".
        if own {
            self.masm.bind(absent);
        }
        self.emit_probe_answer(node, false, done);
        self.masm.bind(not_index);
    }

    pub(in crate::codegen) fn emit_deferred_property_tests(&mut self) {
        let arguments = M::ARGUMENT_GPRS;
        let helpers = self.runtime.intrinsic_helpers;
        let scratch = self.pinned.scratch;
        for DeferredPropertyTest {
            node,
            test,
            entry,
            hit,
            miss,
        } in self.deferred_property_tests.take()
        {
            self.annotate(CodeAnnotation::Deferred(node));
            self.masm.bind(entry);
            let (base, key) = (self.input(node, 0), self.input(node, 1));
            let (address, first, second) = match test {
                PropertyTest::Own => (helpers.has_own_property, base, key),
                PropertyTest::Enumerable => (helpers.property_is_enumerable, base, key),
                PropertyTest::Any => (helpers.has_property, key, base),
            };
            if address == 0 {
                self.masm.jump(miss);
                continue;
            }
            let saved = self.registers_live_across_call(node);
            self.emit_save_across_call(node, &saved);
            self.masm.move64(scratch, second);
            if first != arguments[1] {
                self.masm.move64(arguments[1], first);
            }
            self.masm.move64(arguments[2], scratch);
            self.masm.move64(arguments[0], self.pinned.vm);
            self.masm.call_absolute(address);
            self.masm.move64(scratch, M::RETURN_GPRS[0]);
            self.emit_restore_after_call(node, &saved);
            self.masm
                .branch64_imm(Condition::Equal, scratch, value::EMPTY as i64, miss);
            self.masm.move64(self.output(node), scratch);
            self.masm.jump(hit);
        }
    }
}
