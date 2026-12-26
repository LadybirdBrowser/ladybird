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
use crate::snapshot::{ClassIdRange, DirectGetter, FieldKind, WrapperLink, WrapperOffsets, direct_getter_repr};
use libjs_abi::direct_getter::DirectIndexedGetter;
use libjs_abi::host_member::HostReceiver;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    fn branch_class_id(&mut self, cell: Gpr, class: ClassIdRange, condition: Condition, target: Label) {
        let temp = self.pinned.scratch;
        self.masm.load16(temp, &Address::new(cell, class.offset as i32));
        self.masm.sub32_imm(temp, temp, i32::from(class.first));
        self.masm
            .branch32_imm(condition, temp, i32::from(class.last - class.first), target);
    }

    fn skip_other_classes(&mut self, cell: Gpr, class: ClassIdRange, next: u32, end: Label) {
        let check = self.masm.new_label();
        let found = self.masm.new_label();
        self.masm.bind(check);
        self.branch_class_id(cell, class, Condition::BelowOrEqual, found);
        self.emit_load_compressed_cell_or_branch(cell, &Address::new(cell, next as i32), end);
        self.masm.jump(check);
        self.masm.bind(found);
    }

    fn check_platform_object(&mut self, receiver: Gpr, slow: Label) {
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;

        // NB: An ordinary object made from a wrapper's prototype has the wrapper's shape, but no implementation.
        self.masm
            .load16(scratch, &Address::new(receiver, offsets.object_flags as i32));
        // Only ordinary host objects have a wrappable slot.
        let platform_object = layout.object_flag_is_platform_object;
        let mask = platform_object | self.runtime.object_flag_is_function | layout.object_flag_has_magical_length;
        self.masm.and32_imm(scratch, scratch, u32::from(mask));
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, i32::from(platform_object), slow);
    }

    fn load_implementation(&mut self, receiver: Gpr, offset: u32, implementation: Gpr, slow: Label) {
        self.masm.load64(implementation, &Address::new(receiver, offset as i32));
        self.masm.branch64_imm(Condition::Equal, implementation, 0, slow);
    }

    fn load_checked_implementation(
        &mut self,
        receiver: Gpr,
        descriptor: &DirectGetter,
        implementation: Gpr,
        slow: Label,
    ) {
        self.check_platform_object(receiver, slow);
        self.load_implementation(receiver, descriptor.wrapper_implementation, implementation, slow);
        let class = descriptor.class;
        if class.ids.first != 0 {
            self.branch_class_id(implementation, class.ids, Condition::Above, slow);
            return;
        }

        self.check_host_class(receiver, class.host, class.subclasses, slow);
    }

    /// Branches to `slow` unless the host class of the platform object at `receiver` is `host`, or, with
    /// `subclasses`, derives from it.
    fn check_host_class(&mut self, receiver: Gpr, host: u64, subclasses: bool, slow: Label) {
        let layout = self.runtime.layout;
        let scratch = self.pinned.scratch;
        self.masm
            .load64(scratch, &Address::new(receiver, layout.host_object_host_class as i32));
        if !subclasses {
            self.masm.branch64_imm(Condition::NotEqual, scratch, host as i64, slow);
            return;
        }

        // Like is_host_instance_of(), walk the static host class chain.
        let check = self.masm.new_label();
        let valid = self.masm.new_label();
        self.masm.bind(check);
        self.masm.branch64_imm(Condition::Equal, scratch, host as i64, valid);
        self.masm
            .load64(scratch, &Address::new(scratch, layout.host_class_parent as i32));
        self.masm.branch64_imm(Condition::NotEqual, scratch, 0, check);
        self.masm.jump(slow);
        self.masm.bind(valid);
    }

    /// Branches to `slow` unless the object at `receiver` passes the receiver check of a member of a host interface
    /// (see `HostReceiver`): the check of a direct getter of that class. Clobbers `temp`.
    pub(super) fn check_host_receiver(&mut self, receiver: Gpr, check: HostReceiver, temp: Gpr, slow: Label) {
        self.check_platform_object(receiver, slow);
        match check {
            HostReceiver::HostClass(class) => {
                self.check_host_class(receiver, class.address() as u64, true, slow);
            }
            HostReceiver::Node(ids) => {
                self.load_implementation(receiver, self.runtime.layout.host_object_wrappable, temp, slow);
                let range = ClassIdRange {
                    offset: ids.offset,
                    first: ids.first,
                    last: ids.first.wrapping_add(ids.span),
                };
                self.branch_class_id(temp, range, Condition::Above, slow);
            }
        }
    }

    /// Share the storage selection and validity checks between `length` and indexed reads.
    /// Without an index, return the length. Otherwise return the unwrapped cell at that index,
    /// or go to `past_end` where the collection knows its length and the index is not below it.
    fn load_indexed_storage(
        &mut self,
        getter: &DirectIndexedGetter,
        implementation: Gpr,
        index: Option<Gpr>,
        output: Gpr,
        slow: Label,
        past_end: Option<Label>,
    ) {
        let field = |offset: u32| Address::new(implementation, offset as i32);
        let scratch = self.pinned.scratch;
        let done = self.masm.new_label();
        let current = self.masm.new_label();
        if let Some(fixed) = getter.fixed {
            self.masm.load8(output, &field(fixed.flags));
            self.masm
                .branch_test32(Condition::NonZero, output, u32::from(fixed.mask), current);
        }

        self.masm.move_imm64(output, getter.current_generation);
        self.masm.load64(output, &Address::new(output, 0));
        self.masm
            .branch64_memory(Condition::NotEqual, &field(getter.generation), output, slow);
        self.masm.bind(current);
        if let Some(index) = index {
            if let Some(past_end) = past_end {
                let unknown = self.masm.new_label();
                self.masm
                    .branch32_memory_imm(Condition::Equal, &field(getter.length), -1, unknown);
                self.masm
                    .branch32_memory(Condition::BelowOrEqual, &field(getter.length), index, past_end);
                self.masm.bind(unknown);
            }
            let array = self.masm.new_label();
            self.masm.load64(output, &field(getter.items));
            self.masm.branch64_imm(Condition::NotEqual, output, 0, array);
            self.masm
                .branch32_memory(Condition::NotEqual, &field(getter.cached_index), index, slow);
            self.emit_load_compressed_cell_or_branch(output, &field(getter.cached_item), slow);
            self.masm.jump(done);

            self.masm.bind(array);
            self.masm
                .branch32_memory_imm(Condition::Equal, &field(getter.length), -1, slow);
            self.masm
                .branch32_memory(Condition::BelowOrEqual, &field(getter.length), index, slow);
            let item = self.masm.address_with_index32(output, index, scratch, Scale::Four, 0);
            self.emit_load_compressed_cell_or_branch(output, &item, slow);
        } else {
            self.masm.load32(output, &field(getter.length));
        }
        self.masm.bind(done);
    }

    fn load_main_world_wrapper(&mut self, implementation: Gpr, wrappers: WrapperOffsets, output: Gpr, slow: Label) {
        self.masm.load64(
            output,
            &Address::new(implementation, wrappers.main_world_wrapper as i32),
        );
        self.masm.branch64_imm(Condition::Equal, output, 0, slow);
        self.masm
            .load64(output, &Address::new(output, wrappers.weak_impl_value as i32));
    }

    fn load_result_wrapper(&mut self, implementation: Gpr, wrappers: WrapperOffsets, output: Gpr, slow: Label) {
        self.load_main_world_wrapper(implementation, wrappers, output, slow);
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

    /// Follow the implementation link and load the wrapper of the cell it ends at, branching to `null` for an absent
    /// result or to `slow` if it needs to be created. Clobbers `implementation`.
    fn load_linked_wrapper(
        &mut self,
        receiver: Gpr,
        descriptor: &DirectGetter,
        implementation: Gpr,
        output: Gpr,
        null: Label,
        slow: Label,
    ) {
        let field = |base: Gpr, offset: u32| Address::new(base, offset as i32);
        let value = field(implementation, descriptor.field.offset);
        if descriptor.field.kind == FieldKind::Pointer {
            self.masm.load64(implementation, &value);
            if let WrapperLink::Lazy { offset, wrapper } = descriptor.field.link {
                self.masm.branch64_imm(Condition::Equal, implementation, 0, slow);
                self.emit_load_compressed_cell_or_branch(implementation, &field(implementation, offset), slow);
                self.masm.load64(output, &field(implementation, wrapper));
                self.masm.branch64_imm(Condition::Equal, output, 0, slow);
            } else {
                self.masm.branch64_imm(Condition::Equal, implementation, 0, null);
                self.load_result_wrapper(implementation, descriptor.wrappers, output, slow);
            }
            return;
        }

        self.emit_load_compressed_cell_or_branch(implementation, &value, null);
        match descriptor.field.link {
            WrapperLink::Plain => {}
            WrapperLink::Lazy { .. } => unreachable!("a lazy link starts with a full pointer"),
            WrapperLink::OtherThanSelf => {
                self.masm.branch64_memory(
                    Condition::Equal,
                    &field(receiver, descriptor.wrapper_implementation),
                    implementation,
                    null,
                );
            }
            WrapperLink::OfClass { class, next } => {
                if let Some(next) = next {
                    self.skip_other_classes(implementation, class, next, null);
                } else {
                    self.branch_class_id(implementation, class, Condition::Above, null);
                }
            }
        }
        self.load_result_wrapper(implementation, descriptor.wrappers, output, slow);
    }

    pub(super) fn emit_specialized_getter(&mut self, node: NodeId, descriptor: &DirectGetter) {
        let exit = self.exit_site(node);
        let receiver = self.input(node, 0);
        let implementation = self.temp(node, 0);
        self.load_checked_implementation(receiver, descriptor, implementation, exit);
        if self.graph.node(node).repr == Some(Repr::Float64) {
            self.load_floating_point_field(implementation, descriptor, self.float_output(node));
        } else {
            self.load_field(receiver, descriptor, implementation, self.output(node), exit);
        }
    }

    /// Calls and property probes need a tagged value. A miss can clobber the output.
    pub(super) fn emit_boxed_getter(
        &mut self,
        receiver: Gpr,
        descriptor: &DirectGetter,
        implementation: Gpr,
        output: Gpr,
        slow: Label,
    ) {
        self.load_checked_implementation(receiver, descriptor, implementation, slow);
        let repr = direct_getter_repr(descriptor.field.kind);
        if repr == Repr::Float64 {
            let number = Self::lowering_fpr(0);
            self.load_floating_point_field(implementation, descriptor, number);
            self.box_number(output, number);
        } else {
            self.load_field(receiver, descriptor, implementation, output, slow);
            self.emit_box(output, output, repr);
        }
    }

    fn load_floating_point_field(&mut self, implementation: Gpr, descriptor: &DirectGetter, output: Fpr) {
        let address = Address::new(implementation, descriptor.field.offset as i32);
        match descriptor.field.kind {
            FieldKind::Float32 => self.masm.load_float_as_double(output, &address),
            FieldKind::Float64 => self.masm.load_double(output, &address),
            _ => unreachable!("only floating point fields produce doubles"),
        }
    }

    /// The field in its native representation, with links returned as a tagged object or null.
    fn load_field(&mut self, receiver: Gpr, descriptor: &DirectGetter, implementation: Gpr, output: Gpr, slow: Label) {
        let value = Address::new(implementation, descriptor.field.offset as i32);
        match descriptor.field.kind {
            FieldKind::Flag => {
                let mask = descriptor.field.mask;
                self.masm.load8(output, &value);
                self.masm.and32_imm(output, output, u32::from(mask));
                if mask != 1 {
                    self.masm.shr32_imm(output, output, mask.trailing_zeros() as u8);
                }
            }
            FieldKind::HasCompressedPointer => {
                self.masm.load32(output, &value);
                self.masm.compare32_imm_set(Condition::NotEqual, output, output, 0);
            }
            FieldKind::Float32 | FieldKind::Float64 => unreachable!("floating point fields have their own load"),
            FieldKind::Int16 => self.masm.load16_sign_extend(output, &value),
            FieldKind::Int32 => self.masm.load32(output, &value),
            FieldKind::Uint8 => self.masm.load8(output, &value),
            FieldKind::Uint16 => self.masm.load16(output, &value),
            FieldKind::Uint32 | FieldKind::IndexedLength => {
                if descriptor.field.kind == FieldKind::IndexedLength {
                    let getter = self
                        .runtime
                        .direct_indexed_getter
                        .expect("an indexed length needs indexed storage");
                    assert!(getter.classes.contains(&descriptor.class.host));
                    assert_eq!(descriptor.field.offset, getter.length);
                    self.load_indexed_storage(getter, implementation, None, output, slow, None);
                } else {
                    self.masm.load32(output, &value);
                }
                // The native getter returns a double for the upper half of the unsigned range.
                self.masm.branch_test32(Condition::Negative, output, u32::MAX, slow);
            }
            FieldKind::Pointer | FieldKind::CompressedPointer => {
                let done = self.masm.new_label();
                if let Some(offset) = descriptor.receiver_wrapper {
                    let wrapper = Address::new(implementation, offset as i32);
                    self.masm.branch64_memory(Condition::NotEqual, &wrapper, receiver, slow);
                } else {
                    self.load_main_world_wrapper(implementation, descriptor.wrappers, output, slow);
                    self.masm.branch64(Condition::NotEqual, output, receiver, slow);
                }

                let null = self.masm.new_label();
                self.load_linked_wrapper(receiver, descriptor, implementation, output, null, slow);
                self.box_object(output);
                self.masm.jump(done);

                self.masm.bind(null);
                self.masm.move_imm64(output, value::NULL);
                self.masm.bind(done);
            }
        }
    }

    /// Hit only for supported property indices. A miss can still find a property on the prototype.
    /// With `reads_past_end`, an index past the known length reads undefined where the prototype
    /// chain has no indexed property to find.
    pub(super) fn emit_direct_indexed_getter(&mut self, node: NodeId, reads_past_end: bool) {
        let getter = self
            .runtime
            .direct_indexed_getter
            .expect("feedback requires registered indexed storage");
        let receiver = self.temp(node, 0);
        let implementation = self.temp(node, 1);
        let output = self.output(node);
        let failure = self.probe_failure_label();
        let slow = failure.0;
        let done = self.masm.new_label();
        self.unbox_object_or_branch(receiver, self.input(node, 0), slow);
        self.masm
            .branch_test32(Condition::Negative, self.input(node, 1), u32::MAX, slow);
        self.check_platform_object(receiver, slow);
        let supported = self.masm.new_label();
        self.masm.load64(
            output,
            &Address::new(receiver, self.runtime.layout.host_object_host_class as i32),
        );
        for &class in getter.classes {
            self.masm
                .branch64_imm(Condition::Equal, output, class as i64, supported);
        }
        self.masm.jump(slow);
        self.masm.bind(supported);

        self.load_implementation(receiver, getter.wrapper_implementation, implementation, slow);
        self.masm.branch64_memory(
            Condition::NotEqual,
            &Address::new(implementation, getter.main_world_wrapper as i32),
            receiver,
            slow,
        );
        let past_end = reads_past_end.then(|| self.masm.new_label());
        self.load_indexed_storage(
            getter,
            implementation,
            Some(self.input(node, 1)),
            receiver,
            slow,
            past_end,
        );
        self.load_result_wrapper(receiver, getter.item_wrappers, output, slow);
        self.box_object(output);
        if let Some(past_end) = past_end {
            // NB: Legacy platform objects have no own properties at array indices
            //     that are not supported property indices, nor look them up as
            //     named properties, so such a read reads the prototype chain.
            //     The registration vouches for that; an own indexed property in
            //     the receiver's storage still takes the slow path.
            //     %Object.prototype% is an immutable prototype exotic object, so
            //     the chain ends there.
            self.masm.jump(done);
            self.masm.bind(past_end);
            self.emit_unbox_cell(receiver, self.input(node, 0));
            self.branch_if_indexed_properties(receiver, slow);
            self.branch_unless_any_plain_prototype(receiver, implementation, slow);
            self.branch_unless_plain_prototype(implementation, self.runtime.object_prototype, implementation, slow);
            self.masm.move_imm64(output, value::UNDEFINED);
        }
        self.bind_probe_failure(output, value::EMPTY, failure, done);
    }
}
