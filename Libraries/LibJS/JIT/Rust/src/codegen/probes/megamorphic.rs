/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Inline lookups in the hash tables of megamorphic property lookup caches,
//! like `PropertyLookupCache::entry_slots_for_shape()`: the entry for a shape
//! (and, for keyed accesses, a key) is in the primary table at the top bits
//! of their 32-bit Fibonacci hash, or in the secondary table at the next
//! bits.

use super::super::Codegen;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;

/// What the entries of a megamorphic cache are for.
#[derive(Debug, Clone, Copy)]
pub(super) enum MegamorphicKey {
    /// A named access: entries have no key.
    Named,
    /// A keyed access with the encoded key `Value` in `key`: entries have
    /// that key, which the hash mixes in.
    Keyed { key: Gpr },
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Branches to `found` if cache entry `candidate` applies to objects of
    /// the shape in `shape` and, for keyed accesses, the key.
    pub(super) fn branch_if_entry_matches(&mut self, candidate: Gpr, shape: Gpr, key: MegamorphicKey, found: Label) {
        let next = self.masm.new_label();
        if let MegamorphicKey::Keyed { key } = key {
            let entry_key = Address::new(candidate, self.runtime.layout.property_lookup_cache_entry_key as i32);
            self.masm.branch64_memory(Condition::NotEqual, &entry_key, key, next);
        }
        let candidate_shape = Address::new(candidate, self.runtime.layout.property_lookup_cache_entry_shape as i32);
        self.masm
            .branch64_memory(Condition::Equal, &candidate_shape, shape, found);
        self.masm.bind(next);
    }

    /// Looks up the entry for the shape in `shape` (and the key, if keyed)
    /// in the megamorphic cache data that `entry` points to, and continues at
    /// `found`, which it binds, with the entry in `entry`, or branches to
    /// `miss`. Clobbers the scratch register.
    pub(super) fn emit_megamorphic_cache_lookup(
        &mut self,
        shape: Gpr,
        entry: Gpr,
        key: MegamorphicKey,
        found: Label,
        miss: Label,
    ) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let bits = layout.property_lookup_cache_megamorphic_index_bits;
        let entry_size = layout.property_lookup_cache_entry_size;
        assert!(entry_size.is_power_of_two(), "megamorphic entries are found by masking");
        let entry_size_log2 = entry_size.trailing_zeros();
        let not_in_primary = self.masm.new_label();
        let tables = [
            (
                1,
                layout.property_lookup_cache_megamorphic_primary_entries,
                not_in_primary,
            ),
            (2, layout.property_lookup_cache_megamorphic_secondary_entries, miss),
        ];
        for (level, table, next) in tables {
            // The byte offset of the entry in the table: the index (the
            // level-th `bits` from the top of the hash) times the entry size.
            let hashed = match key {
                MegamorphicKey::Named => shape,
                MegamorphicKey::Keyed { key } => {
                    self.masm.xor32(scratch, shape, key);
                    scratch
                }
            };
            self.masm.mul32_imm(
                scratch,
                hashed,
                layout.property_lookup_cache_megamorphic_hash_multiplier,
            );
            let shift = 32 - level * bits - entry_size_log2;
            self.masm.shr32_imm(scratch, scratch, shift as u8);
            self.masm
                .and32_imm(scratch, scratch, ((1u32 << bits) - 1) << entry_size_log2);
            let table = Address::indexed(entry, scratch, Scale::One, table as i32);
            let table = self.masm.address_for_displacements(&table, scratch);
            let candidate = |field: u32| Address {
                displacement: table.displacement + field as i32,
                ..table
            };
            if let MegamorphicKey::Keyed { key } = key {
                let candidate_key = candidate(layout.property_lookup_cache_entry_key);
                self.masm
                    .branch64_memory(Condition::NotEqual, &candidate_key, key, next);
            }
            let candidate_shape = candidate(layout.property_lookup_cache_entry_shape);
            self.masm
                .branch64_memory(Condition::NotEqual, &candidate_shape, shape, next);
            self.masm.load_effective_address(entry, &candidate(0));
            if level == 1 {
                self.masm.jump(found);
                self.masm.bind(not_in_primary);
            }
        }
        self.masm.bind(found);
    }
}
