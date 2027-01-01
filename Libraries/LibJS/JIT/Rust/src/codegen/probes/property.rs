/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Probes of the interpreter's property caches. Local and VM cache entries
//! have the same layout, so named and keyed accesses can use the same code
//! to read a property, update it or add it.

use super::super::Codegen;
use super::super::RegisterList;
use super::super::slow_path_calls::slow_path_saved_registers;
use super::keyed::KeyName;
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
use crate::snapshot::PropertyCacheKind;

/// The registers of a cache fast path.
pub(super) struct CacheRegisters {
    pub(super) object: Gpr,
    pub(super) shape: Gpr,
    pub(super) entry: Gpr,
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    pub(super) fn cache_registers(&self, node: NodeId) -> CacheRegisters {
        CacheRegisters {
            object: self.temp(node, 0),
            shape: self.temp(node, 1),
            entry: self.temp(node, 2),
        }
    }

    /// The cache words live in the executable's separately allocated SliceBlock, which stays put when
    /// the collector moves the executable. Only the address of the word is constant. Its contents can
    /// change tier or be cleared between probes.
    fn property_cache_address(&mut self, dst: Gpr, executable: u32, cache_index: u32) -> Result<(), CompileFailure> {
        let owner = &self.snapshot.executables[executable as usize];
        // The running frame keeps its executable alive. Inlined callees need an embedded reference.
        if executable != 0 && self.embedded.index_of(owner.cell).is_none() {
            return Err(CompileFailure::CodeGeneration);
        }
        let address = owner.property_caches_address + 8 * u64::from(cache_index);
        self.masm.move_imm64(dst, address);
        Ok(())
    }

    /// Probe the instruction's cache. The caller has loaded the object's shape. For a keyed
    /// access the entry must also match the key in `key`. Misses leave the shape intact.
    pub(super) fn probe_local_cache_entry(
        &mut self,
        registers: &CacheRegisters,
        executable: u32,
        cache_index: u32,
        key: Option<Gpr>,
        miss: Label,
    ) -> Result<(), CompileFailure> {
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let &CacheRegisters { shape, entry, .. } = registers;
        let found = self.masm.new_label();
        self.property_cache_address(entry, executable, cache_index)?;
        self.masm.load64(scratch, &Address::new(entry, 0));
        self.masm
            .and64_imm(entry, scratch, layout.property_lookup_cache_data_pointer_mask);
        self.masm.branch_test64(Condition::Zero, entry, u64::MAX, miss);
        self.branch_if_entry_matches(entry, shape, key, found);

        self.masm
            .and64_imm(scratch, scratch, !layout.property_lookup_cache_data_pointer_mask);
        self.masm.branch64_imm(
            Condition::NotEqual,
            scratch,
            layout.property_lookup_cache_polymorphic_tag as i64,
            miss,
        );
        for _ in 1..layout.property_lookup_cache_polymorphic_entry_count {
            self.masm
                .add64_imm(entry, entry, i64::from(layout.property_lookup_cache_entry_size));
            self.branch_if_entry_matches(entry, shape, key, found);
        }
        self.masm.jump(miss);
        self.masm.bind(found);
        self.branch_unless_dictionary_generation_matches(shape, entry, miss);
        Ok(())
    }

    /// Branches to `found` if cache entry `candidate` applies to objects of
    /// the shape in `shape` and, for keyed accesses, the key.
    fn branch_if_entry_matches(&mut self, candidate: Gpr, shape: Gpr, key: Option<Gpr>, found: Label) {
        let next = self.masm.new_label();
        if let Some(key) = key {
            let entry_key = Address::new(candidate, self.runtime.layout.property_lookup_cache_entry_key as i32);
            self.masm.branch64_memory(Condition::NotEqual, &entry_key, key, next);
        }
        let candidate_shape = Address::new(candidate, self.runtime.layout.property_lookup_cache_entry_shape as i32);
        self.masm
            .branch64_memory(Condition::Equal, &candidate_shape, shape, found);
        self.masm.bind(next);
    }

    pub(super) fn cache_was_megamorphic(&self, executable: u32, cache_index: u32) -> bool {
        self.snapshot[self.snapshot.executables[executable as usize].property_caches]
            .get(cache_index as usize)
            .is_some_and(|cache| cache.kind == PropertyCacheKind::Megamorphic)
    }

    /// A named access starts using the shared VM cache when its local cache fills up.
    fn probe_named_cache_entry(
        &mut self,
        registers: &CacheRegisters,
        executable: u32,
        cache_index: u32,
        property: u32,
        vm_entries: u64,
        miss: Label,
    ) -> Result<(), CompileFailure> {
        self.emit_load_compressed_cell(
            registers.shape,
            &Address::new(registers.object, self.runtime.offsets.object_shape as i32),
        );
        let snapshot = &self.snapshot.executables[executable as usize];
        if self.cache_was_megamorphic(executable, cache_index)
            && let Some(&name) = self.snapshot[snapshot.property_key_names].get(property as usize)
            && name != 0
        {
            self.emit_vm_keyed_cache_entry(KeyName::Identity(name), registers, vm_entries, miss);
            return Ok(());
        }
        self.probe_local_cache_entry(registers, executable, cache_index, None, miss)
    }

    /// Branches to `miss` if the cache entry in `entry` is for a property of
    /// a prototype.
    pub(super) fn branch_if_inherited_entry(&mut self, entry: Gpr, miss: Label) {
        self.masm.branch64_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, self.runtime.layout.property_lookup_cache_entry_prototype as i32),
            0,
            miss,
        );
    }

    /// For the `GetPropertyInPrototypeChain` entry in `registers.entry`:
    /// branches to `miss` unless the prototype chain is unchanged, and puts
    /// the object that has the property in `registers.object`. That is the
    /// entry's prototype, or the object itself in an entry without one, which
    /// is for the value an accessor of the chain keeps on the object. The
    /// entry applies to every object of the shape: objects that answer for
    /// some keys before their prototype chain does, like typed arrays, share
    /// shapes only with objects of their own class (see the NB at the root
    /// shapes of `Intrinsics`). Clobbers the shape register and the scratch
    /// register.
    pub(super) fn load_inherited_property_holder(&mut self, registers: &CacheRegisters, miss: Label) {
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let &CacheRegisters { object, shape, entry } = registers;
        self.masm.load64(
            shape,
            &Address::new(
                entry,
                layout.property_lookup_cache_entry_prototype_chain_validity as i32,
            ),
        );
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, miss);
        self.branch_unless_prototype_chain_valid(shape, miss);
        let holder_is_object = self.masm.new_label();
        self.masm.load64(
            scratch,
            &Address::new(entry, layout.property_lookup_cache_entry_prototype as i32),
        );
        self.masm
            .branch_test64(Condition::Zero, scratch, u64::MAX, holder_is_object);
        self.masm.move64(object, scratch);
        self.masm.bind(holder_is_object);
    }

    /// Branches to `miss` unless the dictionary generation of the shape in
    /// `shape` is the cache entry's. Clobbers the scratch register.
    pub(super) fn branch_unless_dictionary_generation_matches(&mut self, shape: Gpr, entry: Gpr, miss: Label) {
        let expected = Address::new(
            entry,
            self.runtime.layout.property_lookup_cache_entry_dictionary_generation as i32,
        );
        self.branch_unless_dictionary_generation_is(shape, expected, self.pinned.scratch, miss);
    }

    /// The address of the named property of `holder` the cache entry is for.
    /// Uses the shape register and the scratch register.
    pub(super) fn cached_property_address(&mut self, registers: &CacheRegisters, holder: Gpr) -> Address {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        self.masm.load32(
            scratch,
            &Address::new(
                registers.entry,
                layout.property_lookup_cache_entry_property_offset as i32,
            ),
        );
        self.masm.load64(
            registers.shape,
            &Address::new(holder, self.runtime.offsets.object_named_properties as i32),
        );
        Address::indexed(registers.shape, scratch, Scale::Eight, 0)
    }

    /// Branches to `miss` unless a `GetMissingProperty` entry for the shape
    /// of `object`, whose prototype chain validity is at `validity`, applies
    /// to it, like `get_with_property_lookup_cache()`: the object must have
    /// no other properties than those of its shape (see
    /// `branch_unless_cacheable_for_property_absence()`), and the property
    /// must also be missing from an unchanged prototype chain. Clobbers
    /// `shape` and the scratch register.
    pub(super) fn branch_unless_property_absence_applies(
        &mut self,
        object: Gpr,
        shape: Gpr,
        validity: &Address,
        miss: Label,
    ) {
        self.branch_unless_cacheable_for_property_absence(object, miss);
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        let (has_chain, done) = (self.masm.new_label(), self.masm.new_label());
        self.masm.load64(shape, validity);
        self.masm.branch_test64(Condition::NonZero, shape, u64::MAX, has_chain);
        // Entries without a prototype chain validity are for shapes without
        // a prototype.
        self.emit_load_compressed_cell(shape, &Address::new(object, offsets.object_shape as i32));
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(shape, layout.shape_prototype as i32),
            0,
            miss,
        );
        self.masm.jump(done);
        self.masm.bind(has_chain);
        self.branch_unless_prototype_chain_valid(shape, miss);
        self.masm.bind(done);
    }

    /// Branches to `miss` unless the object `object` has no other properties
    /// than those of its shape, for the names `GetMissingProperty` entries
    /// can be for.
    pub(in crate::codegen) fn branch_unless_cacheable_for_property_absence(&mut self, object: Gpr, miss: Label) {
        self.branch_on_object_flags(
            Condition::NonZero,
            object,
            self.runtime.layout.object_flag_has_properties_beyond_shape,
            miss,
        );
    }

    /// Checks the value a property probe found for the receiver in `base`,
    /// in `output`: a data value is the result, and so is an accessor whose
    /// getter is one of the raw native functions of `native_getters` (see
    /// `Op::ProbePropertyCache`) where the receiver is an object. For a
    /// direct getter the output then is the field it reads, and for the
    /// others the accessor, whose calls the graph makes. Other accessors
    /// jump to `fail`. Results jump to `done` or fall through. Clobbers the
    /// cache registers.
    fn emit_native_getter_dispatch(
        &mut self,
        base: Gpr,
        registers: &CacheRegisters,
        output: Gpr,
        native_getters: &[(CellId, Option<&DirectGetter>)],
        done: Label,
        fail: Label,
    ) {
        let &CacheRegisters { object, shape, entry } = registers;
        let scratch = self.pinned.scratch;
        if native_getters.is_empty() {
            self.branch_on_tag(Condition::Equal, output, value::ACCESSOR_TAG, scratch, fail);
            return;
        }
        self.branch_on_tag(Condition::NotEqual, output, value::ACCESSOR_TAG, scratch, done);
        self.emit_unbox_cell(entry, output);
        self.unbox_object_or_branch(object, base, fail);
        let getter = Address::new(entry, self.runtime.offsets.accessor_getter as i32);
        for (index, &(function, descriptor)) in native_getters.iter().enumerate() {
            let last = index + 1 == native_getters.len();
            let next = if last { fail } else { self.masm.new_label() };
            self.masm
                .branch32_memory_cell(Condition::NotEqual, &getter, function.compressed(), next);
            // NB: The graph calls the other getters with the accessor in the output, which it checks again.
            if let Some(descriptor) = descriptor {
                self.emit_boxed_getter(object, descriptor, shape, output, fail);
            }
            if !last {
                self.masm.jump(done);
                self.masm.bind(next);
            }
        }
    }

    /// A `ProbePropertyCache` node looks up the shape of the object (or the
    /// prototype of a string, number or boolean) and returns a data property,
    /// a direct getter result, the accessor of another native getter (which
    /// the graph calls) or `undefined` for an absent property.
    pub(in crate::codegen) fn emit_probe_property_cache(
        &mut self,
        node: NodeId,
        executable: u32,
        cache_index: u32,
        property: u32,
        native_getters: &[(CellId, Option<&DirectGetter>)],
    ) -> Result<(), CompileFailure> {
        let output = self.output(node);
        let scratch = self.pinned.scratch;
        let registers = self.cache_registers(node);
        let object = registers.object;
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let fail = failure.0;
        let base = self.input(node, 0);
        let (is_object, have_object) = (self.masm.new_label(), self.masm.new_label());
        if self.graph.known_input_tag(node, 0) != Some(value::OBJECT_TAG) {
            self.extract_tag(scratch, base);
            let snapshot = &self.snapshot.executables[executable as usize];
            let prototypes = [
                (value::STRING_TAG, snapshot.string_prototype),
                (value::INT32_TAG, snapshot.number_prototype),
                (value::BOOLEAN_TAG, snapshot.boolean_prototype),
            ];
            self.branch_on_extracted_tag(Condition::Equal, scratch, value::OBJECT_TAG, is_object);
            self.emit_primitive_prototype(object, prototypes, have_object, fail);
        }
        self.masm.bind(is_object);
        self.emit_unbox_cell(object, base);
        self.masm.bind(have_object);
        self.probe_named_cache_entry(
            &registers,
            executable,
            cache_index,
            property,
            self.runtime.layout.keyed_lookup_cache_entries,
            fail,
        )?;
        self.emit_cached_get(node, &registers, native_getters, done, fail);
        self.bind_probe_failure(output, value::EMPTY, failure, done);
        Ok(())
    }

    /// Read a matching entry. Check the prototype chain for inherited and missing properties.
    pub(super) fn emit_cached_get(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        native_getters: &[(CellId, Option<&DirectGetter>)],
        done: Label,
        miss: Label,
    ) {
        let &CacheRegisters { object, shape, entry } = registers;
        let layout = self.runtime.layout;
        let output = self.output(node);
        let base = self.input(node, 0);
        let own = self.masm.new_label();
        let inherited = self.masm.new_label();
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
            layout.property_lookup_cache_entry_type_get_property_in_prototype_chain as i32,
            inherited,
        );
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &entry_type,
            layout.property_lookup_cache_entry_type_get_missing_property as i32,
            miss,
        );

        let validity = Address::new(
            entry,
            layout.property_lookup_cache_entry_prototype_chain_validity as i32,
        );
        self.branch_unless_property_absence_applies(object, shape, &validity, miss);
        self.masm.move_imm64(output, value::UNDEFINED);
        self.masm.jump(done);

        self.masm.bind(inherited);
        self.load_inherited_property_holder(registers, miss);
        self.masm.bind(own);
        let property = self.cached_property_address(registers, object);
        self.masm.load64(output, &property);
        self.emit_native_getter_dispatch(base, registers, output, native_getters, done, miss);
    }

    /// Puts the prototype for a primitive whose tag `extract_tag()` put in
    /// the scratch register in `object` and jumps to `found`, or jumps to
    /// `fail` if `prototypes`, by tag (int32 for all numbers), has none.
    /// Clobbers the scratch register.
    pub(in crate::codegen) fn emit_primitive_prototype<const COUNT: usize>(
        &mut self,
        object: Gpr,
        prototypes: [(u16, Option<CellId>); COUNT],
        found: Label,
        fail: Label,
    ) {
        let scratch = self.pinned.scratch;
        let prototypes = prototypes.map(|(tag, prototype)| Some((tag, prototype?, self.masm.new_label())));
        for (tag, _, label) in prototypes.iter().flatten() {
            self.branch_on_extracted_tag(Condition::Equal, scratch, *tag, *label);
        }
        // Doubles are numbers too.
        if let Some((_, _, number)) = prototypes.iter().flatten().find(|(tag, ..)| *tag == value::INT32_TAG) {
            self.branch_on_base_tag_bits(Condition::NotEqual, scratch, *number);
        }
        self.masm.jump(fail);
        for (_, prototype, label) in prototypes.into_iter().flatten() {
            self.masm.bind(label);
            self.move_cell(object, prototype);
            self.masm.jump(found);
        }
    }

    /// A `ProbePropertyStore` node.
    pub(in crate::codegen) fn emit_probe_property_store(
        &mut self,
        node: NodeId,
        executable: u32,
        cache_index: u32,
        name_index: u32,
    ) -> Result<(), CompileFailure> {
        let (source, output) = (self.input(node, 1), self.output(node));
        let registers = self.cache_registers(node);
        let (failure, stored, done) = (self.probe_failure_label(), self.masm.new_label(), self.masm.new_label());
        self.unbox_object_input_or_branch(registers.object, node, 0, failure.0);
        self.probe_named_cache_entry(
            &registers,
            executable,
            cache_index,
            name_index,
            self.runtime.layout.keyed_store_cache_entries,
            failure.0,
        )?;
        self.emit_cached_store(node, &registers, source, stored, failure.0);
        self.masm.bind(stored);
        self.finish_store_probe(output, failure, done);
        Ok(())
    }

    /// Write a matching entry for an own data property or a property addition.
    pub(super) fn emit_cached_store(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        source: Gpr,
        stored: Label,
        miss: Label,
    ) {
        let &CacheRegisters { object, entry, .. } = registers;
        let layout = self.runtime.layout;
        self.branch_if_inherited_entry(entry, miss);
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
            u8::MAX,
            miss,
        );
        // NB: The address uses the scratch register, so the tag check must not.
        let property = self.cached_property_address(registers, object);
        self.masm.load64(entry, &property);
        self.branch_on_tag(Condition::Equal, entry, value::ACCESSOR_TAG, entry, miss);
        self.store_value_in_cell(&property, source);
        self.masm.jump(stored);

        self.masm.bind(add);
        self.emit_add_own_property(node, registers, source, miss);
    }

    /// Branches to `miss` unless the entry in register `entry` is an
    /// `AddOwnProperty` entry.
    pub(super) fn branch_unless_entry_adds_property(&mut self, entry: Gpr, miss: Label) {
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, self.runtime.layout.property_lookup_cache_entry_type as i32),
            self.runtime.layout.property_lookup_cache_entry_type_add_own_property as i32,
            miss,
        );
    }

    /// Adopt the new shape and initialize the slot of an `AddOwnProperty` entry.
    pub(super) fn emit_add_own_property(&mut self, node: NodeId, registers: &CacheRegisters, source: Gpr, miss: Label) {
        let storage = self.temp(node, 3);
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let offsets = self.runtime.offsets;
        let &CacheRegisters { object, shape, entry } = registers;

        // Objects that may cache property additions, without a magical length
        // (whose additions depend on the key).
        let flags = layout.object_flag_may_interfere
            | layout.object_flag_requires_slow_add_own_property
            | layout.object_flag_has_magical_length;
        self.branch_on_object_flags(Condition::NonZero, object, flags, miss);
        let valid_chain = self.masm.new_label();
        self.masm.load64(
            shape,
            &Address::new(
                entry,
                layout.property_lookup_cache_entry_prototype_chain_validity as i32,
            ),
        );
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, valid_chain);
        self.branch_unless_prototype_chain_valid(shape, miss);
        self.masm.bind(valid_chain);
        self.masm.load64(
            shape,
            &Address::new(entry, layout.property_lookup_cache_entry_new_shape as i32),
        );
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, miss);

        // The capacity of the inline or heap storage must hold every
        // property of the new shape.
        let heap_storage = self.masm.new_label();
        let check_capacity = self.masm.new_label();
        self.masm
            .load64(storage, &Address::new(object, offsets.object_named_properties as i32));
        // NB: Inline storage starts at one of two offsets, within the object. Heap storage is outside of it.
        self.masm.sub64(scratch, storage, object);
        self.masm.branch64_imm(
            Condition::Above,
            scratch,
            i64::from(self.runtime.object_allocation.inline_storage_offset),
            heap_storage,
        );
        self.masm.load8(
            scratch,
            &Address::new(object, self.runtime.object_allocation.inline_capacity_offset as i32),
        );
        self.masm.jump(check_capacity);
        self.masm.bind(heap_storage);
        self.masm
            .load32(scratch, &Address::new(storage, layout.named_properties_capacity));
        self.masm.bind(check_capacity);
        let has_room = self.masm.new_label();
        self.masm.branch32_memory(
            Condition::BelowOrEqual,
            &Address::new(shape, layout.shape_property_count as i32),
            scratch,
            has_room,
        );
        if self.runtime.grow_named_storage == 0 {
            self.masm.jump(miss);
        } else {
            // Storage allocation cannot collect, so we can finish the cached store after
            // the call. Preserve its inputs even if they are dead after this node.
            let live = self
                .allocation
                .node(node)
                .live_gprs
                .with(object)
                .with(shape)
                .with(entry)
                .with(source);
            let saved: RegisterList<Gpr> = live.intersection(slow_path_saved_registers::<M>()).iter().collect();
            self.emit_save_across_call(node, &saved);
            self.masm.move64(scratch, shape);
            self.masm.move64(M::ARGUMENT_GPRS[0], object);
            self.masm.move64(M::ARGUMENT_GPRS[1], scratch);
            self.masm.call_absolute(self.runtime.grow_named_storage);
            self.masm.move64(storage, M::RETURN_GPRS[0]);
            self.emit_restore_after_call(node, &saved);
        }
        self.masm.bind(has_room);
        let shape_field = Address::new(object, offsets.object_shape as i32);
        self.store_compressed_cell_in_cell(&shape_field, shape, shape);
        self.masm.load32(
            scratch,
            &Address::new(entry, layout.property_lookup_cache_entry_property_offset as i32),
        );
        self.store_value_in_cell(&Address::indexed(storage, scratch, Scale::Eight, 0), source);
    }
}
