/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Iteration over arrays, built as IR: `GetIterator` iterates arrays in fast
//! array mode, without an iterator. `IteratorStep` and `IteratorNextUnpack`
//! advance both fast array iterations and array iterators like
//! `%ArrayIteratorPrototype%.next`. They take the steps of Map, Set and
//! String iterators through the runtime, and their slow paths handle other
//! iterators.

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
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::PropertyKind;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::Intrinsic;
use crate::snapshot::keyed_feedback_bits::ARRAY_ENTRIES;
use crate::snapshot::keyed_feedback_bits::ARRAY_ITERATOR;
use crate::snapshot::keyed_feedback_bits::ARRAY_KEYS;
use crate::snapshot::keyed_feedback_bits::FAST_ARRAY_MODE;
use crate::snapshot::keyed_feedback_bits::ITERATED_ITERATOR;
use crate::snapshot::keyed_feedback_bits::ITERATOR_KINDS_MASK;
use crate::snapshot::keyed_feedback_bits::MAGICAL_LENGTH;
use crate::snapshot::keyed_feedback_bits::MAP_ITERATOR;
use crate::snapshot::keyed_feedback_bits::SET_ITERATOR;
use crate::snapshot::keyed_feedback_bits::STRING_ITERATOR;

impl<'a> GraphBuilder<'a, '_> {
    /// A builtin `next` method of the realm of the compiled code (like
    /// `%ArrayIteratorPrototype%.next`), if its prototype held it when the
    /// snapshot was taken.
    fn builtin_next(&mut self, next: Option<CellId>) -> Option<NodeId> {
        let next = next?;
        self.embed(next);
        let bits = self.boxed_object(next);
        Some(self.constant(bits))
    }

    /// Builds `GetIterator` (`Handling::Expanded`) of a synchronous iterator
    /// of strings, where the instruction got String iterators before, and in
    /// fast array mode (see `Op::OpenArrayIteration`), where the instruction
    /// allows it.
    ///
    /// While the realm watches the builtin @@iterator and next methods of
    /// strings, keep a string iterator as the string and its next code unit
    /// index. Only sites that already allow this representation for arrays
    /// can use it. Other sites need the actual iterator and next method.
    ///
    /// In fast array mode, the iteration starts at the index 0, of the array,
    /// and not done. Arrays of the realm are iterated in that mode while they
    /// inherit `%Array.prototype.values%` as their `@@iterator` and the
    /// realm's array iterators have the builtin `next` method. The realm
    /// holds a valid watchpoint set for each while it knows that they do,
    /// which the code checks inline, like that the array has no named
    /// properties, of which an own `@@iterator` would be one. Where that
    /// fails, the code asks the runtime, which watches the intrinsics anew
    /// where unrelated changes fired the sets. Fast array mode is left out
    /// where the realm held no valid set for one when the snapshot was
    /// taken: it never holds one again then.
    ///
    /// A Map or Set, an iterator of one, or an array iterator, gets the
    /// iterator that the runtime gets for it without running any code
    /// (`Intrinsic::GetMapIterator` and the like), where the instruction got
    /// iterators of that kind before: a new one of a Map or Set, and the
    /// iterator itself of an iterator, while the realm knows that their
    /// iteration methods are its builtins, which it watches, and on which
    /// the code depends like on the one of strings. Their next method is
    /// then the builtin one of their kind, the one the snapshot has. The
    /// runtime declines for other values, which go on to the next case.
    /// Array iterators are only got where the instruction got iterators
    /// that were the iterable itself (`ITERATED_ITERATOR`).
    ///
    /// Returns `None`, having built nothing, where none applies.
    pub(super) fn try_build_get_iterator(
        &mut self,
        instruction: &Instruction,
        iterable: Operand,
        mode: u8,
    ) -> Result<Option<Flow>, CompileFailure> {
        if mode == GetIteratorMode::Direct as u8 {
            // NB: IterateDirect reads next even when @@iterator has been replaced.
            return Ok(None);
        }
        let string_iteration = self.runtime.string_iteration.map(|iteration| iteration.watchpoint).zip(
            self.runtime.string_iterator_next.filter(|_| {
                mode != GetIteratorMode::Async as u8 && self.iterator_kind_seen(instruction, STRING_ITERATOR)
            }),
        );
        let watchpoint_set_addresses = match (
            self.runtime.array_iterator_next_watchpoint_set_address,
            self.runtime.array_iterator_method_watchpoint_set_address,
        ) {
            (Some(next), Some(method))
                if mode == GetIteratorMode::SyncAllowFastArray as u8
                    && self.iterator_kind_seen(instruction, FAST_ARRAY_MODE) =>
            {
                Some([next, method])
            }
            _ => None,
        };
        // NB: Only the kinds the instruction got are built, not array
        //     iterators where it has no feedback, since each case is a call.
        //     The array iterator case only gets iterators that are the
        //     iterable itself, which arrays in fast array mode, typed arrays
        //     and the like are not.
        let kinds = self.keyed_feedback_bits(instruction).unwrap_or(0);
        let runtime = &self.runtime;
        let iterator_cases = [
            (
                MAP_ITERATOR,
                runtime.map_iteration_watchpoint_set,
                runtime.map_iterator_next,
                Intrinsic::GetMapIterator,
            ),
            (
                SET_ITERATOR,
                runtime.set_iteration_watchpoint_set,
                runtime.set_iterator_next,
                Intrinsic::GetSetIterator,
            ),
            (
                ARRAY_ITERATOR | ITERATED_ITERATOR,
                runtime.array_iterator_iteration_watchpoint_set,
                runtime.array_iterator_next,
                Intrinsic::GetArrayIterator,
            ),
        ]
        .map(|(feedback, watchpoint_set, next, intrinsic)| {
            let seen = mode != GetIteratorMode::Async as u8 && kinds & feedback == feedback;
            seen.then_some((watchpoint_set?, next?, intrinsic))
        });
        if string_iteration.is_none()
            && watchpoint_set_addresses.is_none()
            && iterator_cases.iter().all(Option::is_none)
        {
            return Ok(None);
        }
        let iterable = self.read(iterable)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let not_done = self.constant(value::FALSE);
        let empty = self.constant(value::EMPTY);
        // NB: Each case after the first starts where the values the case
        //     before it did not take go on.
        let mut first_case = true;
        if let Some((watchpoint_set, next)) = string_iteration {
            first_case = false;
            let string = self.branch_to_next_case(&mut slow_paths, BranchCondition::String, &[iterable], true);
            self.assume_watchpoint_set_valid(watchpoint_set);
            if mode == GetIteratorMode::SyncAllowFastArray as u8 {
                let position = self.constant(value::int32(0));
                self.end_hot_path(&mut slow_paths, &[position, string, not_done]);
            } else {
                let next = self.builtin_next(Some(next)).expect("the snapshot has the next method");
                let iterator = self.emit(
                    Op::CallIntrinsic {
                        intrinsic: Intrinsic::GetStringIterator,
                    },
                    &[string],
                    Some(Repr::Tagged),
                );
                let iterator = self.branch_if_empty(&mut slow_paths, iterator);
                self.end_hot_path(&mut slow_paths, &[iterator, next, not_done]);
            }
        }
        if let Some(watchpoint_set_addresses) = watchpoint_set_addresses {
            if !first_case {
                let started = self.start_next_case(&mut slow_paths);
                debug_assert!(started, "values other than strings go on to the next case");
            }
            first_case = false;
            let first_index = self.constant(value::int32(0));
            self.embed(self.runtime.realm);
            for watchpoint_set_address in watchpoint_set_addresses {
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
            let array = self.branch_to_next_case(
                &mut slow_paths,
                BranchCondition::TaggedEquals { equal: true },
                &[array, empty],
                false,
            );
            self.end_hot_path(&mut slow_paths, &[first_index, array, not_done]);
        }
        for (watchpoint_set, next, intrinsic) in iterator_cases.into_iter().flatten() {
            if !first_case && !self.start_next_case(&mut slow_paths) {
                break;
            }
            first_case = false;
            let next = self.builtin_next(Some(next)).expect("the snapshot has the next method");
            self.assume_watchpoint_set_valid(watchpoint_set);
            let iterator = self.emit(Op::CallIntrinsic { intrinsic }, &[iterable], Some(Repr::Tagged));
            let iterator = self.branch_to_next_case(
                &mut slow_paths,
                BranchCondition::TaggedEquals { equal: true },
                &[iterator, empty],
                false,
            );
            self.end_hot_path(&mut slow_paths, &[iterator, next, not_done]);
        }
        let outputs = self.join_hot_paths_with(slow_paths, |_, _| {});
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
    /// when the iteration is done. A string in the next operand is iterated
    /// similarly, stepping by one or two code units. Otherwise, array
    /// iterators whose next method is the builtin one hold the array and the
    /// index, if the realm's array iterators had that method when the
    /// snapshot was taken. Map, Set and String iterators whose next method is
    /// the builtin one of the realm take their step through the runtime
    /// (`Intrinsic::MapIteratorStep` and the like), like the runtime's
    /// `IteratorStep` takes it, without calling the method. The runtime
    /// declines at the end of the iteration, and the slow path finishes it
    /// then. Each case is only built if the instruction stepped iterators of
    /// its kind (see `iterator_kind_seen()`).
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
        let not_done = self.constant(value::FALSE);
        self.branch_to_next_case(
            &mut slow_paths,
            BranchCondition::TaggedEquals { equal: true },
            &[iterator_is_done, done],
            true,
        );
        self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

        if self.iterator_kind_seen(instruction, STRING_ITERATOR) {
            let started = self.start_next_case(&mut slow_paths);
            debug_assert!(started, "iterators that are not done go on to the next case");
            let string = self.branch_to_next_case(&mut slow_paths, BranchCondition::String, &[next], true);
            let index = self.branch_to_slow_path(&mut slow_paths, BranchCondition::NonNegativeInt32, &[iterator], true);
            let index = self.emit(Op::UnboxInt32, &[index], Some(Repr::Int32));
            let address = self.emit(Op::StringAddress, &[string], Some(Repr::Pointer));
            let length = self.int32_string_length(&mut slow_paths, address);
            let in_bounds = BranchCondition::IndexInBounds;
            let (inside, outside) = self.branch_both_ways(in_bounds, &[index, length]);
            self.block = outside;
            self.end_hot_path(&mut slow_paths, &outputs([undefined, iterator, done]));

            self.block = inside;
            let position = self.refine(in_bounds, true, &[index, length]);
            let unit = self.emit(Op::LoadStringCodeUnit, &[address, position], Some(Repr::Int32));
            // A lead surrogate can consume two code units. Let the runtime
            // handle it and deferred strings with the original position.
            let zero = self.int32_constant(0);
            let unit = self.branch_to_slow_path(
                &mut slow_paths,
                BranchCondition::Int32(Comparison::GreaterThanEquals),
                &[unit, zero],
                true,
            );
            let mask = self.int32_constant(0xfc00);
            let kind = self.int32_binary(BinaryOp::BitwiseAnd, unit, mask);
            let lead = self.int32_constant(0xd800);
            self.branch_to_slow_path(
                &mut slow_paths,
                BranchCondition::Int32(Comparison::StrictlyEquals),
                &[kind, lead],
                false,
            );
            let character = self.character_string(&mut slow_paths, unit);
            let one = self.int32_constant(1);
            let position = self.emit(
                Op::Int32WrappingBinary { op: BinaryOp::Add },
                &[position, one],
                Some(Repr::Int32),
            );
            let position = self.emit(Op::BoxInt32, &[position], Some(Repr::Tagged));
            self.end_hot_path(&mut slow_paths, &outputs([character, position, not_done]));
        }

        // NB: Keep the ordinary array case at sites that also iterate typed arrays.
        //     Specialize on one supported typed array kind and leave others to the runtime.
        let bits = self.keyed_feedback_bits(instruction).unwrap_or(0);
        let typed = self
            .typed_array_elements_seen(bits)
            .next()
            .map(ElementsKind::TypedArray);
        let ordinary = (typed.is_none() || bits & MAGICAL_LENGTH != 0).then_some(ElementsKind::Holey);
        for elements in [typed, ordinary].into_iter().flatten() {
            if self.iterator_kind_seen(instruction, FAST_ARRAY_MODE) {
                let started = self.start_next_case(&mut slow_paths);
                debug_assert!(started, "iterators that are not done go on to the next case");
                self.build_array_iterator_step(
                    &mut slow_paths,
                    iterator,
                    Some(next),
                    PropertyKind::Value,
                    elements,
                    &outputs,
                );
            }

            // Iterators whose next method is the builtin one of the realm, each
            // a case that sends other next methods on to the next one. NB: The
            // values that no case takes take the slow path.
            if self.iterator_kind_seen(instruction, ARRAY_ITERATOR)
                && let Some(builtin_next) = self.builtin_next(self.runtime.array_iterator_next)
            {
                let started = self.start_next_case(&mut slow_paths);
                debug_assert!(started, "other iterators go on to the next case");
                self.branch_to_next_case(
                    &mut slow_paths,
                    BranchCondition::TaggedEquals { equal: true },
                    &[next, builtin_next],
                    true,
                );
                let iteration_kind = match bits & (ARRAY_KEYS | ARRAY_ENTRIES) {
                    ARRAY_KEYS => PropertyKind::Key,
                    ARRAY_ENTRIES if self.can_allocate_array(2) => PropertyKind::KeyAndValue,
                    _ => PropertyKind::Value,
                };
                self.build_array_iterator_step(&mut slow_paths, iterator, None, iteration_kind, elements, &outputs);
            }
        }
        let steps = [
            (MAP_ITERATOR, self.runtime.map_iterator_next, Intrinsic::MapIteratorStep),
            (SET_ITERATOR, self.runtime.set_iterator_next, Intrinsic::SetIteratorStep),
            (
                STRING_ITERATOR,
                self.runtime.string_iterator_next,
                Intrinsic::StringIteratorStep,
            ),
        ];
        for (iterator_kind, builtin_next, intrinsic) in steps {
            if !self.iterator_kind_seen(instruction, iterator_kind) {
                continue;
            }
            let Some(builtin_next) = self.builtin_next(builtin_next) else {
                continue;
            };
            let started = self.start_next_case(&mut slow_paths);
            debug_assert!(started, "other values go on to the next case");
            self.branch_to_next_case(
                &mut slow_paths,
                BranchCondition::TaggedEquals { equal: true },
                &[next, builtin_next],
                true,
            );
            // NB: The runtime declines for iterators of other kinds, and at
            //     the end of the iteration, for the slow path to finish it.
            let value = self.emit(Op::CallIntrinsic { intrinsic }, &[iterator], Some(Repr::Tagged));
            let value = self.branch_if_empty(&mut slow_paths, value);
            self.end_hot_path(&mut slow_paths, &outputs([value, iterator, not_done]));
        }
        // NB: Both instructions write a boolean as their last output. Expose that
        //     on the slow path too so representation selection can unbox the phi.
        let outputs = self.join_hot_paths_with(slow_paths, |builder, outputs| {
            let flag = outputs.last_mut().expect("an iterator step writes the done flag");
            let is_done = builder.emit(Op::TaggedEquals { equal: true }, &[*flag, done], Some(Repr::Bool));
            *flag = builder.emit(Op::BoxBool, &[is_done], Some(Repr::Tagged));
        });
        self.write_joined_outputs(outputs)
    }

    /// An array iterator in registers keeps its index in `iterator` and its source in
    /// `indexed_array`. An iterator object holds both and must be updated in place.
    fn build_array_iterator_step<const N: usize>(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        iterator: NodeId,
        indexed_array: Option<NodeId>,
        kind: PropertyKind,
        elements: ElementsKind,
        outputs: &impl Fn([NodeId; 3]) -> [NodeId; N],
    ) {
        let undefined = self.constant(value::UNDEFINED);
        let done = self.constant(value::TRUE);
        let not_done = self.constant(value::FALSE);
        let (array, index, object) = if let Some(array) = indexed_array {
            let index = self.branch_to_next_case(slow_paths, BranchCondition::NonNegativeInt32, &[iterator], true);
            let array = self.branch_to_slow_path(slow_paths, BranchCondition::Object, &[array], true);
            let index = self.emit(Op::UnboxInt32, &[index], Some(Repr::Int32));
            (array, index, None)
        } else {
            let object = self.branch_to_slow_path(slow_paths, BranchCondition::Object, &[iterator], true);
            let object = self.cell_address(object);
            let object = self.branch_to_slow_path(slow_paths, BranchCondition::ArrayIterator(kind), &[object], true);

            // NB: Done iterators no longer have an array.
            let array = self.emit(Op::LoadArrayIteratorArray, &[object], Some(Repr::Tagged));
            let (exhausted, live) = self.branch_both_ways(BranchCondition::Undefined, &[array]);
            self.block = exhausted;
            self.end_hot_path(slow_paths, &outputs([undefined, iterator, done]));

            self.block = live;
            let array = self.refine(BranchCondition::Undefined, false, &[array]);
            let index = self.emit(Op::LoadArrayIteratorIndex, &[object], Some(Repr::Int32));
            (array, index, Some(object))
        };

        // A key iterator over an ordinary array only needs its length,
        // even for an array with dictionary storage.
        let array = if kind == PropertyKind::Key && elements == ElementsKind::Holey {
            array
        } else {
            let address = self.cell_address(array);
            let condition = BranchCondition::ElementsKind(elements.including_shared());
            self.branch_to_next_case(slow_paths, condition, &[array, address], true)
        };
        let array = self.cell_address(array);
        let (storage, length) = if let ElementsKind::TypedArray(_) = elements {
            let (storage, length) = self.element_storage_and_bound(elements, array);
            // NB: The indexable length is zero for views without cached storage
            //     and capped at 2^31. Neither sentinel can tell us that iteration
            //     is done. Leave both to the runtime with the index unchanged.
            let zero = self.int32_constant(0);
            let length = self.branch_to_slow_path(
                slow_paths,
                BranchCondition::Int32(Comparison::GreaterThan),
                &[length, zero],
                true,
            );
            (storage, length)
        } else {
            // NB: Array iterators iterate array-likes up to their `length`,
            //     which only arrays keep as the size of their elements.
            let array = self.branch_to_slow_path(slow_paths, BranchCondition::MagicalLength, &[array], true);
            let length = self.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
            (array, length)
        };
        let (inside, outside) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, length]);

        // NB: The array has no element at the index, so the iterator is done.
        self.block = outside;
        if let Some(object) = object {
            self.emit(Op::FinishArrayIterator, &[object], None);
        }
        self.end_hot_path(slow_paths, &outputs([undefined, iterator, done]));

        self.block = inside;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, length]);
        self.build_array_iteration_element(
            slow_paths,
            kind,
            elements,
            storage,
            index,
            |builder, element, next_index| {
                let next_iterator = if let Some(object) = object {
                    builder.emit(Op::StoreArrayIteratorIndex, &[object, next_index], None);
                    iterator
                } else {
                    builder.emit(Op::BoxInt32, &[next_index], Some(Repr::Tagged))
                };
                outputs([element, next_iterator, not_done])
            },
        );
    }

    /// Whether `instruction` (a `GetIterator`, or an `IteratorStep` or
    /// `IteratorNextUnpack`) got or stepped iterators of `kind`, a bit of
    /// `ITERATOR_KINDS_MASK`, as the keyed feedback that a `GetIterator`
    /// shares with the instructions that step the iterators it got tells.
    /// With no feedback, build both fast array mode and array iterators.
    /// Iterators of kinds the instruction did not see take the slow path,
    /// which only costs time.
    fn iterator_kind_seen(&self, instruction: &Instruction, kind: u32) -> bool {
        let kinds = self.keyed_feedback_bits(instruction).unwrap_or(0) & ITERATOR_KINDS_MASK;
        if kinds == 0 {
            return matches!(kind, ARRAY_ITERATOR | FAST_ARRAY_MODE);
        }
        kinds & kind != 0
    }

    /// Builds the step to an in-bounds `index` in the given `storage`.
    /// `outputs` takes the element and the next index.
    fn build_array_iteration_element<const N: usize>(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        iteration_kind: PropertyKind,
        elements: ElementsKind,
        storage: NodeId,
        index: NodeId,
        outputs: impl Fn(&mut Self, NodeId, NodeId) -> [NodeId; N],
    ) {
        let box_index = |builder: &mut Self, index| {
            // Array indices are unsigned. Leave keys that cannot be boxed as an int32 to the runtime.
            let index = builder.emit_checked(Op::CheckNonNegativeInt32, &[index], Some(Repr::Int32));
            builder.emit(Op::BoxInt32, &[index], Some(Repr::Tagged))
        };
        let finish_step = |builder: &mut Self, slow_paths: &mut SlowPaths<'a>, element, index| {
            let one = builder.int32_constant(1);
            let next_index =
                builder.emit_checked(Op::Int32Binary { op: BinaryOp::Add }, &[index, one], Some(Repr::Int32));
            let value = if iteration_kind == PropertyKind::KeyAndValue {
                let key = box_index(builder, index);
                builder.allocate_array(&[key, element])
            } else {
                element
            };
            let outputs = outputs(builder, value, next_index);
            builder.end_hot_path(slow_paths, &outputs);
        };
        if iteration_kind == PropertyKind::Key {
            let key = box_index(self, index);
            finish_step(self, slow_paths, key, index);
            return;
        }

        if let ElementsKind::TypedArray(_) = elements {
            let element = self.load_element(elements, storage, index);
            let element = self.tagged(element);
            finish_step(self, slow_paths, element, index);
            return;
        }

        // NB: For ordinary arrays, storage is the array itself. Holey
        //     elements below the length may be past the capacity.
        let in_bounds = BranchCondition::IndexInBounds;
        let capacity = self.emit(Op::LoadElementsCapacity, &[storage], Some(Repr::Int32));
        let (room, no_room) = self.branch_with_cold_side(in_bounds, &[index, capacity], true);
        self.block = room;
        let stored_index = self.refine(in_bounds, true, &[index, capacity]);
        let element = self.load_element(elements, storage, stored_index);
        let empty = self.constant(value::EMPTY);
        let is_empty = BranchCondition::TaggedEquals { equal: true };
        let (found, hole) = self.branch_with_cold_side(is_empty, &[element, empty], false);

        self.block = found;
        let element = self.refine(is_empty, false, &[element, empty]);
        finish_step(self, slow_paths, element, stored_index);

        self.join_blocks(&[no_room, hole]);
        self.graph.blocks[self.block.index()].is_cold = true;
        self.branch_if_elements_may_be_inherited(slow_paths, storage);
        self.graph.blocks[self.block.index()].is_cold = true;
        let undefined = self.constant(value::UNDEFINED);
        finish_step(self, slow_paths, undefined, index);
    }
}
