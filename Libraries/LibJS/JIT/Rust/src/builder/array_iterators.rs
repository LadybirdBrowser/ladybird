/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Iteration over arrays, built as IR: `GetIterator` iterates arrays in fast
//! array mode, without an iterator. `IteratorStep` and `IteratorNextUnpack`
//! advance both fast array iterations and array iterators like
//! `%ArrayIteratorPrototype%.next`. Their slow paths handle other iterators.

use libjs_abi::GetIteratorMode;

use super::Flow;
use super::GraphBuilder;
use super::checks::SlowPaths;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::snapshot::keyed_feedback_bits::ARRAY_ITERATOR;
use crate::snapshot::keyed_feedback_bits::ITERATOR_KINDS_MASK;

impl<'a> GraphBuilder<'a, '_> {
    /// The builtin `%ArrayIteratorPrototype%.next` of the realm of the
    /// compiled code, if `%ArrayIteratorPrototype%` held it when the
    /// snapshot was taken.
    fn array_iterator_next(&mut self) -> Option<NodeId> {
        let next = self.runtime.array_iterator_next?;
        self.embed(next);
        let bits = self.boxed_object(next);
        Some(self.constant(bits))
    }

    /// Builds `GetIterator` (`Handling::Expanded`) of a synchronous iterator
    /// in fast array mode (see `Op::OpenArrayIteration`), where the
    /// instruction allows it: the index 0, the array, and not done.
    ///
    /// Arrays of the realm are iterated in that mode while they inherit
    /// `%Array.prototype.values%` as their `@@iterator` and the realm's
    /// array iterators have the builtin `next` method. The realm holds a
    /// valid watchpoint set for each while it knows that they do, which the
    /// code checks inline, like that the array has no named properties, of
    /// which an own `@@iterator` would be one. Where that fails, the code
    /// asks the runtime, which watches the intrinsics anew where unrelated
    /// changes fired the sets. Returns `None`, having built nothing, where
    /// the instruction does not allow fast array mode, and where the realm
    /// held no valid set for one when the snapshot was taken: it never holds
    /// one again then.
    pub(super) fn try_build_get_iterator(
        &mut self,
        iterable: Operand,
        mode: u8,
    ) -> Result<Option<Flow>, CompileFailure> {
        if mode != GetIteratorMode::SyncAllowFastArray as u8 {
            return Ok(None);
        }
        let (Some(next_watchpoint_set_address), Some(iterator_method_watchpoint_set_address)) = (
            self.runtime.array_iterator_next_watchpoint_set_address,
            self.runtime.array_iterator_method_watchpoint_set_address,
        ) else {
            return Ok(None);
        };
        let iterable = self.read(iterable)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let first_index = self.constant(value::int32(0));
        let not_done = self.constant(value::FALSE);
        self.embed(self.runtime.realm);
        for watchpoint_set_address in [next_watchpoint_set_address, iterator_method_watchpoint_set_address] {
            let watchpoint_set_address = self.typed_constant(watchpoint_set_address, Repr::Pointer);
            self.branch_to_next_case(
                &mut slow_paths,
                BranchCondition::HoldsValidWatchpointSet,
                &[watchpoint_set_address],
                true,
            );
        }
        let array = self.branch_to_next_case(&mut slow_paths, BranchCondition::Object, &[iterable], true);
        let address = self.cell_address(array);
        self.embed(self.runtime.array_prototype);
        self.branch_to_next_case(
            &mut slow_paths,
            BranchCondition::ArrayWithRealmArrayPrototypeAndNoNamedProperties,
            &[address],
            true,
        );
        self.end_hot_path(&mut slow_paths, &[first_index, array, not_done]);

        let started = self.start_next_case(&mut slow_paths);
        debug_assert!(started, "values that fail the checks go on to the next case");
        let array = self.emit(Op::OpenArrayIteration, &[iterable], Some(Repr::Tagged));
        let array = self.branch_if_empty(&mut slow_paths, array);
        let outputs = self.join_paths(slow_paths, &[first_index, array, not_done], |_, _| {});
        self.write_joined_outputs(outputs).map(Some)
    }

    /// Builds `IteratorStep` and `IteratorNextUnpack` for arrays with
    /// packed or holey elements, stepped like `%ArrayIteratorPrototype%.next`
    /// steps array iterators over their values: the element at the index,
    /// which moves on to the next one, or done once the index reaches the
    /// length of the array. Holes take the slow path if a prototype may have
    /// elements, even for an elision, since the array iterator reads the
    /// element inside its next method.
    ///
    /// In fast array mode (see `get_iterator()` in the runtime), the iterator
    /// operand holds the index, an int32 until the slow path makes it a
    /// double, the next operand holds the array, and the done operand tells
    /// when the iteration is done. Otherwise, array
    /// iterators whose next method is the builtin one hold the array and the
    /// index, if the realm's array iterators had that method when the
    /// snapshot was taken, and if the instruction stepped array iterators
    /// (see `iterator_kind_seen()`).
    pub(super) fn build_iterator_step<const N: usize>(
        &mut self,
        instruction: &Instruction,
        iterator_object: Operand,
        iterator_next: Operand,
        iterator_done: Operand,
        outputs: impl Fn([NodeId; 3]) -> [NodeId; N],
    ) -> Result<Flow, CompileFailure> {
        let iterator = self.read(iterator_object)?;
        let next = self.read(iterator_next)?;
        let iterator_is_done = self.read(iterator_done)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let undefined = self.constant(value::UNDEFINED);
        let done = self.constant(value::TRUE);
        let kind = ElementsKind::Holey;

        let (exhausted, live) =
            self.branch_both_ways(BranchCondition::TaggedEquals { equal: true }, &[iterator_is_done, done]);
        self.block = exhausted;
        self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

        // Fast array mode.
        self.block = live;
        let index = self.branch_to_next_case(&mut slow_paths, BranchCondition::NonNegativeInt32, &[iterator], true);
        let array = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[next], true);
        let array = self.branch_to_slow_path(&mut slow_paths, BranchCondition::ElementsKind(kind), &[array], true);
        let array = self.cell_address(array);
        let array = self.branch_to_slow_path(&mut slow_paths, BranchCondition::MagicalLength, &[array], true);
        let index = self.emit(Op::UnboxInt32, &[index], Some(Repr::Int32));
        let length = self.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
        let (inside, outside) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, length]);

        // NB: The done operand keeps the iteration done, also if the array
        //     grows.
        self.block = outside;
        self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

        self.block = inside;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, length]);
        self.build_array_iteration_element(&mut slow_paths, kind, array, index, |builder, element, next_index| {
            let next_index = builder.emit(Op::BoxInt32, &[next_index], Some(Repr::Tagged));
            outputs([element, next_index, iterator_is_done])
        });

        // Array iterators. NB: Without them, the other values take the slow
        //     path.
        let builtin_next = self
            .array_iterator_next()
            .filter(|_| self.iterator_kind_seen(instruction, ARRAY_ITERATOR));
        let Some(builtin_next) = builtin_next else {
            let outputs = self.join_hot_paths_with(slow_paths, |_, _| {});
            return self.write_joined_outputs(outputs);
        };
        let started = self.start_next_case(&mut slow_paths);
        debug_assert!(started, "values other than indices go on to the next case");
        self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::TaggedEquals { equal: true },
            &[next, builtin_next],
            true,
        );
        let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[iterator], true);
        let object = self.cell_address(object);
        let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::ArrayIterator, &[object], true);

        // NB: Done iterators no longer have an array.
        let array = self.emit(Op::LoadArrayIteratorArray, &[object], Some(Repr::Tagged));
        let (exhausted, live) = self.branch_both_ways(BranchCondition::Undefined, &[array]);
        self.block = exhausted;
        self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

        self.block = live;
        let array = self.refine(BranchCondition::Undefined, false, &[array]);
        let array = self.branch_to_slow_path(&mut slow_paths, BranchCondition::ElementsKind(kind), &[array], true);
        let array = self.cell_address(array);
        // NB: Array iterators iterate array-likes up to their `length`,
        //     which only arrays keep as the size of their elements.
        let array = self.branch_to_slow_path(&mut slow_paths, BranchCondition::MagicalLength, &[array], true);
        let index = self.emit(Op::LoadArrayIteratorIndex, &[object], Some(Repr::Int32));
        let length = self.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
        let (inside, outside) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, length]);

        // NB: The array has no element at the index, so the iterator is done.
        self.block = outside;
        self.emit(Op::FinishArrayIterator, &[object], None);
        self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

        self.block = inside;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, length]);
        self.build_array_iteration_element(&mut slow_paths, kind, array, index, |builder, element, next_index| {
            builder.emit(Op::StoreArrayIteratorIndex, &[object, next_index], None);
            outputs([element, iterator, iterator_is_done])
        });
        let outputs = self.join_hot_paths_with(slow_paths, |_, _| {});
        self.write_joined_outputs(outputs)
    }

    /// Whether `instruction` (an `IteratorStep` or `IteratorNextUnpack`)
    /// stepped iterators of `kind`, a bit of `ITERATOR_KINDS_MASK`, as the
    /// keyed feedback it shares with the `GetIterator` that got them tells.
    /// An instruction without that feedback counts as one that stepped array
    /// iterators. Iterators of kinds it did not step take the slow path,
    /// which only costs time.
    fn iterator_kind_seen(&self, instruction: &Instruction, kind: u32) -> bool {
        let kinds = self.keyed_feedback_bits(instruction).unwrap_or(0) & ITERATOR_KINDS_MASK;
        if kinds == 0 {
            return kind == ARRAY_ITERATOR;
        }
        kinds & kind != 0
    }

    /// Builds the step to the element of `array` at `index`, which is below
    /// its length. `outputs` takes the element and the next index.
    fn build_array_iteration_element<const N: usize>(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        kind: ElementsKind,
        array: NodeId,
        index: NodeId,
        outputs: impl Fn(&mut Self, NodeId, NodeId) -> [NodeId; N],
    ) {
        let finish_step = |builder: &mut Self, slow_paths: &mut SlowPaths<'a>, element, index| {
            let one = builder.int32_constant(1);
            let next_index =
                builder.emit_checked(Op::Int32Binary { op: BinaryOp::Add }, &[index, one], Some(Repr::Int32));
            let outputs = outputs(builder, element, next_index);
            builder.end_hot_path(slow_paths, &outputs);
        };

        // NB: Holey elements below the length may be past the capacity.
        //     Elements are accessed through the array (see
        //     `element_storage_and_bound()`).
        let in_bounds = BranchCondition::IndexInBounds;
        let capacity = self.emit(Op::LoadElementsCapacity, &[array], Some(Repr::Int32));
        let (room, no_room) = self.branch_with_cold_side(in_bounds, &[index, capacity], true);
        self.block = room;
        let stored_index = self.refine(in_bounds, true, &[index, capacity]);
        let element = self.load_element(kind, array, stored_index);
        let empty = self.constant(value::EMPTY);
        let is_empty = BranchCondition::TaggedEquals { equal: true };
        let (found, hole) = self.branch_with_cold_side(is_empty, &[element, empty], false);

        self.block = found;
        let element = self.refine(is_empty, false, &[element, empty]);
        finish_step(self, slow_paths, element, stored_index);

        self.join_blocks(&[no_room, hole]);
        self.graph.blocks[self.block.index()].is_cold = true;
        self.embed(self.runtime.array_prototype);
        self.embed(self.runtime.object_prototype);
        self.branch_to_slow_path(slow_paths, BranchCondition::PlainArrayPrototypeChain, &[array], true);
        self.graph.blocks[self.block.index()].is_cold = true;
        let undefined = self.constant(value::UNDEFINED);
        finish_step(self, slow_paths, undefined, index);
    }
}
