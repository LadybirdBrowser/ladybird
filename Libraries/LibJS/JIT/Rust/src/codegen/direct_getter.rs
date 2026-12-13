/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Field reads shared by specialized getters, property cache probes and the fast path of native accessor calls.

use super::Codegen;
use crate::asm::{Address, Condition, Gpr, Label, PortableMacroAssembler};
use crate::code::Repr;
use crate::ir::value;
use crate::snapshot::{ClassIdRange, DirectGetterClass, DirectGetterFields, DirectGetterValue, WrapperFilter};
use libjs_abi::direct_getter::Uint32Cache;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    fn branch_unless_class_id(&mut self, cell: Gpr, class: ClassIdRange, temp: Gpr, fail: Label) {
        self.masm.load16(temp, &Address::new(cell, class.offset as i32));
        self.masm.sub32_imm(temp, temp, i32::from(class.first));
        self.masm
            .branch32_imm(Condition::Above, temp, i32::from(class.last - class.first), fail);
    }

    fn load_checked_implementation(
        &mut self,
        receiver: Gpr,
        fields: DirectGetterFields,
        [implementation, temp]: [Gpr; 2],
        slow: Label,
    ) {
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let field = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        // NB: An ordinary object made from a wrapper's prototype has the wrapper's shape, but no implementation.
        self.masm.load16(scratch, &field(receiver, offsets.object_flags));
        // Only ordinary host objects have a wrappable slot.
        let platform_object = layout.object_flag_is_platform_object;
        let mask = platform_object | self.runtime.object_flag_is_function | layout.object_flag_has_magical_length;
        self.masm.and32_imm(scratch, scratch, u32::from(mask));
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, i32::from(platform_object), slow);
        if let Some(DirectGetterClass::Host { address, subclasses }) = fields.class {
            self.masm.load64(temp, &field(receiver, layout.host_object_host_class));
            if subclasses {
                // Like is_host_instance_of(), walk the static host class chain.
                let check = self.masm.new_label();
                let valid = self.masm.new_label();
                self.masm.bind(check);
                self.masm.branch64_imm(Condition::Equal, temp, address as i64, valid);
                self.masm.load64(temp, &field(temp, layout.host_class_parent));
                self.masm.branch64_imm(Condition::NotEqual, temp, 0, check);
                self.masm.jump(slow);
                self.masm.bind(valid);
            } else {
                self.masm.branch64_imm(Condition::NotEqual, temp, address as i64, slow);
            }
        }
        self.masm
            .load64(implementation, &field(receiver, fields.wrapper_implementation));
        self.masm.branch64_imm(Condition::Equal, implementation, 0, slow);
        if let Some(DirectGetterClass::Id(class)) = fields.class {
            self.branch_unless_class_id(implementation, class, temp, slow);
        }
    }

    fn load_cached_uint32(&mut self, implementation: Gpr, offset: u32, cache: Uint32Cache, temp: Gpr, slow: Label) {
        let field = |offset: u32| Address::new(implementation, offset as i32);
        let loaded = self.masm.new_label();
        if let Some(fixed) = cache.fixed {
            let cached = self.masm.new_label();
            self.masm.load8(temp, &field(fixed.flags));
            self.masm
                .branch_test32(Condition::Zero, temp, u32::from(fixed.mask), cached);
            self.masm.load32(temp, &field(fixed.offset));
            self.masm.jump(loaded);
            self.masm.bind(cached);
        }
        self.masm.load8(temp, &field(cache.extra_state));
        self.masm.branch_test32(Condition::NonZero, temp, u32::MAX, slow);
        self.masm.move_imm64(temp, cache.current_generation);
        self.masm.load64(temp, &Address::new(temp, 0));
        self.masm
            .branch64_memory(Condition::NotEqual, &field(cache.generation), temp, slow);
        self.masm.load32(temp, &field(offset));
        self.masm.bind(loaded);
    }

    /// Reads a platform object attribute without calling the getter. Branches
    /// to `slow` for an invalid receiver or where the getter needs to run. `temp` may be `output`.
    pub(super) fn emit_direct_getter_load(
        &mut self,
        receiver: Gpr,
        fields: DirectGetterFields,
        [implementation, temp]: [Gpr; 2],
        (output, repr): (Gpr, Repr),
        slow: Label,
    ) {
        self.load_checked_implementation(receiver, fields, [implementation, temp], slow);
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        let field = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        let value = field(implementation, fields.implementation_value);
        let DirectGetterValue::Wrapper {
            compressed,
            main_world_wrapper,
            weak_impl_value,
            filter,
        } = fields.value
        else {
            match fields.value {
                DirectGetterValue::Flag(mask) => {
                    self.masm.load8(temp, &value);
                    self.masm.and32_imm(temp, temp, u32::from(mask));
                    if mask != 1 {
                        self.masm.shr32_imm(temp, temp, mask.trailing_zeros() as u8);
                    }
                }
                DirectGetterValue::HasCompressedPointer => {
                    self.masm.load32(temp, &value);
                    self.masm.compare32_imm_set(Condition::NotEqual, temp, temp, 0);
                }
                DirectGetterValue::Uint8 => self.masm.load8(temp, &value),
                DirectGetterValue::Uint16 | DirectGetterValue::ImmutableUint16 => self.masm.load16(temp, &value),
                DirectGetterValue::Uint32 | DirectGetterValue::ImmutableUint32 | DirectGetterValue::CachedUint32(_) => {
                    if let DirectGetterValue::CachedUint32(cache) = fields.value {
                        self.load_cached_uint32(implementation, fields.implementation_value, cache, temp, slow);
                    } else {
                        self.masm.load32(temp, &value);
                    }
                    // The native getter returns a double for the upper half of the unsigned range.
                    self.masm.branch_test32(Condition::Negative, temp, u32::MAX, slow);
                }
                DirectGetterValue::Wrapper { .. } => unreachable!(),
            }
            if repr == Repr::Tagged {
                self.emit_box(output, temp, crate::snapshot::direct_getter_repr(fields.value));
            } else if temp != output {
                self.masm.move32(output, temp);
            }
            return;
        };

        let done = self.masm.new_label();
        self.masm.load64(temp, &field(implementation, main_world_wrapper));
        self.masm.branch64_imm(Condition::Equal, temp, 0, slow);
        self.masm.load64(temp, &field(temp, weak_impl_value));
        self.masm.branch64(Condition::NotEqual, temp, receiver, slow);

        let null = self.masm.new_label();
        if compressed {
            self.emit_load_compressed_cell_or_branch(implementation, &value, null);
        } else {
            self.masm.load64(implementation, &value);
            self.masm.branch64_imm(Condition::Equal, implementation, 0, null);
        }
        match filter {
            WrapperFilter::None => {}
            WrapperFilter::OtherThanSelf => self.masm.branch64_memory(
                Condition::Equal,
                &field(receiver, fields.wrapper_implementation),
                implementation,
                null,
            ),
            WrapperFilter::Class(class) => self.branch_unless_class_id(implementation, class, temp, null),
        }
        self.masm.load64(temp, &field(implementation, main_world_wrapper));
        self.masm.branch64_imm(Condition::Equal, temp, 0, slow);
        self.masm.load64(temp, &field(temp, weak_impl_value));
        self.masm.branch64_imm(Condition::Equal, temp, 0, slow);
        self.masm.load16(scratch, &field(temp, offsets.object_flags));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.object_flag_is_global_object),
            slow,
        );
        self.box_cell_with_tag(output, temp, value::OBJECT_TAG);
        self.masm.jump(done);

        self.masm.bind(null);
        self.masm.move_imm64(output, value::NULL);
        self.masm.bind(done);
    }
}
