/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Probes of the keyed property lookup caches of instructions and of the
//! VM, like the interpreter's `GetByValue` and `PutByValue` handlers do
//! them for string and symbol keys, and the property tests of
//! `hasOwnProperty` and `in` (`ProbeHasProperty`).

use super::super::Codegen;
use super::super::target_of_probe_answer;
use super::megamorphic::MegamorphicKey;
use super::property::AdditionEntryFields;
use super::property::CacheProbe;
use super::property::CacheRegisters;
use super::property::DeferredCacheProbe;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::ir::NodeId;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;

/// The name a lookup in a VM-wide keyed cache is for: the string in a
/// register, or a name whose identity (the storage word of its fly string)
/// is known when compiling.
#[derive(Debug, Clone, Copy)]
pub(in crate::codegen) enum KeyName {
    Value(Gpr),
    /// Like `Value`, for a value that is known to be a string.
    String(Gpr),
    Identity(u64),
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Looks up the property that the string `key` names on the object in the
    /// object register, whose shape is in the shape register, or its
    /// prototype chain in the VM's keyed property lookup cache,
    /// like the runtime's keyed get does when the access's own cache has
    /// nothing for it (see `RuntimeLayout::keyed_lookup_cache_entries`): puts
    /// the value of its slot, which may be an accessor for the dispatch at
    /// `loaded` (see `emit_native_getter_dispatch()`), or `undefined` where
    /// the entry says the object and its prototype chain have no such
    /// property, in `output` and jumps to `loaded`, or jumps to `miss`.
    /// Clobbers the cache registers and the scratch register.
    fn emit_keyed_lookup_cache_get(
        &mut self,
        key: KeyName,
        registers: CacheRegisters,
        output: Gpr,
        miss: Label,
        loaded: Label,
    ) {
        let layout = self.runtime.layout;
        let entry_type = layout.property_lookup_cache_entry_type_get_own_property;
        let missing = (layout.keyed_lookup_cache_prototype_chain_validity != 0
            && layout.keyed_lookup_cache_prototype != 0)
            .then(|| self.masm.new_label());
        let Some(property) = self.emit_vm_keyed_cache_probe(
            key,
            &registers,
            layout.keyed_lookup_cache_entries,
            entry_type,
            miss,
            missing.unwrap_or(miss),
        ) else {
            return;
        };
        let CacheRegisters { object, shape, entry } = registers;
        let scratch = self.pinned.scratch;
        let load = self.masm.new_label();
        if let Some(missing) = missing {
            self.masm.jump(load);
            self.masm.bind(missing);
            let inherited = self.masm.new_label();
            let entry_type = Address::new(entry, layout.keyed_lookup_cache_entry_type as i32);
            self.masm.branch32_memory_imm(
                Condition::Equal,
                &entry_type,
                layout.property_lookup_cache_entry_type_get_property_in_prototype_chain as i32,
                inherited,
            );
            self.masm.branch32_memory_imm(
                Condition::NotEqual,
                &entry_type,
                layout.property_lookup_cache_entry_type_get_missing_property as i32,
                miss,
            );
            let validity = Address::new(entry, layout.keyed_lookup_cache_prototype_chain_validity as i32);
            self.branch_unless_property_absence_applies(object, shape, &validity, miss);
            self.masm.move_imm64(output, value::UNDEFINED);
            self.masm.jump(loaded);

            // Properties found in a prototype need its chain to be unchanged.
            self.masm.bind(inherited);
            let prototype = Address::new(entry, layout.keyed_lookup_cache_prototype as i32);
            self.load_keyed_prototype_holder(object, shape, &validity, &prototype, miss);
            self.masm.load32(
                scratch,
                &Address::new(entry, layout.keyed_lookup_cache_property_offset as i32),
            );
            self.masm.load64(
                shape,
                &Address::new(object, self.runtime.offsets.object_named_properties as i32),
            );
        }
        // NB: Both kinds of entries leave the address of the property in the shape and scratch registers.
        self.masm.bind(load);
        self.masm.load64(output, &property);
        self.masm.jump(loaded);
    }

    /// Stores `source` into the writable own data property that `key` names
    /// on the object in the object register, whose shape is in the shape
    /// register, or adds it, if the VM's keyed property store cache has the
    /// change or the addition (see
    /// `RuntimeLayout::keyed_store_cache_entries`), and jumps to `done`, or
    /// jumps to `miss`. Uses `storage` for additions, and clobbers the cache
    /// registers and the scratch register.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_keyed_store_cache_put(
        &mut self,
        node: NodeId,
        key: KeyName,
        source: Gpr,
        registers: CacheRegisters,
        storage: Gpr,
        miss: Label,
        done: Label,
    ) {
        let layout = self.runtime.layout;
        let entry_type = layout.property_lookup_cache_entry_type_change_own_property;
        let addition = (layout.keyed_lookup_cache_new_shape != 0).then(|| self.masm.new_label());
        let Some(property) = self.emit_vm_keyed_cache_probe(
            key,
            &registers,
            layout.keyed_store_cache_entries,
            entry_type,
            miss,
            addition.unwrap_or(miss),
        ) else {
            return;
        };
        let entry = registers.entry;
        self.masm.load64(entry, &property);
        self.branch_on_tag(Condition::Equal, entry, value::ACCESSOR_TAG, entry, miss);
        self.store_value_in_cell(&property, source);
        self.masm.jump(done);
        let Some(addition) = addition else {
            return;
        };
        self.masm.bind(addition);
        let fields = AdditionEntryFields {
            entry_type: layout.keyed_lookup_cache_entry_type as i32,
            prototype_chain_validity: layout.keyed_lookup_cache_prototype_chain_validity as i32,
            new_shape: layout.keyed_lookup_cache_new_shape as i32,
            property_offset: layout.keyed_lookup_cache_property_offset as i32,
        };
        self.branch_unless_entry_adds_property(entry, &fields, miss);
        self.emit_add_own_property(node, &registers, fields, source, storage, miss);
        self.masm.jump(done);
    }

    /// Finds the entry with `entry_type` in a VM-wide keyed cache with
    /// `entries` like `emit_vm_keyed_cache_entry()`, and returns the address
    /// of the named property at its offset in the object, which uses the
    /// shape register and the scratch register. Branches to `other_type`
    /// where the entry has another type, and to `miss` where there is none,
    /// and returns nothing (having jumped to `miss`) if `entries` is 0.
    #[allow(clippy::too_many_arguments)]
    fn emit_vm_keyed_cache_probe(
        &mut self,
        key: KeyName,
        registers: &CacheRegisters,
        entries: u64,
        entry_type: u32,
        miss: Label,
        other_type: Label,
    ) -> Option<Address> {
        if !self.emit_vm_keyed_cache_entry(key, registers, entries, miss) {
            return None;
        }
        let CacheRegisters { object, shape, entry } = *registers;
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, layout.keyed_lookup_cache_entry_type as i32),
            entry_type as i32,
            other_type,
        );
        // The own property at the entry's offset.
        self.masm.load32(
            scratch,
            &Address::new(entry, layout.keyed_lookup_cache_property_offset as i32),
        );
        self.masm.load64(
            shape,
            &Address::new(object, self.runtime.offsets.object_named_properties as i32),
        );
        Some(Address::indexed(shape, scratch, Scale::Eight, 0))
    }

    /// The name that input `index` of `node` is for a lookup in a VM-wide
    /// keyed cache.
    fn key_name(&self, node: NodeId, index: usize) -> KeyName {
        let key = self.input(node, index);
        match self.graph.known_tag(self.graph.node(node).inputs[index]) {
            Some(value::STRING_TAG) => KeyName::String(key),
            _ => KeyName::Value(key),
        }
    }

    /// Finds the entry for `key_name` and the shape in the shape register in
    /// a VM-wide keyed cache with `entries` (laid out like the keyed property
    /// lookup cache's), for the shape's dictionary generation, and puts its
    /// address in the entry register. Branches to `miss` otherwise, and
    /// returns false (having jumped to `miss`) if `entries` is 0. Clobbers
    /// the entry register and the scratch register, but not the others.
    pub(in crate::codegen) fn emit_vm_keyed_cache_entry(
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
        // The identity of a string's name is the word of its storage, if that is a fly string; no entry has the
        // storage word of another string.
        let name = entry;
        match key_name {
            KeyName::Value(key) | KeyName::String(key) => {
                if matches!(key_name, KeyName::Value(_)) {
                    self.branch_on_tag(Condition::NotEqual, key, value::STRING_TAG, scratch, miss);
                }
                self.emit_unbox_cell(name, key);
                self.branch_if_string_is_deferred(name, miss);
                self.masm
                    .load64(name, &Address::new(name, layout.primitive_string_storage as i32));
            }
            KeyName::Identity(identity) => self.masm.move_imm64(name, identity),
        }
        // Fold in the last characters of inline strings, as KeyedPropertyLookupCache::entry_index_for does.
        self.masm.shr64_imm(scratch, name, 32);
        self.masm.xor32(scratch, scratch, name);
        self.masm.xor32(scratch, scratch, shape);
        self.emit_keyed_cache_entry_address(scratch, entries);
        self.emit_match_keyed_cache_entry(scratch, name, shape, miss);
        self.masm.move64(entry, scratch);
        let expected = Address::new(entry, layout.keyed_lookup_cache_dictionary_generation as i32);
        self.branch_unless_dictionary_generation_is(shape, expected, scratch, miss);
        true
    }

    /// Puts the address of an entry of a VM-wide keyed cache with `entries` in
    /// `dst`: the one at the top bits of the Fibonacci hash of `dst`, which
    /// has the shape and the folded name mixed.
    pub(super) fn emit_keyed_cache_entry_address(&mut self, dst: Gpr, entries: u64) {
        let layout = self.runtime.layout;
        let entry_size_log2 = layout.keyed_lookup_cache_entry_size.trailing_zeros();
        let bits = layout.keyed_lookup_cache_index_bits;
        self.masm
            .mul32_imm(dst, dst, layout.property_lookup_cache_megamorphic_hash_multiplier);
        self.masm.shr32_imm(dst, dst, (32 - bits - entry_size_log2) as u8);
        self.masm.and32_imm(dst, dst, ((1u32 << bits) - 1) << entry_size_log2);
        self.masm.add64_imm(dst, dst, entries as i64);
    }

    /// Match the primary slot or its neighbor before checking the dictionary generation.
    pub(super) fn emit_match_keyed_cache_entry(&mut self, entry: Gpr, name: Gpr, shape: Gpr, miss: Label) {
        let layout = self.runtime.layout;
        let other = self.masm.new_label();
        let found = self.masm.new_label();
        let key = Address::new(entry, layout.keyed_lookup_cache_name as i32);
        let candidate = Address::new(entry, layout.keyed_lookup_cache_shape as i32);
        self.masm.branch64_memory(Condition::NotEqual, &key, name, other);
        self.masm.branch64_memory(Condition::Equal, &candidate, shape, found);
        self.masm.bind(other);
        self.masm
            .xor64_imm(entry, entry, u64::from(layout.keyed_lookup_cache_entry_size));
        self.masm.branch64_memory(Condition::NotEqual, &key, name, miss);
        self.masm.branch64_memory(Condition::NotEqual, &candidate, shape, miss);
        self.masm.bind(found);
    }

    /// The address of the own named property of `object` that cache entry
    /// `entry` is for. Uses `storage` and the scratch register.
    fn keyed_cache_property_address(&mut self, object: Gpr, entry: Gpr, storage: Gpr) -> Address {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        self.masm.load32(
            scratch,
            &Address::new(entry, layout.property_lookup_cache_entry_property_offset as i32),
        );
        self.masm.load64(
            storage,
            &Address::new(object, self.runtime.offsets.object_named_properties as i32),
        );
        Address::indexed(storage, scratch, Scale::Eight, 0)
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
        let layout = self.runtime.layout;
        let (base, key, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let (object, shape, entry) = (self.temp(node, 0), self.temp(node, 1), self.temp(node, 2));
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
        let lookup_cache = self.masm.new_label();
        let registers = CacheRegisters { object, shape, entry };
        self.probe_cache_entry(
            &registers,
            executable,
            cache,
            MegamorphicKey::Keyed { key },
            lookup_cache,
        )?;
        let (own, missing) = (self.masm.new_label(), self.masm.new_label());
        let entry_type = Address::new(entry, layout.property_lookup_cache_entry_type as i32);
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &entry_type,
            layout.property_lookup_cache_entry_type_get_own_property as i32,
            own,
        );
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &entry_type,
            layout.property_lookup_cache_entry_type_get_missing_property as i32,
            missing,
        );
        // Properties found in a prototype need its chain to be unchanged.
        let prototype = Address::new(entry, layout.property_lookup_cache_entry_prototype as i32);
        self.masm.branch64_memory_imm(Condition::Equal, &prototype, 0, own);
        let validity = Address::new(
            entry,
            layout.property_lookup_cache_entry_prototype_chain_validity as i32,
        );
        self.load_keyed_prototype_holder(object, shape, &validity, &prototype, fail);
        self.masm.bind(own);
        let property = self.keyed_cache_property_address(object, entry, shape);
        self.masm.load64(output, &property);
        let loaded = self.masm.new_label();
        self.masm.bind(loaded);
        self.emit_native_getter_dispatch(base, &registers, output, native_getters, done, fail);
        self.masm.jump(done);

        self.masm.bind(missing);
        let validity = Address::new(
            entry,
            layout.property_lookup_cache_entry_prototype_chain_validity as i32,
        );
        self.branch_unless_property_absence_applies(object, shape, &validity, fail);
        self.masm.move_imm64(output, value::UNDEFINED);
        self.masm.jump(done);

        self.masm.bind(lookup_cache);
        let key = self.key_name(node, 1);
        self.emit_keyed_lookup_cache_get(key, registers, output, fail, loaded);

        // Numbers and booleans have no own properties, so the caches have
        // entries for the shapes of their prototypes.
        // NB: Strings do have some, whose keys the caches know nothing of.
        self.masm.bind(primitive);
        if self.graph.known_tag(self.graph.node(node).inputs[0]) != Some(value::OBJECT_TAG) {
            let snapshot = &self.snapshot.executables[executable as usize];
            let prototypes = [
                (value::INT32_TAG, snapshot.number_prototype),
                (value::BOOLEAN_TAG, snapshot.boolean_prototype),
            ];
            self.masm.shr64_imm(self.pinned.scratch, base, value::TAG_SHIFT);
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
        let layout = self.runtime.layout;
        let (key, source) = (self.input(node, 1), self.input(node, 2));
        let output = self.output(node);
        let (object, shape, entry, storage) = (
            self.temp(node, 0),
            self.temp(node, 1),
            self.temp(node, 2),
            self.temp(node, 3),
        );
        let (failure, stored, done) = (self.probe_failure_label(), self.masm.new_label(), self.masm.new_label());
        let fail = failure.0;
        self.unbox_object_input_or_branch(object, node, 0, fail);
        let store_cache = self.masm.new_label();
        let registers = CacheRegisters { object, shape, entry };
        self.probe_cache_entry(
            &registers,
            executable,
            cache,
            MegamorphicKey::Keyed { key },
            store_cache,
        )?;
        self.branch_if_inherited_entry(entry, fail);
        let add = self.masm.new_label();
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &Address::new(entry, layout.property_lookup_cache_entry_type as i32),
            layout.property_lookup_cache_entry_type_add_own_property as i32,
            add,
        );
        self.masm.branch_test8_memory(
            Condition::Zero,
            &Address::new(entry, layout.property_lookup_cache_entry_writes_data_property as i32),
            fail,
        );
        // NB: The address uses the scratch register, so the tag check must not.
        let property = self.keyed_cache_property_address(object, entry, shape);
        self.masm.load64(entry, &property);
        self.branch_on_tag(Condition::Equal, entry, value::ACCESSOR_TAG, entry, fail);
        self.store_value_in_cell(&property, source);
        self.masm.jump(stored);

        self.masm.bind(add);
        let fields = self.site_addition_entry_fields();
        self.emit_add_own_property(node, &registers, fields, source, storage, fail);
        self.masm.jump(stored);

        self.masm.bind(store_cache);
        let key = self.key_name(node, 1);
        self.emit_keyed_store_cache_put(node, key, source, registers, storage, fail, stored);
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
        let registers = CacheRegisters {
            object: self.temp(node, 0),
            shape: self.temp(node, 1),
            entry: self.temp(node, 2),
        };
        let storage = self.temp(node, 3);
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let fail = failure.0;
        self.unbox_object_input_or_branch(registers.object, node, 0, fail);
        // NB: The embedder has a say in what gets private elements.
        self.masm.load16(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_flags as i32),
        );
        let platform_object = u32::from(self.runtime.layout.object_flag_is_platform_object);
        self.masm
            .branch_test32(Condition::NonZero, registers.shape, platform_object, fail);
        let key = MegamorphicKey::Keyed { key };
        self.probe_cache_entry(&registers, executable, cache, key, fail)?;
        self.branch_if_inherited_entry(registers.entry, fail);
        let fields = self.site_addition_entry_fields();
        self.branch_unless_entry_adds_property(registers.entry, &fields, fail);
        self.emit_add_own_property(node, &registers, fields, source, storage, fail);
        self.finish_store_probe(output, failure, done);
        Ok(())
    }

    /// A `ProbeHasProperty` node: whether the object in input 0 has the
    /// property the key in input 1 names, as its own (if `own`) or at all,
    /// where the VM can tell without running code. Inline: own properties
    /// the VM's keyed lookup cache has for the shape and a string key,
    /// absent ones of plain objects (which have only the properties of
    /// their shape), and elements of packed or holey storage. The
    /// runtime's helper answers out of line otherwise.
    pub(in crate::codegen) fn emit_probe_has_property(&mut self, node: NodeId, own: bool) {
        let (key, output) = (self.input(node, 1), self.output(node));
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let registers = CacheRegisters {
            object: self.temp(node, 0),
            shape: self.temp(node, 1),
            entry: self.temp(node, 2),
        };
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let probe = self.masm.new_label();
        self.deferred_cache_probes.push(DeferredCacheProbe {
            node,
            executable: 0,
            probe: CacheProbe::HasProperty { own },
            entry: probe,
            hit: done,
            miss: failure.0,
        });
        self.unbox_object_input_or_branch(registers.object, node, 0, failure.0);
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
        // NB: An element of the storage is an own property. A key that is
        //     known to be no int32 names none.
        let key_tag = self.graph.known_tag(self.graph.node(node).inputs[1]);
        if key_tag.is_none_or(|tag| tag == value::INT32_TAG) {
            self.emit_has_element(node, key, &registers, probe, done);
        }
        self.emit_load_compressed_cell(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_shape as i32),
        );
        if self.emit_vm_keyed_cache_entry(
            self.key_name(node, 1),
            &registers,
            layout.keyed_lookup_cache_entries,
            probe,
        ) {
            let absent = self.masm.new_label();
            self.masm.branch32_memory_imm(
                Condition::NotEqual,
                &Address::new(registers.entry, layout.keyed_lookup_cache_entry_type as i32),
                layout.property_lookup_cache_entry_type_get_own_property as i32,
                absent,
            );
            self.emit_probe_answer(node, true, done);
            self.masm.bind(absent);
            // NB: Plain objects have the own string-keyed properties of their
            //     shapes. Their prototypes may have it, which `in` leaves to
            //     the runtime.
            let object_class = layout.object_class;
            if own && object_class != 0 {
                self.emit_load_class(scratch, registers.object);
                self.masm
                    .branch64_imm(Condition::NotEqual, scratch, object_class as i64, probe);
                self.emit_probe_answer(node, false, done);
            } else {
                self.masm.jump(probe);
            }
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
    }

    /// For an int32 `key` that is not negative and the index of an element
    /// that the packed or holey storage of the object in the object register
    /// has (no hole), ends the probe `node` with true. Branches to
    /// `probe` for other int32 keys, and continues for other keys. Clobbers
    /// the shape register and the scratch register.
    fn emit_has_element(&mut self, node: NodeId, key: Gpr, registers: &CacheRegisters, probe: Label, done: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let (address, elements) = (registers.object, registers.shape);
        let not_index = self.masm.new_label();
        self.branch_on_tag(Condition::NotEqual, key, value::INT32_TAG, scratch, not_index);
        self.masm.branch_test32(Condition::NonZero, key, 0x8000_0000, probe);
        self.masm.load16(
            scratch,
            &Address::new(address, self.runtime.offsets.object_flags as i32),
        );
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.object_flag_is_typed_array | layout.object_flag_may_interfere),
            probe,
        );
        self.masm.load8(
            scratch,
            &Address::new(address, layout.object_indexed_storage_kind as i32),
        );
        let checked_kind = self.masm.new_label();
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.indexed_storage_kind_packed),
            checked_kind,
        );
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            i32::from(layout.indexed_storage_kind_holey),
            probe,
        );
        self.masm.bind(checked_kind);
        self.masm.load32(
            scratch,
            &Address::new(address, layout.object_indexed_array_like_size as i32),
        );
        self.masm.branch32(Condition::AboveOrEqual, key, scratch, probe);
        self.masm
            .load64(elements, &Address::new(address, layout.object_indexed_elements as i32));
        self.masm.branch_test64(Condition::Zero, elements, u64::MAX, probe);
        self.masm
            .load32(scratch, &Address::new(elements, layout.indexed_elements_capacity));
        self.masm.branch32(Condition::AboveOrEqual, key, scratch, probe);
        let element = self.masm.address_with_index32(elements, key, scratch, Scale::Eight, 0);
        self.masm.load64(scratch, &element);
        // NB: Holes of holey storage are empty values, which the runtime
        //     looks up in the prototype chain.
        self.masm
            .branch64_imm(Condition::Equal, scratch, value::EMPTY as i64, probe);
        self.emit_probe_answer(node, true, done);
        self.masm.bind(not_index);
    }
}
