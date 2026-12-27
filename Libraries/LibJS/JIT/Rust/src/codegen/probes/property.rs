/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Probes of the interpreter's property lookup caches, like its `GetById`
//! and `PutById` handlers do them: the most recently used cache entry (and
//! the entries of polymorphic and megamorphic caches) inline, the other
//! entries out of line by the runtime's cache probe.

use super::super::CodeAnnotation;
use super::super::Codegen;
use super::super::RegisterList;
use super::super::slow_path_calls::slow_path_saved_registers;
use super::keyed::KeyName;
use super::megamorphic::MegamorphicKey;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::bytecode::Instruction;
use crate::ir::NodeId;
use crate::ir::value;
use crate::regalloc::Location;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;
use crate::snapshot::PropertyCacheKind;

/// A probe of all entries of a property lookup cache by the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::codegen) enum CacheProbe {
    GetById {
        cache: u32,
    },
    PutById {
        pc: u32,
    },
    /// The runtime's `hasOwnProperty` (if `own`) or `in` helper, which
    /// takes the object in input 0 and the key in input 1.
    HasProperty {
        own: bool,
    },
}

/// A runtime probe of a cache probe node, out of line: from `entry`, it
/// continues at `hit` if the runtime's probe did what the node does, and at
/// `miss` otherwise.
pub(in crate::codegen) struct DeferredCacheProbe {
    pub(in crate::codegen) node: NodeId,
    pub(in crate::codegen) executable: u32,
    pub(in crate::codegen) probe: CacheProbe,
    pub(in crate::codegen) entry: Label,
    pub(in crate::codegen) hit: Label,
    pub(in crate::codegen) miss: Label,
}

/// A probe of the VM's keyed caches for a megamorphic named access, out of
/// line: the hit path of the access's own cache stays as short as without
/// it. It starts at `entry`, where the access's own cache had no entry.
pub(in crate::codegen) struct DeferredVmCacheProbe {
    pub(in crate::codegen) node: NodeId,
    pub(in crate::codegen) entry: Label,
    pub(in crate::codegen) probe: VmCacheProbe,
}

/// What a `DeferredVmCacheProbe` does with its arguments, which are those of
/// `emit_vm_named_cache_get()` (and for its lessons, the cache of the get) for
/// gets and of `emit_keyed_store_cache_put()` for puts.
pub(in crate::codegen) enum VmCacheProbe {
    Get {
        executable: u32,
        cache: u32,
        name: u64,
        output: Gpr,
        loaded: Label,
        miss: Label,
    },
    Put {
        name: u64,
        source: Gpr,
        storage: Gpr,
        miss: Label,
        stored: Label,
    },
}

/// The bytes of the record the `PutById` cache probe takes: the base and
/// the value.
pub(in crate::codegen) const PUT_BY_ID_RECORD_BYTES: u32 = 16;

/// The registers of a cache fast path.
pub(in crate::codegen) struct CacheRegisters {
    pub(in crate::codegen) object: Gpr,
    pub(in crate::codegen) shape: Gpr,
    pub(in crate::codegen) entry: Gpr,
}

/// The offsets in a cache entry of the parts of an addition (see
/// `Codegen::emit_add_own_property()`).
#[derive(Clone, Copy)]
pub(super) struct AdditionEntryFields {
    pub entry_type: i32,
    pub prototype_chain_validity: i32,
    pub new_shape: i32,
    pub property_offset: i32,
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    fn cache_registers(&self, node: NodeId) -> CacheRegisters {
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

    /// Finds the cache entry for the object's shape and, for keyed accesses,
    /// the key. The object and its shape are in their registers in any case,
    /// for probes of the VM's caches to start from at `miss`. Clobbers the
    /// scratch register.
    pub(super) fn probe_cache_entry(
        &mut self,
        registers: &CacheRegisters,
        executable: u32,
        cache_index: u32,
        key: MegamorphicKey,
        miss: Label,
    ) -> Result<(), CompileFailure> {
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let &CacheRegisters { object, shape, entry } = registers;
        let found = self.masm.new_label();
        self.property_cache_address(entry, executable, cache_index)?;
        self.masm.load64(entry, &Address::new(entry, 0));
        self.emit_load_compressed_cell(shape, &Address::new(object, self.runtime.offsets.object_shape as i32));
        let tag_mask = !layout.property_lookup_cache_data_pointer_mask;
        if self.cache_was_megamorphic(executable, cache_index) {
            // A megamorphic cache already holds the most recent entry in its tables. If the
            // cache was cleared or stopped caching keys, the tag check takes the miss path.
            // OPTIMIZATION: Without the expected tag, the low bits are zero only if they held it.
            self.masm
                .sub64_imm(entry, entry, layout.property_lookup_cache_megamorphic_tag as i64);
            self.masm.branch_test64(Condition::NonZero, entry, tag_mask, miss);
            self.emit_megamorphic_cache_lookup(shape, entry, key, found, miss);
        } else {
            self.masm.move64(scratch, entry);
            self.masm
                .and64_imm(entry, entry, layout.property_lookup_cache_data_pointer_mask);
            // Empty and generic keyed caches both have a null data pointer.
            self.masm.branch_test64(Condition::Zero, entry, u64::MAX, miss);
            self.branch_if_entry_matches(entry, shape, key, found);
            self.probe_entries_after_first(registers, false, key, found, miss);
        }
        self.branch_unless_dictionary_generation_matches(shape, entry, miss);
        Ok(())
    }

    fn cache_was_megamorphic(&self, executable: u32, cache_index: u32) -> bool {
        self.snapshot[self.snapshot.executables[executable as usize].property_caches]
            .get(cache_index as usize)
            .is_some_and(|cache| cache.kind == PropertyCacheKind::Megamorphic)
    }

    /// Finds the cache entry like `probe_cache_entry()` where the first one, whose address is in `registers.entry`,
    /// does not match. The scratch register has the word of the cache, and the shape is in its register. Continues at
    /// `found`, which this binds.
    fn probe_entries_after_first(
        &mut self,
        registers: &CacheRegisters,
        was_megamorphic: bool,
        key: MegamorphicKey,
        found: Label,
        miss: Label,
    ) {
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let &CacheRegisters { shape, entry, .. } = registers;
        self.masm
            .and64_imm(scratch, scratch, !layout.property_lookup_cache_data_pointer_mask);
        if !was_megamorphic {
            let not_polymorphic = self.masm.new_label();
            self.masm.branch64_imm(
                Condition::NotEqual,
                scratch,
                layout.property_lookup_cache_polymorphic_tag as i64,
                not_polymorphic,
            );
            for _ in 1..layout.property_lookup_cache_polymorphic_entry_count {
                self.masm
                    .add64_imm(entry, entry, i64::from(layout.property_lookup_cache_entry_size));
                self.branch_if_entry_matches(entry, shape, key, found);
            }
            self.masm.jump(miss);
            self.masm.bind(not_polymorphic);
        }
        self.masm.branch64_imm(
            Condition::NotEqual,
            scratch,
            layout.property_lookup_cache_megamorphic_tag as i64,
            miss,
        );
        self.emit_megamorphic_cache_lookup(shape, entry, key, found, miss);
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

    /// For a keyed get whose cache entry for the shape of the receiver is for
    /// a property of a prototype: branches to `miss` unless the prototype
    /// chain is unchanged (its validity is at `validity`), and puts the
    /// prototype (at `prototype`) in `object`. The entry applies to every
    /// object of the shape: objects that answer for some keys before their
    /// prototype chain does, like typed arrays, share shapes only with
    /// objects of their own class (see the NB at the root shapes of
    /// `Intrinsics`). Clobbers `shape` and the scratch register.
    pub(super) fn load_keyed_prototype_holder(
        &mut self,
        object: Gpr,
        shape: Gpr,
        validity: &Address,
        prototype: &Address,
        miss: Label,
    ) {
        self.masm.load64(shape, validity);
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, miss);
        self.branch_unless_prototype_chain_valid(shape, miss);
        self.masm.load64(object, prototype);
    }

    /// Branches to `miss` unless the dictionary generation of the shape in
    /// `shape` is the cache entry's. Clobbers the scratch register.
    fn branch_unless_dictionary_generation_matches(&mut self, shape: Gpr, entry: Gpr, miss: Label) {
        let expected = Address::new(
            entry,
            self.runtime.layout.property_lookup_cache_entry_dictionary_generation as i32,
        );
        self.branch_unless_dictionary_generation_is(shape, expected, self.pinned.scratch, miss);
    }

    /// The address of the named property of `holder` the cache entry is for.
    /// Uses the shape register and the scratch register.
    fn cached_property_address(&mut self, registers: &CacheRegisters, holder: Gpr) -> Address {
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
    /// can be for. Clobbers the scratch register.
    pub(in crate::codegen) fn branch_unless_cacheable_for_property_absence(&mut self, object: Gpr, miss: Label) {
        let scratch = self.pinned.scratch;
        self.masm
            .load16(scratch, &Address::new(object, self.runtime.offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(self.runtime.layout.object_flag_has_properties_beyond_shape),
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
    pub(in crate::codegen) fn emit_native_getter_dispatch(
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
    /// the graph calls) or `undefined` for an absent property. The runtime
    /// probes the entries out of line if the inline probe misses.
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
        let layout = self.runtime.layout;
        let registers = self.cache_registers(node);
        let CacheRegisters { object, shape, entry } = registers;
        let (failure, done) = (self.probe_failure_label(), self.masm.new_label());
        let fail = failure.0;
        let probe = self.masm.new_label();
        self.deferred_cache_probes.push(DeferredCacheProbe {
            node,
            executable,
            probe: CacheProbe::GetById { cache: cache_index },
            entry: probe,
            hit: done,
            miss: fail,
        });

        let base = self.input(node, 0);
        self.extract_tag(scratch, base);
        let snapshot = &self.snapshot.executables[executable as usize];
        let prototypes = [
            (value::STRING_TAG, snapshot.string_prototype),
            (value::INT32_TAG, snapshot.number_prototype),
            (value::BOOLEAN_TAG, snapshot.boolean_prototype),
        ];
        let (is_object, have_object) = (self.masm.new_label(), self.masm.new_label());
        self.branch_on_extracted_tag(Condition::Equal, scratch, value::OBJECT_TAG, is_object);
        self.emit_primitive_prototype(object, prototypes, have_object, fail);
        self.masm.bind(is_object);
        self.emit_unbox_cell(object, base);
        self.masm.bind(have_object);
        // NB: The runtime also fills the VM's keyed lookup cache for the names of megamorphic caches (see
        //     `get_with_property_lookup_cache()`).
        let vm_cache_name = self.megamorphic_cache_name(executable, cache_index, property);
        let vm_cache = vm_cache_name.map(|_| self.masm.new_label());
        self.probe_cache_entry(
            &registers,
            executable,
            cache_index,
            MegamorphicKey::Named,
            vm_cache.unwrap_or(probe),
        )?;
        let (own, inherited) = (self.masm.new_label(), self.masm.new_label());
        let entry_type = Address::new(entry, layout.property_lookup_cache_entry_type as i32);
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &entry_type,
            layout.property_lookup_cache_entry_type_get_own_property as i32,
            own,
        );
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &entry_type,
            layout.property_lookup_cache_entry_type_get_missing_property as i32,
            inherited,
        );
        let validity = Address::new(
            entry,
            layout.property_lookup_cache_entry_prototype_chain_validity as i32,
        );
        self.branch_unless_property_absence_applies(object, shape, &validity, probe);
        self.masm.move_imm64(output, value::UNDEFINED);
        self.masm.jump(done);

        // Properties found in a prototype need its chain to be unchanged. An
        // entry of the chain without a prototype is for the value an accessor
        // of the chain keeps on the object.
        self.masm.bind(inherited);
        self.masm.load64(
            shape,
            &Address::new(
                entry,
                layout.property_lookup_cache_entry_prototype_chain_validity as i32,
            ),
        );
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, probe);
        self.branch_unless_prototype_chain_valid(shape, probe);
        self.masm.load64(
            scratch,
            &Address::new(entry, layout.property_lookup_cache_entry_prototype as i32),
        );
        self.masm.branch_test64(Condition::Zero, scratch, u64::MAX, own);
        self.masm.move64(object, scratch);
        self.masm.bind(own);

        let property = self.cached_property_address(&registers, object);
        self.masm.load64(output, &property);

        // The VM probe rejoins here after teaching the site cache about the slot.
        // Its holder may be a prototype, so check the getter on the original receiver.
        let loaded = self.masm.new_label();
        self.masm.bind(loaded);
        self.emit_native_getter_dispatch(base, &registers, output, native_getters, done, fail);
        if let (Some(name), Some(vm_cache)) = (vm_cache_name, vm_cache) {
            self.deferred_vm_cache_probes.push(DeferredVmCacheProbe {
                node,
                entry: vm_cache,
                probe: VmCacheProbe::Get {
                    executable,
                    cache: cache_index,
                    name,
                    output,
                    loaded,
                    miss: probe,
                },
            });
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
        Ok(())
    }

    /// Puts the prototype for a primitive whose tag `extract_tag()` put in
    /// the scratch register in `object` and jumps to `found`, or jumps to
    /// `fail` if `prototypes`, by tag (int32 for all numbers), has none.
    /// Clobbers the scratch register.
    pub(super) fn emit_primitive_prototype<const COUNT: usize>(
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

    /// The identity of the name at index `property` of the property key
    /// table of `executable` (see `Op::ProbePropertyCache`), if property
    /// lookup cache `cache_index` was megamorphic: such caches see more
    /// shapes than their hash tables hold, so their accesses also look in
    /// the VM's keyed caches.
    fn megamorphic_cache_name(&self, executable: u32, cache_index: u32, property: u32) -> Option<u64> {
        let snapshot = &self.snapshot.executables[executable as usize];
        self.snapshot[snapshot.property_caches]
            .get(cache_index as usize)
            .filter(|cache| cache.kind == PropertyCacheKind::Megamorphic)
            .and_then(|_| {
                self.snapshot[snapshot.property_key_names]
                    .get(property as usize)
                    .copied()
            })
            .filter(|name| *name != 0)
    }

    /// Looks up the property whose name has the identity `name` on the
    /// object in the object register, whose shape is in the shape register,
    /// in the VM's keyed property lookup cache. On a hit, puts the slot
    /// (which may hold an accessor) or `undefined` for an absent property in
    /// `output` and jumps to `done`. Otherwise jumps to `miss`. Clobbers the
    /// cache registers and scratch.
    fn emit_vm_named_cache_get(
        &mut self,
        registers: &CacheRegisters,
        name: u64,
        output: Gpr,
        done: Label,
        miss: Label,
    ) {
        let &CacheRegisters { object, shape, entry } = registers;
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        if layout.keyed_lookup_cache_entries == 0
            || layout.keyed_lookup_cache_prototype == 0
            || layout.keyed_lookup_cache_prototype_chain_validity == 0
        {
            self.masm.jump(miss);
            return;
        }
        // Fold the constant name at compile time as the keyed probe does at runtime.
        let folded_name = (name ^ (name >> 32)) as u32;
        self.masm.xor32_imm(entry, shape, folded_name);
        self.emit_keyed_cache_entry_address(entry, layout.keyed_lookup_cache_entries);
        self.masm.move_imm64(scratch, name);
        self.emit_match_keyed_cache_entry(entry, scratch, shape, miss);
        let expected = Address::new(entry, layout.keyed_lookup_cache_dictionary_generation as i32);
        self.branch_unless_dictionary_generation_is(shape, expected, scratch, miss);

        let (own, inherited) = (self.masm.new_label(), self.masm.new_label());
        self.masm.load32(
            scratch,
            &Address::new(entry, layout.keyed_lookup_cache_entry_type as i32),
        );
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            layout.property_lookup_cache_entry_type_get_own_property as i32,
            own,
        );
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            layout.property_lookup_cache_entry_type_get_property_in_prototype_chain as i32,
            inherited,
        );
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            layout.property_lookup_cache_entry_type_get_missing_property as i32,
            miss,
        );
        let validity = Address::new(entry, layout.keyed_lookup_cache_prototype_chain_validity as i32);
        self.branch_unless_property_absence_applies(object, shape, &validity, miss);
        self.masm.move_imm64(output, value::UNDEFINED);
        self.masm.jump(done);

        // Properties found in a prototype need its chain to be unchanged.
        self.masm.bind(inherited);
        self.masm.load64(shape, &validity);
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, miss);
        self.branch_unless_prototype_chain_valid(shape, miss);
        self.masm
            .load64(object, &Address::new(entry, layout.keyed_lookup_cache_prototype as i32));

        self.masm.bind(own);
        self.masm.load32(
            scratch,
            &Address::new(entry, layout.keyed_lookup_cache_property_offset as i32),
        );
        self.masm.load64(
            shape,
            &Address::new(object, self.runtime.offsets.object_named_properties as i32),
        );
        self.masm
            .load64(output, &Address::indexed(shape, scratch, Scale::Eight, 0));
        self.masm.jump(done);
    }

    /// A `ProbePropertyStore` node: stores like the interpreter's `PutById`
    /// handler, and also adds properties through `AddOwnProperty` entries.
    /// The most recently used entry is checked first; the entry for the
    /// object's shape is found among the others (see `probe_entries_after_first()`)
    /// otherwise. The runtime probes the entries out of line where the
    /// inline probe finds none, except for `DefineField` and in inlined
    /// callees, whose caches are not the running frame's.
    pub(in crate::codegen) fn emit_probe_property_store(
        &mut self,
        node: NodeId,
        executable: u32,
        pc: u32,
        cache_index: u32,
        name_index: u32,
    ) -> Result<(), CompileFailure> {
        let layout = self.runtime.layout;
        let (source, output) = (self.input(node, 1), self.output(node));
        let registers = self.cache_registers(node);
        let CacheRegisters { object, shape, entry } = registers;
        let (failure, stored, done) = (self.probe_failure_label(), self.masm.new_label(), self.masm.new_label());
        let (others, change, transition) = (self.masm.new_label(), self.masm.new_label(), self.masm.new_label());
        let no_data_write = self.masm.new_label();
        let is_put = matches!(self.decoded(executable, pc)?.instruction, Instruction::PutById { .. });
        let probe = if executable == 0 && is_put {
            let probe = self.masm.new_label();
            self.deferred_cache_probes.push(DeferredCacheProbe {
                node,
                executable,
                probe: CacheProbe::PutById { pc },
                entry: probe,
                hit: stored,
                miss: failure.0,
            });
            probe
        } else {
            failure.0
        };

        self.unbox_object_input_or_branch(object, node, 0, failure.0);
        self.emit_load_compressed_cell(shape, &Address::new(object, self.runtime.offsets.object_shape as i32));
        self.property_cache_address(entry, executable, cache_index)?;
        self.masm.load64(entry, &Address::new(entry, 0));
        self.masm.branch_test64(Condition::Zero, entry, u64::MAX, probe);
        self.masm
            .and64_imm(entry, entry, layout.property_lookup_cache_data_pointer_mask);
        self.masm.branch64_memory(
            Condition::NotEqual,
            &Address::new(entry, layout.property_lookup_cache_entry_shape as i32),
            shape,
            others,
        );
        self.branch_unless_dictionary_generation_matches(shape, entry, probe);
        // Own data properties.
        self.masm.bind(change);
        self.masm.branch64_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, layout.property_lookup_cache_entry_prototype as i32),
            0,
            probe,
        );
        self.masm.branch_test8_memory(
            Condition::Zero,
            &Address::new(entry, layout.property_lookup_cache_entry_writes_data_property as i32),
            no_data_write,
        );
        // NB: The address uses the scratch register, so the tag check must not.
        let property = self.cached_property_address(&registers, object);
        self.masm.load64(entry, &property);
        self.branch_on_tag(Condition::Equal, entry, value::ACCESSOR_TAG, entry, probe);
        self.store_value_in_cell(&property, source);
        self.masm.jump(stored);
        self.masm.bind(no_data_write);
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &Address::new(entry, layout.property_lookup_cache_entry_type as i32),
            layout.property_lookup_cache_entry_type_add_own_property as i32,
            transition,
        );
        self.masm.jump(probe);

        // The entry for the object's shape among the others.
        self.masm.bind(others);
        let vm_cache_name = self.megamorphic_cache_name(executable, cache_index, name_index);
        let vm_cache = vm_cache_name.map(|_| self.masm.new_label());
        let scratch = self.pinned.scratch;
        self.property_cache_address(scratch, executable, cache_index)?;
        self.masm.load64(scratch, &Address::new(scratch, 0));
        let was_megamorphic = self.cache_was_megamorphic(executable, cache_index);
        let found = self.masm.new_label();
        let not_found = vm_cache.unwrap_or(probe);
        self.probe_entries_after_first(&registers, was_megamorphic, MegamorphicKey::Named, found, not_found);
        self.branch_unless_dictionary_generation_matches(shape, entry, not_found);
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, layout.property_lookup_cache_entry_type as i32),
            layout.property_lookup_cache_entry_type_add_own_property as i32,
            change,
        );
        self.masm.bind(transition);
        let storage = self.temp(node, 3);
        let fields = self.site_addition_entry_fields();
        self.emit_add_own_property(node, &registers, fields, source, storage, probe);
        if let (Some(name), Some(vm_cache)) = (vm_cache_name, vm_cache) {
            self.deferred_vm_cache_probes.push(DeferredVmCacheProbe {
                node,
                entry: vm_cache,
                probe: VmCacheProbe::Put {
                    name,
                    source,
                    storage,
                    miss: probe,
                    stored,
                },
            });
        }
        self.masm.bind(stored);
        self.finish_store_probe(output, failure, done);
        Ok(())
    }

    /// Branches to `miss` unless the entry in register `entry`, laid out like
    /// `fields` says, is an `AddOwnProperty` entry.
    pub(super) fn branch_unless_entry_adds_property(&mut self, entry: Gpr, fields: &AdditionEntryFields, miss: Label) {
        self.masm.branch32_memory_imm(
            Condition::NotEqual,
            &Address::new(entry, fields.entry_type),
            self.runtime.layout.property_lookup_cache_entry_type_add_own_property as i32,
            miss,
        );
    }

    /// Adds the property of the `AddOwnProperty` entry in `registers.entry`,
    /// laid out like `fields` says and found for the shape of the object in
    /// `registers.object`, like `asm_try_put_by_id_cache()` does: the object
    /// takes the entry's new shape, and `source` goes in the new property's
    /// slot. Storage that must grow grows out of line (see
    /// `named_storage`), or the addition is left to `miss`. Uses `storage`
    /// and clobbers the shape register.
    pub(super) fn emit_add_own_property(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        fields: AdditionEntryFields,
        source: Gpr,
        storage: Gpr,
        miss: Label,
    ) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let offsets = self.runtime.offsets;
        let &CacheRegisters { object, shape, entry } = registers;

        // Objects that may cache property additions, without a magical length
        // (whose additions depend on the key).
        let flags = layout.object_flag_may_interfere
            | layout.object_flag_requires_slow_add_own_property
            | layout.object_flag_has_magical_length;
        self.masm
            .load16(scratch, &Address::new(object, offsets.object_flags as i32));
        self.masm
            .branch_test32(Condition::NonZero, scratch, u32::from(flags), miss);
        let valid_chain = self.masm.new_label();
        self.masm
            .load64(shape, &Address::new(entry, fields.prototype_chain_validity));
        self.masm.branch_test64(Condition::Zero, shape, u64::MAX, valid_chain);
        self.branch_unless_prototype_chain_valid(shape, miss);
        self.masm.bind(valid_chain);
        self.masm.load64(shape, &Address::new(entry, fields.new_shape));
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
        // Keep the storage pointer for the store. Only the growth path changes it.
        let has_room = self.masm.new_label();
        let grow = self.storage_growth(node, registers, storage, has_room, miss);
        self.masm.branch32_memory(
            Condition::Above,
            &Address::new(shape, layout.shape_property_count as i32),
            scratch,
            grow,
        );

        self.masm.bind(has_room);
        let shape_field = Address::new(object, offsets.object_shape as i32);
        self.store_compressed_cell_in_cell(&shape_field, shape, shape);
        self.masm.load32(scratch, &Address::new(entry, fields.property_offset));
        self.store_value_in_cell(&Address::indexed(storage, scratch, Scale::Eight, 0), source);
    }

    /// Where an entry of a property lookup cache keeps the parts of an
    /// addition.
    pub(super) fn site_addition_entry_fields(&self) -> AdditionEntryFields {
        let layout = self.runtime.layout;
        AdditionEntryFields {
            entry_type: layout.property_lookup_cache_entry_type as i32,
            prototype_chain_validity: layout.property_lookup_cache_entry_prototype_chain_validity as i32,
            new_shape: layout.property_lookup_cache_entry_new_shape as i32,
            property_offset: layout.property_lookup_cache_entry_property_offset as i32,
        }
    }

    /// The probes of the VM's keyed caches of megamorphic named accesses, out
    /// of line.
    pub(in crate::codegen) fn emit_deferred_vm_cache_probes(&mut self) -> Result<(), CompileFailure> {
        for deferred in self.deferred_vm_cache_probes.take() {
            self.annotate(CodeAnnotation::Deferred(deferred.node));
            self.masm.bind(deferred.entry);
            let registers = self.cache_registers(deferred.node);
            match deferred.probe {
                VmCacheProbe::Get {
                    executable,
                    cache,
                    name,
                    output,
                    loaded,
                    miss,
                } => {
                    let lesson = (self.runtime.remember_vm_cache_get != 0).then(|| self.masm.new_label());
                    self.emit_vm_named_cache_get(&registers, name, output, lesson.unwrap_or(loaded), miss);
                    if let Some(lesson) = lesson {
                        self.masm.bind(lesson);
                        self.emit_vm_cache_lesson(deferred.node, &registers, executable, cache, name, loaded)?;
                    }
                }
                VmCacheProbe::Put {
                    name,
                    source,
                    storage,
                    miss,
                    stored,
                } => {
                    let key = KeyName::Identity(name);
                    self.emit_keyed_store_cache_put(deferred.node, key, source, registers, storage, miss, stored);
                }
            }
        }
        Ok(())
    }

    /// Copies a hit in the VM's keyed lookup cache into the megamorphic
    /// site's tables while they still take lessons. The call preserves the
    /// slot in the output register so `done` can check for an accessor.
    /// Clobbers the cache registers and the scratch register.
    fn emit_vm_cache_lesson(
        &mut self,
        node: NodeId,
        registers: &CacheRegisters,
        executable: u32,
        cache_index: u32,
        name: u64,
        done: Label,
    ) -> Result<(), CompileFailure> {
        let layout = self.runtime.layout;
        let CacheRegisters { shape, entry, .. } = *registers;
        // NB: The cache is megamorphic unless something cleared it since.
        self.property_cache_address(entry, executable, cache_index)?;
        self.masm.load64(entry, &Address::new(entry, 0));
        self.masm.move64(shape, entry);
        self.masm
            .and64_imm(shape, shape, !layout.property_lookup_cache_data_pointer_mask);
        self.masm.branch64_imm(
            Condition::NotEqual,
            shape,
            layout.property_lookup_cache_megamorphic_tag as i64,
            done,
        );
        self.masm
            .and64_imm(entry, entry, layout.property_lookup_cache_data_pointer_mask);
        self.masm.load32(
            shape,
            &Address::new(entry, layout.property_lookup_cache_megamorphic_vm_cache_lessons as i32),
        );
        self.masm.branch32_imm(
            Condition::AboveOrEqual,
            shape,
            layout.property_lookup_cache_megamorphic_max_vm_cache_lessons as i32,
            done,
        );

        let arguments = M::ARGUMENT_GPRS;
        let base = self.input(node, 0);
        // NB: The code at `done` reads the receiver and the slot in the output register.
        let saved = self
            .allocation
            .node(node)
            .live_gprs
            .with(base)
            .with(self.output(node))
            .intersection(slow_path_saved_registers::<M>())
            .iter()
            .collect::<RegisterList<_>>();
        self.emit_save_across_call(node, &saved);
        if base != arguments[1] {
            self.masm.move64(arguments[1], base);
        }
        self.property_cache_address(arguments[2], executable, cache_index)?;
        self.masm.move_imm64(arguments[3], name);
        self.masm.move64(arguments[0], self.pinned.vm);
        self.masm.call_absolute(self.runtime.remember_vm_cache_get);
        self.emit_restore_after_call(node, &saved);
        self.masm.jump(done);
        Ok(())
    }

    /// The runtime probes of the cache probe nodes, out of line.
    pub(in crate::codegen) fn emit_deferred_cache_probes(&mut self) -> Result<(), CompileFailure> {
        for deferred in self.deferred_cache_probes.take() {
            self.annotate(CodeAnnotation::Deferred(deferred.node));
            self.masm.bind(deferred.entry);
            self.emit_cache_probe(
                deferred.node,
                deferred.executable,
                deferred.probe,
                deferred.hit,
                deferred.miss,
            )?;
        }
        Ok(())
    }

    /// Probes every entry of the cache with the runtime's probe; continues
    /// at `resume` if it handled the instruction, and at `slow` otherwise.
    fn emit_cache_probe(
        &mut self,
        node: NodeId,
        executable: u32,
        probe: CacheProbe,
        resume: Label,
        slow: Label,
    ) -> Result<(), CompileFailure> {
        let arguments = M::ARGUMENT_GPRS;
        let control = M::RETURN_GPRS[0];
        let allocation = self.allocation.node(node);
        let output = match allocation.output {
            Some(Location::Register(register)) => Some(Gpr(register)),
            _ => None,
        };
        let saved = self.registers_live_across_call(node);
        self.emit_save_across_call(node, &saved);

        // NB: Calls preserve the scratch register, which holds the result while the registers are restored.
        let result = self.pinned.scratch;
        let base = self.input(node, 0);
        match probe {
            CacheProbe::GetById { cache } => {
                if base != arguments[0] {
                    self.masm.move64(arguments[0], base);
                }
                self.property_cache_address(arguments[1], executable, cache)?;
                self.masm.call_absolute(self.runtime.layout.try_get_by_id_cache);
                self.masm.move64(result, control);
                self.emit_restore_after_call(node, &saved);
                self.masm
                    .branch64_imm(Condition::Equal, result, value::EMPTY as i64, slow);
                self.masm.move64(output.expect("GetById has an output"), result);
            }
            CacheProbe::PutById { pc } => {
                let source = self.input(node, 1);
                let record = self.locals.record;
                self.masm.store64(&self.local_address(record), base);
                self.masm.store64(&self.local_address(record + 8), source);
                self.masm
                    .load_effective_address(arguments[3], &self.local_address(record));
                let instruction = self.snapshot.executables[executable as usize]
                    .bytecode_address
                    .checked_add(u64::from(pc))
                    .ok_or(CompileFailure::InvalidBytecode {
                        pc,
                        reason: "instruction address overflows",
                    })?;
                self.masm.move_imm64(arguments[2], instruction);
                self.masm.move_imm32(arguments[1], pc);
                self.masm.move64(arguments[0], self.pinned.vm);
                self.masm.call_absolute(self.runtime.layout.try_put_by_id_cache);
                self.masm.move64(result, control);
                self.emit_restore_after_call(node, &saved);
                self.masm.branch64_imm(Condition::NotEqual, result, 0, slow);
            }
            CacheProbe::HasProperty { own } => {
                let helpers = self.runtime.intrinsic_helpers;
                let key = self.input(node, 1);
                // NB: hasOwnProperty takes the object first, `in` the key.
                let (address, first, second) = if own {
                    (helpers.has_own_property, base, key)
                } else {
                    (helpers.has_property, key, base)
                };
                // NB: Without the helper, the probe misses.
                if address == 0 {
                    self.masm.jump(slow);
                    return Ok(());
                }
                let scratch = self.pinned.scratch;
                self.masm.move64(scratch, second);
                if first != arguments[1] {
                    self.masm.move64(arguments[1], first);
                }
                self.masm.move64(arguments[2], scratch);
                self.masm.move64(arguments[0], self.pinned.vm);
                self.masm.call_absolute(address);
                self.masm.move64(result, control);
                self.emit_restore_after_call(node, &saved);
                self.masm
                    .branch64_imm(Condition::Equal, result, value::EMPTY as i64, slow);
                self.masm.move64(output.expect("probes have an output"), result);
            }
        }
        self.masm.jump(resume);
        Ok(())
    }
}
