/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Probes of the local and shared property caches.

mod keyed;
mod property;

pub(super) use keyed::DeferredPropertyTest;

use super::Codegen;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Branches to `miss` unless the dictionary generation of the shape in
    /// `shape` is the one a cache recorded at `expected`. Loads the two into
    /// `temps`, the first of which may be `shape`.
    pub(super) fn branch_unless_dictionary_generation_is(
        &mut self,
        shape: Gpr,
        expected: Address,
        temp: Gpr,
        miss: Label,
    ) {
        self.masm.load32(
            temp,
            &Address::new(shape, self.runtime.offsets.shape_dictionary_generation as i32),
        );
        self.masm.branch32_memory(Condition::NotEqual, &expected, temp, miss);
    }

    /// Branches to `miss` unless the prototype chain validity in `validity` is still valid.
    pub(super) fn branch_unless_prototype_chain_valid(&mut self, validity: Gpr, miss: Label) {
        self.branch_on_prototype_chain_validity(Condition::Zero, validity, miss);
    }

    pub(super) fn branch_on_prototype_chain_validity(&mut self, condition: Condition, validity: Gpr, target: Label) {
        self.masm.branch_test8_memory(
            condition,
            &Address::new(validity, self.runtime.offsets.prototype_chain_validity_valid as i32),
            u8::MAX,
            target,
        );
    }
}
