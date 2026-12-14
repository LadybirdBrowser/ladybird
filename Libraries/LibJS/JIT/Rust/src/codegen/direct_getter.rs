/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Field reads shared by specialized getters, property cache probes and the fast path of native accessor calls.

use super::Codegen;
use crate::asm::{Address, Condition, Fpr, Gpr, Label, PortableMacroAssembler, Scale};
use crate::code::Repr;
use crate::ir::{NodeId, value};
use crate::snapshot::{ClassIdRange, DirectGetterClass, DirectGetterFields, DirectGetterValue, WrapperLink};
use libjs_abi::direct_getter::{DirectIndexedGetter, IndexedCursor, Uint32Cache};

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    fn branch_class_id(&mut self, cell: Gpr, class: ClassIdRange, temp: Gpr, condition: Condition, target: Label) {
        self.masm.load16(temp, &Address::new(cell, class.offset as i32));
        self.masm.sub32_imm(temp, temp, i32::from(class.first));
        self.masm
            .branch32_imm(condition, temp, i32::from(class.last - class.first), target);
    }

    fn skip_other_classes(&mut self, cell: Gpr, class: ClassIdRange, next: u32, temp: Gpr, end: Label) {
        let check = self.masm.new_label();
        let found = self.masm.new_label();
        self.masm.bind(check);
        self.branch_class_id(cell, class, temp, Condition::BelowOrEqual, found);
        self.emit_load_compressed_cell_or_branch(cell, &Address::new(cell, next as i32), end);
        self.masm.jump(check);
        self.masm.bind(found);
    }

    fn load_checked_implementation(
        &mut self,
        receiver: Gpr,
        class: Option<DirectGetterClass>,
        wrapper_implementation: u32,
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
        if let Some(DirectGetterClass::Host { address, subclasses }) = class {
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
            .load64(implementation, &field(receiver, wrapper_implementation));
        self.masm.branch64_imm(Condition::Equal, implementation, 0, slow);
        if let Some(DirectGetterClass::Id(class)) = class {
            self.branch_class_id(implementation, class, temp, Condition::Above, slow);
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
        self.check_generation(implementation, cache, temp, slow);
        self.masm.load32(temp, &field(offset));
        self.masm.bind(loaded);
    }

    fn check_generation(&mut self, implementation: Gpr, cache: Uint32Cache, temp: Gpr, slow: Label) {
        let field = |offset: u32| Address::new(implementation, offset as i32);
        self.masm.load8(temp, &field(cache.extra_state));
        self.masm.branch_test32(Condition::NonZero, temp, u32::MAX, slow);
        self.masm.move_imm64(temp, cache.current_generation);
        self.masm.load64(temp, &Address::new(temp, 0));
        self.masm
            .branch64_memory(Condition::NotEqual, &field(cache.generation), temp, slow);
    }

    fn load_main_world_wrapper(
        &mut self,
        implementation: Gpr,
        main_world_wrapper: u32,
        weak_impl_value: u32,
        output: Gpr,
        slow: Label,
    ) {
        self.masm
            .load64(output, &Address::new(implementation, main_world_wrapper as i32));
        self.masm.branch64_imm(Condition::Equal, output, 0, slow);
        self.masm.load64(output, &Address::new(output, weak_impl_value as i32));
    }

    fn load_result_wrapper(
        &mut self,
        implementation: Gpr,
        main_world_wrapper: u32,
        weak_impl_value: u32,
        output: Gpr,
        slow: Label,
    ) {
        self.load_main_world_wrapper(implementation, main_world_wrapper, weak_impl_value, output, slow);
        self.masm.branch64_imm(Condition::Equal, output, 0, slow);
        let scratch = self.pinned.scratch;
        self.masm
            .load16(scratch, &Address::new(output, self.runtime.offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(self.runtime.layout.object_flag_is_global_object),
            slow,
        );
    }

    /// Follow the implementation link, branching to `null` for an absent result or to `slow` if it needs
    /// to be created. On success `implementation` holds the cell whose wrapper is the result.
    fn load_wrapper_link(
        &mut self,
        receiver: Gpr,
        fields: DirectGetterFields,
        link: WrapperLink,
        [implementation, temp]: [Gpr; 2],
        null: Label,
        slow: Label,
    ) {
        let field = |base: Gpr, offset: u32| Address::new(base, offset as i32);
        let value = field(implementation, fields.implementation_value);
        match link {
            WrapperLink::Pointer => {
                self.masm.load64(implementation, &value);
                self.masm.branch64_imm(Condition::Equal, implementation, 0, null);
            }
            WrapperLink::Lazy { offset } => {
                self.masm.load64(implementation, &value);
                self.masm.branch64_imm(Condition::Equal, implementation, 0, slow);
                self.emit_load_compressed_cell_or_branch(implementation, &field(implementation, offset), slow);
            }
            WrapperLink::CompressedPointer => self.emit_load_compressed_cell_or_branch(implementation, &value, null),
            WrapperLink::OtherThanSelf => {
                self.emit_load_compressed_cell_or_branch(implementation, &value, null);
                self.masm.branch64_memory(
                    Condition::Equal,
                    &field(receiver, fields.wrapper_implementation),
                    implementation,
                    null,
                );
            }
            WrapperLink::OfClass { class, next } => {
                self.emit_load_compressed_cell_or_branch(implementation, &value, null);
                if let Some(next) = next {
                    self.skip_other_classes(implementation, class, next, temp, null);
                } else {
                    self.branch_class_id(implementation, class, temp, Condition::Above, null);
                }
            }
        }
    }

    pub(super) fn emit_specialized_getter(&mut self, node: NodeId, fields: DirectGetterFields) {
        let exit = self.exit_site(node);
        let receiver = self.input(node, 0);
        let implementation = self.temp(node, 0);
        let repr = crate::snapshot::direct_getter_repr(fields.value);
        if repr == Repr::Float64 {
            self.load_checked_implementation(
                receiver,
                fields.class,
                fields.wrapper_implementation,
                [implementation, self.temp(node, 1)],
                exit,
            );
            self.load_floating_point_field(implementation, fields, self.float_output(node));
        } else {
            let output = self.output(node);
            self.emit_direct_getter_load(receiver, fields, [implementation, output], (output, repr), exit);
        }
    }

    fn load_floating_point_field(&mut self, implementation: Gpr, fields: DirectGetterFields, output: Fpr) {
        let address = Address::new(implementation, fields.implementation_value as i32);
        match fields.value {
            DirectGetterValue::Float32 => self.masm.load_float_as_double(output, &address),
            DirectGetterValue::Float64 => self.masm.load_double(output, &address),
            _ => unreachable!("only floating point fields produce doubles"),
        }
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
        self.load_checked_implementation(
            receiver,
            fields.class,
            fields.wrapper_implementation,
            [implementation, temp],
            slow,
        );
        let field = |base: Gpr, offset: u32| Address::new(base, offset as i32);

        let value = field(implementation, fields.implementation_value);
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
            DirectGetterValue::Float32 | DirectGetterValue::Float64 => {
                let number = Self::lowering_fpr(0);
                self.load_floating_point_field(implementation, fields, number);
                self.box_number(output, number);
                return;
            }
            DirectGetterValue::Int16 => self.masm.load16_sign_extend(temp, &value),
            DirectGetterValue::Int32 => self.masm.load32(temp, &value),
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
            DirectGetterValue::Wrapper {
                link,
                main_world_wrapper,
                weak_impl_value,
            } => {
                let done = self.masm.new_label();
                self.load_main_world_wrapper(implementation, main_world_wrapper, weak_impl_value, temp, slow);
                self.masm.branch64(Condition::NotEqual, temp, receiver, slow);

                let null = self.masm.new_label();
                self.load_wrapper_link(receiver, fields, link, [implementation, temp], null, slow);
                self.load_result_wrapper(implementation, main_world_wrapper, weak_impl_value, temp, slow);
                self.box_cell_with_tag(output, temp, value::OBJECT_TAG);
                self.masm.jump(done);

                self.masm.bind(null);
                self.masm.move_imm64(output, value::NULL);
                self.masm.bind(done);
                return;
            }
        }
        if repr == Repr::Tagged {
            self.emit_box(output, temp, crate::snapshot::direct_getter_repr(fields.value));
        } else if temp != output {
            self.masm.move32(output, temp);
        }
    }

    /// A sequential walk doesn't require the length to have been computed. Run the normal getter when
    /// we reach the end of the list, need to seek further, or can't walk this kind of list.
    fn load_from_cursor(
        &mut self,
        cursor: IndexedCursor,
        implementation: Gpr,
        index: Gpr,
        [cell, temp]: [Gpr; 2],
        wrap: Label,
        slow: Label,
    ) {
        let field = |offset: u32| Address::new(implementation, offset as i32);
        let first = self.masm.new_label();
        let candidate = self.masm.new_label();
        self.masm.load16(temp, &field(cursor.mode));
        self.masm
            .branch32_imm(Condition::NotEqual, temp, i32::from(cursor.mode_value), slow);
        self.masm.branch32_imm(Condition::Equal, index, 0, first);
        self.emit_load_compressed_cell_or_branch(cell, &field(cursor.cell), slow);
        self.masm.load32(temp, &field(cursor.index));
        self.masm.branch32(Condition::Equal, index, temp, wrap);
        self.masm.add32_imm(temp, temp, 1);
        self.masm.branch32(Condition::NotEqual, index, temp, slow);
        self.emit_load_compressed_cell_or_branch(cell, &Address::new(cell, cursor.next as i32), slow);
        self.masm.jump(candidate);
        self.masm.bind(first);
        self.emit_load_compressed_cell_or_branch(cell, &field(cursor.root), slow);
        self.emit_load_compressed_cell_or_branch(cell, &Address::new(cell, cursor.first as i32), slow);
        self.masm.bind(candidate);
        if let Some(class) = cursor.class {
            self.skip_other_classes(cell, class, cursor.next, temp, slow);
        }

        // Only the private weak cursor changes. Even on a miss while wrapping the result, the
        // ordinary getter will find the same cell at this position.
        self.emit_store_compressed_cell(&field(cursor.cell), cell, temp);
        self.masm.store32(&field(cursor.index), index);
        self.masm.jump(wrap);
    }

    /// Hit only for supported property indices. A miss can still find a property on the prototype.
    pub(super) fn emit_direct_indexed_getter(&mut self, node: NodeId, mut getters: u32) {
        let receiver = self.temp(node, 0);
        let implementation = self.temp(node, 1);
        let output = self.output(node);
        let failure = self.probe_failure_label();
        let slow = failure.0;
        let done = self.masm.new_label();
        self.unbox_object_or_branch(receiver, self.input(node, 0), slow);
        self.masm
            .branch_test32(Condition::Negative, self.input(node, 1), u32::MAX, slow);
        while getters != 0 {
            let getter = self.runtime.direct_indexed_getters[getters.trailing_zeros() as usize];
            getters &= getters - 1;
            let next = if getters == 0 { slow } else { self.masm.new_label() };
            let class = DirectGetterClass::Host {
                address: getter.host_class,
                subclasses: false,
            };
            self.load_checked_implementation(
                receiver,
                Some(class),
                getter.wrapper_implementation,
                [implementation, output],
                next,
            );
            self.load_indexed_item(node, getter, slow);
            if getters != 0 {
                self.masm.jump(done);
                self.masm.bind(next);
            }
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
    }

    fn load_indexed_item(&mut self, node: NodeId, getter: DirectIndexedGetter, slow: Label) {
        let index = self.input(node, 1);
        let receiver = self.temp(node, 0);
        let implementation = self.temp(node, 1);
        let output = self.output(node);
        let scratch = self.pinned.scratch;
        let field = |offset: u32| Address::new(implementation, offset as i32);
        self.load_main_world_wrapper(
            implementation,
            getter.main_world_wrapper,
            getter.weak_impl_value,
            output,
            slow,
        );
        self.masm.branch64(Condition::NotEqual, output, receiver, slow);

        let wrap = self.masm.new_label();
        if let Some(fixed) = getter.cache.fixed {
            let cached = self.masm.new_label();
            self.masm.load8(output, &field(fixed.flags));
            self.masm
                .branch_test32(Condition::Zero, output, u32::from(fixed.mask), cached);
            self.masm.load32(output, &field(fixed.offset));
            self.masm.branch32(Condition::AboveOrEqual, index, output, slow);
            self.masm.load64(receiver, &field(getter.fixed_items));
            self.masm.move32(scratch, index);
            self.masm
                .load64(receiver, &Address::indexed(receiver, scratch, Scale::Eight, 0));
            self.masm.jump(wrap);
            self.masm.bind(cached);
        }

        self.check_generation(implementation, getter.cache, output, slow);
        self.masm.load64(receiver, &field(getter.items));
        if let Some(cursor) = getter.cursor {
            let array = self.masm.new_label();
            self.masm.branch64_imm(Condition::NotEqual, receiver, 0, array);
            self.load_from_cursor(cursor, implementation, index, [receiver, output], wrap, slow);
            self.masm.bind(array);
        } else {
            self.masm.branch64_imm(Condition::Equal, receiver, 0, slow);
        }
        self.masm.load32(output, &field(getter.length));
        self.masm.branch32_imm(Condition::Equal, output, -1, slow);
        self.masm.branch32(Condition::AboveOrEqual, index, output, slow);
        self.masm.move32(scratch, index);
        self.emit_load_compressed_cell_or_branch(receiver, &Address::indexed(receiver, scratch, Scale::Four, 0), slow);
        self.masm.bind(wrap);
        self.load_result_wrapper(
            receiver,
            getter.main_world_wrapper,
            getter.weak_impl_value,
            output,
            slow,
        );
        self.box_object(output);
    }
}
