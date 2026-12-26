/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the array ops that `Array.prototype.push` of one value is
//! built from, the way its own fast path for packed arrays appends.

use super::RegisterList;
use super::slow_path_calls::slow_path_saved_registers;
use super::{Codegen, Register, register_of};
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::code::Repr;
use crate::ir::NodeId;
use crate::ir::value;
use crate::regalloc::Location;
use crate::snapshot::CellId;

/// The most values a call takes on the native stack (see `push_input_values()`): bound arguments of
/// `Function.prototype.bind` and items of `Array.prototype.splice`. Each is a store in the code and a word of native
/// stack at the call; calls with more are rare and stay ordinary native calls.
pub const MAX_INPUT_VALUES: usize = 32;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Calls the splice helper with the inserted values on the native
    /// stack. The receiver, start and delete count are in argument registers.
    pub(in crate::codegen) fn emit_call_array_splice(&mut self, node: NodeId) {
        let bytes = self.push_input_values(node, 3, 4);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(self.runtime.array_splice);
        if bytes != 0 {
            self.masm.add64_imm(M::STACK_POINTER, M::STACK_POINTER, bytes);
        }
    }

    /// Stores the inputs of a call from `first` on to the native stack, from
    /// wherever they are (see `InputConstraint::Anywhere`), and puts their
    /// address and count in argument registers `argument` and
    /// `argument + 1`, after storing the inputs that may be in them. Returns
    /// how many bytes the caller gives back to the stack after the call.
    pub(in crate::codegen) fn push_input_values(&mut self, node: NodeId, first: usize, argument: usize) -> i64 {
        let count = self.graph.node(node).inputs.len() - first;
        debug_assert!(count <= MAX_INPUT_VALUES, "builders cap the values of a call");
        let bytes = ((count * 8 + 15) & !15) as i64;
        if bytes != 0 {
            self.masm.allocate_stack(bytes);
        }
        let scratch = self.pinned.scratch;
        // NB: Spill slots and locals are addressed from the stack pointer, which is `bytes` lower now.
        let below = bytes as i32;
        for index in 0..count {
            let address = StoreAddress::outside_heap(Address::new(M::STACK_POINTER, (index * 8) as i32));
            let input = self.graph.node(node).inputs[index + first];
            debug_assert_eq!(
                self.graph.node(input).repr.unwrap_or(Repr::Tagged),
                Repr::Tagged,
                "the values are tagged"
            );
            match self.allocation.inputs(node)[index + first] {
                Location::Register(register) => match register_of(register) {
                    Register::General(value) => self.masm.store64(&address, value),
                    Register::Float(_) => unreachable!("the values are tagged"),
                },
                Location::Constant(bits, repr) => self.store_constant(&address, bits, repr),
                Location::Stack(slot) => {
                    let from = self.spill_address(slot);
                    self.masm
                        .load64(scratch, &Address::new(from.base, from.displacement + below));
                    self.masm.store64(&address, scratch);
                }
                // NB: Nodes that publish no frames run in the compiled function's frame.
                Location::Frame(slot) if !self.publishes_frames(node) => {
                    let from = self.frame_home_address(self.pinned.frame, slot);
                    self.masm.load64(scratch, &from);
                    self.masm.store64(&address, scratch);
                }
                Location::Frame(slot) => {
                    let root_frame = self.local_address(self.locals.root_frame);
                    self.masm
                        .load64(scratch, &Address::new(root_frame.base, root_frame.displacement + below));
                    let from = self.frame_home_address(scratch, slot);
                    self.masm.load64(scratch, &from);
                    self.masm.store64(&address, scratch);
                }
            }
        }
        self.masm.move64(M::ARGUMENT_GPRS[argument], M::STACK_POINTER);
        self.masm.move_imm32(M::ARGUMENT_GPRS[argument + 1], count as u32);
        bytes
    }

    /// `CheckAppendableArray`: exits unless the input is an array that
    /// `Array.prototype.push` appends to without any observable step.
    pub(in crate::codegen) fn emit_check_appendable_array(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let receiver = self.input(node, 0);
        let (array, prototype) = (self.temp(node, 0), self.temp(node, 1));

        self.unbox_object_or_branch(array, receiver, exit);
        self.branch_unless_plain_array(array, prototype, exit);
        self.masm
            .load8(scratch, &Address::new(array, layout.array_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.array_flag_length_not_writable),
            exit,
        );
        // Packed indexed storage, or none yet.
        let known_kind = self.masm.new_label();
        self.masm
            .load8(scratch, &Address::new(array, layout.object_indexed_storage_kind as i32));
        self.masm.branch32_imm(
            Condition::Equal,
            scratch,
            i32::from(layout.indexed_storage_kind_packed),
            known_kind,
        );
        self.masm.branch32_imm(
            Condition::NotEqual,
            scratch,
            i32::from(layout.indexed_storage_kind_none),
            exit,
        );
        self.masm.bind(known_kind);
    }

    /// Branches to `fail` unless the object at `array` is an array that
    /// can get a new element without any observable step: an extensible
    /// array that does not interfere with indexed access, no proxy target,
    /// whose prototype chain is the realm's default one without indexed
    /// properties. Keeps `array`, and clobbers `prototype`.
    pub(super) fn branch_unless_plain_array(&mut self, array: Gpr, prototype: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        self.masm
            .load16(scratch, &Address::new(array, offsets.object_flags as i32));
        let flags = layout.object_flag_has_magical_length | layout.object_flag_is_extensible;
        self.masm
            .and32_imm(scratch, scratch, u32::from(flags | layout.object_flag_may_interfere));
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, i32::from(flags), fail);
        self.masm
            .load8(scratch, &Address::new(array, layout.array_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.array_flag_is_proxy_target),
            fail,
        );

        // NB: %Object.prototype% is an immutable prototype exotic object,
        //     so the chain ends there.
        self.branch_unless_plain_prototype(array, self.runtime.array_prototype, prototype, fail);
        self.branch_unless_plain_prototype(prototype, self.runtime.object_prototype, prototype, fail);
    }

    /// A branch on `BranchCondition::PlainArrayPrototypeChain`: to `target`
    /// where the object at `object` is an array whose prototype chain is the
    /// realm's default one, without indexed properties, or where it is not,
    /// with `invert`.
    pub(in crate::codegen) fn emit_branch_on_plain_array_prototype_chain(
        &mut self,
        node: NodeId,
        object: Gpr,
        target: Label,
        invert: bool,
    ) {
        let prototype = self.temp(node, 0);
        let scratch = self.pinned.scratch;
        let other = self.masm.new_label();
        let fail = if invert { target } else { other };
        self.masm
            .load16(scratch, &Address::new(object, self.runtime.offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::Zero,
            scratch,
            u32::from(self.runtime.layout.object_flag_has_magical_length),
            fail,
        );
        // NB: %Object.prototype% is an immutable prototype exotic object,
        //     so the chain ends there.
        self.branch_unless_plain_prototype(object, self.runtime.array_prototype, prototype, fail);
        self.branch_unless_plain_prototype(prototype, self.runtime.object_prototype, prototype, fail);
        if !invert {
            self.masm.jump(target);
        }
        self.masm.bind(other);
    }

    /// A branch on `BranchCondition::ArrayWithRealmArrayPrototypeAndNoNamedProperties`:
    /// to `target` where the object at `object` is an array whose shape has
    /// the realm's `%Array.prototype%` as its prototype and no named
    /// properties, or where it is not, with `invert`.
    pub(in crate::codegen) fn emit_branch_on_array_with_realm_array_prototype_and_no_named_properties(
        &mut self,
        node: NodeId,
        object: Gpr,
        target: Label,
        invert: bool,
    ) {
        let shape = self.temp(node, 0);
        let scratch = self.pinned.scratch;
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        let other = self.masm.new_label();
        let fail = if invert { target } else { other };
        self.masm
            .load16(scratch, &Address::new(object, offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::Zero,
            scratch,
            u32::from(layout.object_flag_has_magical_length),
            fail,
        );
        self.emit_load_compressed_cell(shape, &Address::new(object, offsets.object_shape as i32));
        self.masm.branch32_memory_cell(
            Condition::NotEqual,
            &Address::new(shape, layout.shape_prototype as i32),
            self.runtime.array_prototype.compressed(),
            fail,
        );
        self.masm
            .load32(scratch, &Address::new(shape, layout.shape_property_count as i32));
        self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, fail);
        if !invert {
            self.masm.jump(target);
        }
        self.masm.bind(other);
    }

    /// `LoadElementsCapacity`: the capacity of packed or holey indexed
    /// storage, and 0 without storage.
    pub(in crate::codegen) fn emit_load_elements_capacity(&mut self, node: NodeId) {
        let (object, output, elements) = (self.input(node, 0), self.output(node), self.temp(node, 0));
        let layout = self.runtime.layout;
        let none = self.masm.new_label();
        let done = self.masm.new_label();
        self.masm
            .load64(elements, &Address::new(object, layout.object_indexed_elements as i32));
        self.masm.branch_test64(Condition::Zero, elements, u64::MAX, none);
        // NB: The runtime allocates no storage whose capacity is not an int32.
        self.masm
            .load32(output, &Address::new(elements, layout.indexed_elements_capacity));
        self.masm.bind(done);
        self.deferred_missing_elements.push((node, none, done));
    }

    /// The capacities of objects without storage, which few arrays that code
    /// reads elements of are.
    pub(super) fn emit_deferred_missing_elements(&mut self) {
        for (node, none, done) in self.deferred_missing_elements.take() {
            self.annotate(super::CodeAnnotation::Deferred(node));
            self.masm.bind(none);
            self.masm.move_imm32(self.output(node), 0);
            self.masm.jump(done);
        }
    }

    /// `AppendElement`: stores the value at the index of the object's
    /// number of elements, below their capacity, and counts it, which makes
    /// the new number the output.
    pub(in crate::codegen) fn emit_append_element_node(&mut self, node: NodeId) {
        let (object, index) = (self.input(node, 0), self.input(node, 1));
        let (elements, output, scratch) = (self.temp(node, 0), self.output(node), self.pinned.scratch);
        let layout = self.runtime.layout;
        let size = StoreAddress::without_cells(Address::new(object, layout.object_indexed_array_like_size as i32));
        self.masm.move32(output, index);
        self.masm.add32_imm(output, output, 1);
        self.masm.store32(&size, output);
        self.masm
            .load64(elements, &Address::new(object, layout.object_indexed_elements as i32));
        let slot = self
            .masm
            .address_with_index32(elements, index, scratch, Scale::Eight, 0);
        self.store_input_in_cell(&slot, node, 2);
    }

    /// `PopElement`: loads the element at the index of the object's new
    /// number of elements, stores the empty value in its place, and counts
    /// the elements as that number.
    pub(in crate::codegen) fn emit_pop_element_node(&mut self, node: NodeId) {
        let (object, new_size) = (self.input(node, 0), self.input(node, 1));
        let (element, output) = (self.temp(node, 0), self.output(node));
        let layout = self.runtime.layout;
        self.masm
            .load64(element, &Address::new(object, layout.object_indexed_elements as i32));
        // NB: The output, which is in no input, holds the zero-extended index.
        self.masm.move32(output, new_size);
        self.masm
            .load_effective_address(element, &Address::indexed(element, output, Scale::Eight, 0));
        self.masm.store32(
            &StoreAddress::without_cells(Address::new(object, layout.object_indexed_array_like_size as i32)),
            new_size,
        );
        self.masm.load64(output, &Address::new(element, 0));
        self.store_constant_value_in_cell(&Address::new(element, 0), value::EMPTY);
    }

    /// Puts the prototype of `object` in `dst`, or branches to `fail`
    /// unless it is `expected` and has no indexed properties. `dst` may be
    /// `object`.
    pub(super) fn branch_unless_plain_prototype(&mut self, object: Gpr, expected: CellId, dst: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        self.emit_load_compressed_cell(scratch, &Address::new(object, offsets.object_shape as i32));
        self.masm.branch32_memory_cell(
            Condition::NotEqual,
            &Address::new(scratch, layout.shape_prototype as i32),
            expected.compressed(),
            fail,
        );
        self.move_cell(dst, expected);
        self.branch_unless_plain_indexed_object(dst, fail);
    }

    /// Branches to `fail` unless the object at `object` has a prototype
    /// that has no indexed properties and does not interfere with indexed
    /// property access, which it leaves in `dst`.
    pub(super) fn branch_unless_any_plain_prototype(&mut self, object: Gpr, dst: Gpr, fail: Label) {
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        self.emit_load_compressed_cell(dst, &Address::new(object, offsets.object_shape as i32));
        self.emit_load_compressed_cell_or_branch(dst, &Address::new(dst, layout.shape_prototype as i32), fail);
        self.branch_unless_plain_indexed_object(dst, fail);
    }

    /// Branches to `fail` if the object at `object` has indexed properties
    /// or may interfere with indexed property access.
    fn branch_unless_plain_indexed_object(&mut self, object: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        let offsets = self.runtime.offsets;
        let layout = self.runtime.layout;
        self.branch_if_indexed_properties(object, fail);
        self.masm
            .load16(scratch, &Address::new(object, offsets.object_flags as i32));
        self.masm.branch_test32(
            Condition::NonZero,
            scratch,
            u32::from(layout.object_flag_may_interfere),
            fail,
        );
    }

    /// Branches to `fail` if the object at `object` has indexed properties
    /// in its own storage.
    pub(super) fn branch_if_indexed_properties(&mut self, object: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        self.masm.load32(
            scratch,
            &Address::new(object, layout.object_indexed_array_like_size as i32),
        );
        self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, fail);
    }

    /// `CallArrayPush`: calls `RuntimeInfo::array_push`, which grows the
    /// array's elements, saving the registers the call clobbers.
    pub(in crate::codegen) fn emit_call_array_push(&mut self, node: NodeId) {
        let scratch = self.pinned.scratch;
        let (receiver, value, output) = (self.input(node, 0), self.input(node, 1), self.output(node));
        let saved = self.registers_live_across_call(node);
        self.emit_save_across_call(node, &saved);
        // NB: Either may be in the other's argument register.
        let arguments: [Gpr; 2] = [M::ARGUMENT_GPRS[0], M::ARGUMENT_GPRS[1]];
        self.masm.move64(scratch, receiver);
        self.masm.move64(arguments[1], value);
        self.emit_unbox_cell(arguments[0], scratch);
        self.masm.call_absolute(self.runtime.array_push);
        self.masm.move64(output, M::RETURN_GPRS[0]);
        self.emit_restore_after_call(node, &saved);
    }

    /// `CallStoreHoleyElement`: calls `RuntimeInfo::store_holey_element`,
    /// saving the registers the call clobbers.
    pub(in crate::codegen) fn emit_call_store_holey_element(&mut self, node: NodeId) {
        let saved = slow_path_saved_registers::<M>().iter().collect::<RegisterList<_>>();
        self.emit_save_across_call(node, &saved);
        // NB: The inputs may be in each other's argument registers, which the saves area holds the values of.
        for (input, argument) in M::ARGUMENT_GPRS.iter().take(3).enumerate() {
            let value = self.input(node, input);
            match saved.iter().position(|register| *register == value) {
                Some(index) => {
                    let address = self.save_address(index);
                    self.masm.load64(*argument, &address);
                }
                None => self.masm.move64(*argument, value),
            }
        }
        self.masm.call_absolute(self.runtime.store_holey_element);
        self.emit_restore_after_call(node, &saved);
    }
}
