/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Keyed accesses that speculation does not cover, built as IR for the
//! cases the interpreter's keyed feedback saw.
//!
//! A `GetByValue` with an int32 key branches on the elements kind of its
//! object, one kind its feedback saw after the other, and loads the element:
//! bounds checks against the element counts, the load, and for holey
//! elements a check for a hole, each a node of its own. Sites that saw
//! holes or indices past the end read undefined there, where the prototype
//! chain has no indexed properties. Strings give the
//! strings of their Latin-1 characters. Other keys probe the property lookup
//! caches. Everything else takes the instruction's slow path, and all paths
//! join after the instruction. `PutByValue` is built the same way, and
//! fills holes of arrays where that runs no code.

use super::Flow;
use super::GenericInfo;
use super::GraphBuilder;
use super::checks::SlowPaths;
use super::intrinsics::{StringCharacter, StringIndex};
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::bytecode::PUT_KIND_NORMAL;
use crate::bytecode::SlotKind;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::PropertyTest;
use crate::ir::TypedArrayElement;
use crate::ir::value;
use crate::snapshot::ArgumentShapeSnapshot;
use crate::snapshot::Intrinsic;
use crate::snapshot::keyed_feedback_bits::DIRECT_INDEXED_GETTER;
use crate::snapshot::keyed_feedback_bits::HOLEY;
use crate::snapshot::keyed_feedback_bits::INT32_INDEX;
use crate::snapshot::keyed_feedback_bits::KEY_KINDS_MASK;
use crate::snapshot::keyed_feedback_bits::OTHER_ELEMENTS;
use crate::snapshot::keyed_feedback_bits::OTHER_KEY;
use crate::snapshot::keyed_feedback_bits::OUT_OF_BOUNDS;
use crate::snapshot::keyed_feedback_bits::PACKED;
use crate::snapshot::keyed_feedback_bits::STRING_KEY;
use crate::snapshot::keyed_feedback_bits::SYMBOL_KEY;
use crate::snapshot::keyed_feedback_bits::TYPED_ARRAY_MASK;
use ak::ZoneVec;

/// What a site is built for without keyed feedback: every key and every
/// elements kind, like the interpreter handles them inline.
const UNKNOWN_KEYED_FEEDBACK: u32 =
    INT32_INDEX | PACKED | HOLEY | STRING_KEY | SYMBOL_KEY | OTHER_KEY | TYPED_ARRAY_MASK;

/// Where a keyed access continues for each kind of key: the block for
/// int32 keys, with the index, and the block for other keys, with the key.
#[derive(Default)]
struct KeyPaths {
    indexed: Option<(BlockId, NodeId)>,
    named: Option<(BlockId, NodeId)>,
}

/// A short string has at most seven ASCII bytes, so every canonical
/// decimal index in one fits in a nonnegative int32.
fn short_array_index(word: u64) -> Option<i32> {
    let raw = word as usize;
    if !ak::has_short_ascii_storage(raw) {
        return None;
    }
    let first = ak::first_byte_of_short_ascii_storage(raw);
    let length = (raw & ak::SHORT_STRING_LENGTH_MASK) >> ak::SHORT_STRING_LENGTH_SHIFT;
    if !first.is_ascii_digit() || (first == b'0' && length != 1) {
        return None;
    }
    let start = usize::from(cfg!(target_endian = "little"));
    core::str::from_utf8(&raw.to_ne_bytes()[start..start + length])
        .ok()?
        .parse()
        .ok()
}

impl<'a> GraphBuilder<'a, '_> {
    /// What the keyed feedback of `instruction` saw, or everything if it saw
    /// nothing.
    fn keyed_access_bits(&self, instruction: &Instruction) -> u32 {
        match self.keyed_feedback_bits(instruction) {
            Some(bits) if bits != 0 => bits,
            _ => UNKNOWN_KEYED_FEEDBACK,
        }
    }

    /// The elements kinds keyed feedback `bits` saw for int32 keys.
    fn elements_kinds_seen(&self, bits: u32) -> ZoneVec<'a, ElementsKind> {
        let mut kinds = ZoneVec::new_in(self.work);
        if bits & INT32_INDEX != 0 && bits & PACKED != 0 {
            kinds.push(ElementsKind::Packed);
        }
        if bits & INT32_INDEX != 0 && bits & HOLEY != 0 {
            kinds.push(ElementsKind::Holey);
        }
        kinds.extend(self.typed_array_elements_seen(bits).map(ElementsKind::TypedArray));
        kinds
    }

    /// Splits the paths of a keyed access by its key: int32 keys (if
    /// `indexed`) continue with their index, and other keys (if `named`)
    /// with the key, each in a block of its own if a key may be either. Keys
    /// of kinds the feedback never saw take a slow path. Returns `None`,
    /// having built nothing, if keys like `key` take no path.
    fn split_key(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        key: NodeId,
        indexed: bool,
        named: bool,
    ) -> Option<KeyPaths> {
        if !indexed && !named {
            return None;
        }
        let mut paths = KeyPaths::default();
        if let Some(index) = self.int32_value_of(key) {
            paths.indexed = Some((self.block, index));
            return indexed.then_some(paths);
        }
        let key = self.tagged(key);
        if let Some(index) = self.graph.constant_value(key).and_then(value::as_int32) {
            paths.indexed = Some((self.block, self.int32_constant(index)));
            return indexed.then_some(paths);
        }
        if self.graph.constant_value(key).is_some() {
            paths.named = Some((self.block, key));
            return named.then_some(paths);
        }
        let integer = if !named {
            self.branch_to_slow_path(slow_paths, BranchCondition::Int32Value, &[key], true)
        } else if indexed {
            let (integer, other) = self.branch_both_ways(BranchCondition::Int32Value, &[key]);
            paths.named = Some((other, key));
            self.block = integer;
            self.refine(BranchCondition::Int32Value, true, &[key])
        } else {
            // NB: The cache lookup misses for int32 keys.
            paths.named = Some((self.block, key));
            return Some(paths);
        };
        let index = self.emit(Op::UnboxInt32, &[integer], Some(Repr::Int32));
        paths.indexed = Some((self.block, index));
        Some(paths)
    }

    /// The storage of the elements of `kind` of the object at `address` (see
    /// `element_storage_and_bound()`), and `index`, refined to be in their
    /// bounds, taking a slow path where it is not.
    pub(super) fn element_index_in_bounds(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        kind: ElementsKind,
        address: NodeId,
        index: NodeId,
    ) -> (NodeId, NodeId) {
        let (storage, bound) = self.element_storage_and_bound(kind, address);
        let index = self.branch_to_slow_path(slow_paths, BranchCondition::IndexInBounds, &[index, bound], true);
        (storage, index)
    }

    /// `index`, refined to be in the allocated dense elements of `object`
    /// (at `address`), taking a slow path where it is not,
    /// except for the index of the next element: there, `value` becomes the
    /// next element like `Array.prototype.push` would append it, growing
    /// the elements where they have no room for it, and the access is done.
    pub(super) fn element_index_or_append(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        object: NodeId,
        address: NodeId,
        index: NodeId,
        value: NodeId,
    ) -> NodeId {
        let length = self.emit(Op::LoadElementsLength, &[address], Some(Repr::Int32));
        let (inside, outside) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, length]);
        self.block = outside;
        let next = BranchCondition::Int32(Comparison::StrictlyEquals);
        let next_index = self.branch_to_slow_path(slow_paths, next, &[index, length], true);
        self.assume_arrays_inherit_no_elements();
        let array = self.emit_checked(Op::CheckAppendableArray, &[object, address], None);
        let array_address = self.cell_address(array);
        let capacity = self.emit(Op::LoadElementsCapacity, &[array_address], Some(Repr::Int32));
        // NB: Lengths above i32::MAX are negative as int32 values, which an
        //     unsigned comparison keeps from passing as room for an element.
        //     Appends without room grow the elements through the runtime,
        //     which runs no code either, but at such lengths, whose keys are
        //     no indices, which the slow path stores.
        let room = BranchCondition::IndexInBounds;
        let (hot, cold) = self.branch_with_cold_side(room, &[next_index, capacity], true);
        self.block = cold;
        let zero = self.int32_constant(0);
        let nonnegative = BranchCondition::Int32(Comparison::GreaterThanEquals);
        self.branch_to_slow_path(slow_paths, nonnegative, &[next_index, zero], true);
        self.graph.blocks[self.block.index()].is_cold = true;
        self.emit(Op::CallArrayPush, &[array, value], Some(Repr::Tagged));
        self.end_hot_path(slow_paths, &[]);
        self.block = hot;
        let next_index = self.refine(room, true, &[next_index, capacity]);
        self.emit(
            Op::AppendElement,
            &[array_address, next_index, value],
            Some(Repr::Int32),
        );
        self.end_hot_path(slow_paths, &[]);

        self.block = inside;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, length]);
        let capacity = self.emit(Op::LoadElementsCapacity, &[address], Some(Repr::Int32));
        self.branch_to_slow_path(slow_paths, BranchCondition::IndexInBounds, &[index, capacity], true)
    }

    /// A missing element reads as undefined if its index is non-negative and the prototype chain
    /// has no indexed properties. An in-bounds hole already passed the index check.
    fn read_missing_element(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        address: NodeId,
        unchecked_index: Option<NodeId>,
    ) {
        if let Some(index) = unchecked_index {
            let zero = self.int32_constant(0);
            self.branch_to_slow_path(
                slow_paths,
                BranchCondition::Int32(Comparison::GreaterThanEquals),
                &[index, zero],
                true,
            );
        }
        self.branch_if_elements_may_be_inherited(slow_paths, address);
        let undefined = self.constant(value::UNDEFINED);
        self.end_hot_path(slow_paths, &[undefined]);
    }

    /// A keyed lookup followed by a call of the builtin string iterator
    /// can use the watched method. Both the receiver and the symbol are
    /// still dynamic, so guard them before the property access.
    fn try_build_string_iterator_method(
        &mut self,
        dst: Operand,
        base: Operand,
        key: Operand,
    ) -> Result<bool, CompileFailure> {
        let Some(iteration) = self.runtime.string_iteration else {
            return Ok(false);
        };
        let Some(Instruction::Call {
            call_feedback,
            callee,
            this_value,
            ..
        }) = self.following_instruction(1)
        else {
            return Ok(false);
        };
        if callee != dst
            || this_value != base
            || self.calling_realm() != self.runtime.realm
            || self
                .call_feedback(call_feedback)
                .and_then(|site| site.monomorphic_intrinsic())
                != Some((iteration.method, Intrinsic::GetStringIterator))
            || !self.may_speculate(ExitKind::BadType)
            || !self.may_speculate(ExitKind::UnexpectedValue)
        {
            return Ok(false);
        }
        let receiver = self.read(base)?;
        let key = self.read(key)?;
        self.emit_checked(Op::CheckString, &[receiver], None);
        self.embed_value(iteration.symbol);
        self.emit_checked(
            Op::CheckValue {
                expected: iteration.symbol,
                kind: ExitKind::UnexpectedValue,
            },
            &[key],
            None,
        );
        self.embed(iteration.method);
        self.assume_watchpoint_set_valid(iteration.watchpoint);
        let function = self.constant(self.boxed_object(iteration.method));
        self.write(dst, function)?;
        Ok(true)
    }

    /// Builds `GetByValue` (`Handling::Expanded`) for the keys and elements
    /// its feedback saw.
    pub(super) fn build_get_by_value(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
    ) -> Result<Flow, CompileFailure> {
        let Instruction::GetByValue {
            dst,
            base,
            property,
            cache,
            ..
        } = *instruction
        else {
            unreachable!("only GetByValue is built here");
        };
        let bits = self.keyed_access_bits(instruction);
        if bits & KEY_KINDS_MASK == SYMBOL_KEY && self.try_build_string_iterator_method(dst, base, property)? {
            return Ok(Flow::Continue);
        }
        let kinds = self.elements_kinds_seen(bits);
        let host_objects = bits & DIRECT_INDEXED_GETTER != 0;
        let strings = bits & OTHER_KEY != 0 && self.runtime.layout.single_latin1_character_strings != 0;
        let indexed = !kinds.is_empty() || strings || host_objects;
        let named = bits & (STRING_KEY | SYMBOL_KEY) != 0;
        // NB: Holes and indices past the end read undefined where the
        //     prototype is null or the chain is the realm's default one
        //     without indexed properties, and so do indices past the end of host objects
        //     whose prototype's prototype is the realm's %Object.prototype%.
        //     Sites that saw any are built to read them.
        let reads_missing_elements = bits & OUT_OF_BOUNDS != 0;
        if reads_missing_elements && host_objects {
            self.embed(self.runtime.object_prototype);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        // NB: Indexed reads of ordinary packed and holey elements handle missing elements above
        //     a plain prototype chain. Exit on an unexpected key, receiver or prototype chain so
        //     that a possible getter on that path does not invalidate loads around every read.
        if reads_missing_elements
            && bits & KEY_KINDS_MASK == INT32_INDEX
            && bits & OTHER_ELEMENTS == 0
            && bits & (PACKED | HOLEY) != 0
            && bits & TYPED_ARRAY_MASK == 0
        {
            self.exit_instead_of_slow_path(&mut slow_paths);
        }
        let object = self.read(base)?;
        let key = self.read(property)?;
        if strings
            && !named
            && !host_objects
            && kinds.is_empty()
            && let Some(number) = self.following_code_unit_read(dst)?
        {
            self.exit_instead_of_slow_path(&mut slow_paths);
            let index = self.int32_or_slow_path(&mut slow_paths, key);
            let string = self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[object], true);
            let unit = self.read_string_character(
                &mut slow_paths,
                string,
                StringIndex::Absolute(index),
                Some(StringCharacter::CodeUnit),
            );
            return self.finish(slow_paths, unit, number);
        }
        let Some(paths) = self.split_key(&mut slow_paths, key, indexed, named) else {
            return self.build_generic(instruction, info);
        };

        if let Some((block, index)) = paths.indexed {
            self.block = block;
            let conditions = ZoneVec::from_iter_in(
                kinds
                    .iter()
                    .map(|&kind| BranchCondition::ElementsKind(self.load_kind(instruction, kind))),
                self.work,
            );
            self.branch_on_cases(
                &mut slow_paths,
                object,
                &conditions,
                strings || host_objects,
                |builder, slow_paths, case, object| {
                    let kind = kinds[case];
                    let address = builder.cell_address(object);
                    if !reads_missing_elements || matches!(kind, ElementsKind::TypedArray(_)) {
                        let (storage, index) = builder.element_index_in_bounds(slow_paths, kind, address, index);
                        let element = builder.load_element(kind, storage, index);
                        let mut element = builder.tagged(element);
                        if kind == ElementsKind::Holey {
                            element = builder.branch_if_empty(slow_paths, element);
                        }
                        builder.end_hot_path(slow_paths, &[element]);
                        return;
                    }
                    let (element, unchecked_index) =
                        if conditions[case] == BranchCondition::ElementsKind(ElementsKind::Holey) {
                            // Only unshared storage is empty all the way from the length to the capacity.
                            let element = builder.emit(Op::LoadElementOrEmpty, &[address, index], Some(Repr::Tagged));
                            (element, Some(index))
                        } else {
                            let (storage, bound) = builder.element_storage_and_bound(kind, address);
                            let in_bounds = BranchCondition::IndexInBounds;
                            let (inside, outside) = builder.branch_both_ways(in_bounds, &[index, bound]);
                            builder.block = outside;
                            builder.read_missing_element(slow_paths, address, Some(index));
                            builder.block = inside;
                            let index = builder.refine(in_bounds, true, &[index, bound]);
                            let element = builder.load_element(kind, storage, index);
                            (builder.tagged(element), None)
                        };
                    if kind == ElementsKind::Holey {
                        let empty = builder.constant(value::EMPTY);
                        let (hole, present) =
                            builder.branch_both_ways(BranchCondition::TaggedEquals { equal: true }, &[element, empty]);
                        builder.block = hole;
                        builder.read_missing_element(slow_paths, address, unchecked_index);
                        builder.block = present;
                        let element =
                            builder.refine(BranchCondition::TaggedEquals { equal: true }, false, &[element, empty]);
                        builder.end_hot_path(slow_paths, &[element]);
                    } else {
                        builder.end_hot_path(slow_paths, &[element]);
                    }
                },
            );
            let mut string_path = None;
            if host_objects {
                if strings {
                    let (host, other) = self.branch_both_ways(BranchCondition::Object, &[object]);
                    self.block = host;
                    string_path = Some(other);
                }
                let probe = Op::ProbeDirectIndexedGetter {
                    reads_past_end: reads_missing_elements,
                };
                let element = self.emit(probe, &[object, index], Some(Repr::Tagged));
                let element = self.branch_if_empty(&mut slow_paths, element);
                self.end_hot_path(&mut slow_paths, &[element]);
            }
            if strings {
                if let Some(block) = string_path {
                    self.block = block;
                }
                // NB: The feedback counts the characters of strings as other keys.
                let string = self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[object], true);
                let character = self.read_string_character(&mut slow_paths, string, StringIndex::Absolute(index), None);
                self.end_hot_path(&mut slow_paths, &[character]);
            }
        }
        if let Some((block, key)) = paths.named {
            self.block = block;
            // NB: The probe looks up the properties of numbers and booleans in
            //     their prototypes, whose addresses it embeds.
            let snapshot = &self.function.executable;
            for prototype in [snapshot.number_prototype, snapshot.boolean_prototype]
                .into_iter()
                .flatten()
            {
                self.embed(prototype);
            }
            let executable = self.function.index;
            let calls = Some((dst, base));
            let getters = self.native_getters_of_cache(cache, calls);
            let value = self.emit(
                Op::ProbeKeyedCache {
                    executable,
                    cache,
                    native_getters: getters.listed,
                },
                &[object, key],
                Some(Repr::Tagged),
            );
            let value = self.branch_if_empty(&mut slow_paths, value);
            self.call_native_getters(&mut slow_paths, object, value, calls, &getters);
            self.end_hot_path(&mut slow_paths, &[value]);
        }
        let result = self.join_hot_paths(slow_paths);
        self.write(dst, result.expect("GetByValue has a value"))?;
        Ok(Flow::Continue)
    }

    /// Builds `PutByValue` (`Handling::Expanded`) for the keys and elements
    /// its feedback saw. Puts other than plain assignments run generically.
    pub(super) fn build_put_by_value(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
    ) -> Result<Flow, CompileFailure> {
        let Instruction::PutByValue {
            base,
            property,
            src,
            kind: PUT_KIND_NORMAL,
            cache,
            ..
        } = *instruction
        else {
            return self.build_generic(instruction, info);
        };
        let bits = self.keyed_access_bits(instruction);
        let mut kinds = self.elements_kinds_seen(bits);
        // Keep private storage first. When a store needs to copy the
        // buffer, the runtime can do the copy and store in one call.
        if bits & crate::snapshot::keyed_feedback_bits::SHARED_ELEMENTS != 0 {
            kinds.push(ElementsKind::PackedOrShared);
        }
        // NB: A new element may run a setter where arrays inherit elements.
        let may_add_elements = self.arrays_inherit_no_elements();
        if !may_add_elements {
            kinds.retain(|kind| *kind != ElementsKind::Holey);
        }
        let named = bits & (STRING_KEY | SYMBOL_KEY) != 0;
        let mut slow_paths = self.start_slow_paths(None)?;
        // NB: Stores of int32 indices into packed or holey elements fill holes and append inline, so their slow path
        //     only stores out of bounds otherwise, which is rare, as are stores out of the bounds of typed arrays
        //     where the feedback saw none. Exiting there instead keeps loops that store elements free of code that
        //     may change what they read. The exits are out of bounds ones, so that taking one keeps inline appends,
        //     which go once their check of the array exits with `ExitKind::SlowPath`. Where that happened, appends
        //     take the slow path, which they would otherwise exit at too.
        let appends = may_add_elements && self.may_speculate(ExitKind::SlowPath);
        let out_of_bounds_typed_arrays =
            self.typed_array_elements_seen(bits).next().is_some() && bits & OUT_OF_BOUNDS != 0;
        if appends
            && bits & KEY_KINDS_MASK == INT32_INDEX
            && bits & OTHER_ELEMENTS == 0
            && !kinds.is_empty()
            && !out_of_bounds_typed_arrays
        {
            self.exit_with_instead_of_slow_path(&mut slow_paths, ExitKind::OutOfBounds);
        }
        let object = self.read(base)?;
        let key = self.read(property)?;
        let value = self.read(src)?;
        let Some(paths) = self.split_key(&mut slow_paths, key, !kinds.is_empty(), named) else {
            return self.build_generic(instruction, info);
        };

        if let Some((block, index)) = paths.indexed {
            self.block = block;
            let conditions = ZoneVec::from_iter_in(kinds.iter().copied().map(BranchCondition::ElementsKind), self.work);
            self.branch_on_cases(
                &mut slow_paths,
                object,
                &conditions,
                false,
                |builder, slow_paths, case, object| {
                    let kind = kinds[case];
                    let stored = builder.stored_element(slow_paths, kind, value);
                    let address = builder.cell_address(object);
                    if kind == ElementsKind::PackedOrShared {
                        let (_, index) = builder.element_index_in_bounds(slow_paths, kind, address, index);
                        builder.emit(Op::CallStoreIndexedElement, &[address, index, stored], None);
                        builder.end_hot_path(slow_paths, &[]);
                        return;
                    }
                    if kind == ElementsKind::Holey {
                        builder.store_holey_element(slow_paths, address, index, stored);
                        return;
                    }
                    let (storage, index) = if kind == ElementsKind::Packed && appends {
                        let index = builder.element_index_or_append(slow_paths, object, address, index, stored);
                        (address, index)
                    } else {
                        builder.element_index_in_bounds(slow_paths, kind, address, index)
                    };
                    builder.store_element(kind, storage, index, stored);
                    builder.end_hot_path(slow_paths, &[]);
                },
            );
        }
        if let Some((block, key)) = paths.named {
            self.block = block;
            let executable = self.function.index;
            self.reserve_for_keyed_store(object, cache);
            let stored = self.emit(
                Op::ProbeKeyedStore { executable, cache },
                &[object, key, value],
                Some(Repr::Bool),
            );
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Bool, &[stored], true);
            self.end_hot_path(&mut slow_paths, &[]);
        }
        self.join_hot_paths(slow_paths);
        Ok(Flow::Continue)
    }

    /// Stores `value` at `index` of the holey elements of the object at
    /// `address`, taking a slow path unless the index is below their length.
    /// A hole takes a new element, and elements without room for it grow,
    /// which runs no code where the object is an array with a plain prototype
    /// chain (see `BranchCondition::HoleFillableArray`); other holes take a
    /// slow path.
    fn store_holey_element(&mut self, slow_paths: &mut SlowPaths<'a>, address: NodeId, index: NodeId, value: NodeId) {
        let kind = ElementsKind::Holey;
        let in_bounds = BranchCondition::IndexInBounds;
        let length = self.emit(Op::LoadElementsLength, &[address], Some(Repr::Int32));
        let index = self.branch_to_slow_path(slow_paths, in_bounds, &[index, length], true);
        // NB: Elements made with a length, like `new Array(length)`, have no room yet, and grow as they get filled.
        let capacity = self.emit(Op::LoadElementsCapacity, &[address], Some(Repr::Int32));
        let (room, no_room) = self.branch_with_cold_side(in_bounds, &[index, capacity], true);
        self.block = no_room;
        // NB: Lengths above i32::MAX let negative int32 keys, which are no indices, pass as below the length.
        let zero = self.int32_constant(0);
        let nonnegative = BranchCondition::Int32(Comparison::GreaterThanEquals);
        let element_index = self.branch_to_slow_path(slow_paths, nonnegative, &[index, zero], true);
        self.graph.blocks[self.block.index()].is_cold = true;
        self.assume_arrays_inherit_no_elements();
        let array = self.branch_to_slow_path(slow_paths, BranchCondition::HoleFillableArray, &[address], true);
        self.graph.blocks[self.block.index()].is_cold = true;
        self.emit(Op::CallStoreIndexedElement, &[array, element_index, value], None);
        self.end_hot_path(slow_paths, &[]);

        self.block = room;
        let index = self.refine(in_bounds, true, &[index, capacity]);
        let old = self.emit(Op::LoadElementAt { kind }, &[address, index], Some(Repr::Tagged));
        let empty = self.constant(value::EMPTY);
        let (hole, element) = self.branch_both_ways(BranchCondition::TaggedEquals { equal: true }, &[old, empty]);

        self.block = hole;
        self.assume_arrays_inherit_no_elements();
        let array = self.branch_to_slow_path(slow_paths, BranchCondition::HoleFillableArray, &[address], true);
        // NB: A store to the last index may make the elements packed, which
        //     the runtime does. The index is below the length, so the length
        //     is not 0.
        let one = self.int32_constant(1);
        let last = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Sub },
            &[length, one],
            Some(Repr::Int32),
        );
        let (before_last, at_last) = self.branch_with_cold_side(in_bounds, &[index, last], true);
        self.block = at_last;
        self.emit(Op::CallStoreIndexedElement, &[array, index, value], None);
        self.end_hot_path(slow_paths, &[]);
        self.block = before_last;
        let index_before_last = self.refine(in_bounds, true, &[index, last]);
        self.store_element(kind, address, index_before_last, value);
        self.end_hot_path(slow_paths, &[]);

        self.block = element;
        self.store_element(kind, address, index, value);
        self.end_hot_path(slow_paths, &[]);
    }

    /// `value` as elements of `kind` store it, taking a slow path for
    /// values of typed arrays that are no numbers.
    fn stored_element(&mut self, slow_paths: &mut SlowPaths<'a>, kind: ElementsKind, value: NodeId) -> NodeId {
        let int32 = self.int32_value_of(value);
        match (kind.stored_repr(), int32) {
            (Repr::Int32, Some(int32)) => int32,
            (Repr::Float64, Some(int32)) => self.int32_to_float64(int32),
            (Repr::Int32, None) => {
                let number = self.float64_of_number(slow_paths, value);
                let conversion = if kind == ElementsKind::TypedArray(TypedArrayElement::Uint8Clamped) {
                    Op::Float64ToUint8Clamped
                } else {
                    Op::Float64ToInt32
                };
                self.emit(conversion, &[number], Some(Repr::Int32))
            }
            (Repr::Float64, None) => self.float64_of_number(slow_paths, value),
            _ => self.tagged(value),
        }
    }

    /// A shape can answer a named own property test. Otherwise probe
    /// the cache, exiting where the probe cannot tell.
    pub(super) fn build_property_test(
        &mut self,
        call_feedback: u16,
        dst: Operand,
        object: Operand,
        key: Operand,
        test: PropertyTest,
    ) -> Result<Option<Flow>, CompileFailure> {
        if test != PropertyTest::Any
            && self.may_speculate(ExitKind::BadShape)
            && self.may_speculate(ExitKind::NotObject)
            && let Some(feedback) = self.call_feedback(call_feedback)
            && let Some(ArgumentShapeSnapshot::OwnProperty {
                shape,
                key: name,
                enumerable,
            }) = self.snapshot.optional(feedback.argument_shape)
        {
            let key = self.read(key)?;
            if self.graph.constant_value(key) == Some(name) {
                let argument = self.read(object)?;
                let object = self.check_object_with_shape(argument, shape);
                let answer = if let Some(enumerable) = enumerable {
                    test == PropertyTest::Own || enumerable
                } else {
                    // A miss must also rule out keys not in the shape.
                    self.check_plain_named_object(object)?;
                    false
                };
                let result = self.constant(if answer { value::TRUE } else { value::FALSE });
                self.write(dst, result)?;
                return Ok(Some(Flow::Continue));
            }
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        let has = self.probe_has_property(test, object, key)?;
        let has = self.branch_if_empty(&mut slow_paths, has);
        let result = self.join_slow_paths(slow_paths, Some(has));
        self.write(dst, result.expect("calls have a value"))?;
        Ok(Some(Flow::Continue))
    }

    /// Builds `Object.hasOwn(object, key)` and `Reflect.has(object, key)`
    /// calls, if the site saw only that builtin, as a probe of whether the
    /// object has the property (as its own, for `Object.hasOwn`). Where the
    /// probe cannot tell, like for values that are no objects, keys that
    /// are no strings, symbols or array indices and objects whose lookups
    /// run code, the code exits, and once it did, takes the call's slow
    /// path there.
    /// Returns `None`, having built nothing, if the `Call` is no such call.
    pub(super) fn try_build_has_property_call(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments: &[object, key, ..],
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some((target, intrinsic @ (Intrinsic::ObjectHasOwn | Intrinsic::ReflectHas))) = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        // NB: The probe runs no code, and neither builtin depends on its realm for objects and keys it can tell.
        if !self.may_speculate(ExitKind::BadCallTarget)
            || self.holds_virtual_arguments(object)
            || self.holds_virtual_arguments(key)
        {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        let test = if intrinsic == Intrinsic::ObjectHasOwn {
            PropertyTest::Own
        } else {
            PropertyTest::Any
        };
        self.build_property_test(call_feedback, dst, object, key, test)
    }

    /// Builds `dst = lhs in rhs` as a probe of whether the object has the
    /// property, and the instruction's slow path where the probe cannot
    /// tell. Returns `None`, having built nothing, for virtual arguments
    /// objects.
    pub(super) fn try_build_in(
        &mut self,
        dst: Operand,
        lhs: Operand,
        rhs: Operand,
    ) -> Result<Option<Flow>, CompileFailure> {
        if self.holds_virtual_arguments(lhs) || self.holds_virtual_arguments(rhs) {
            return Ok(None);
        }
        if self.try_build_element_presence(dst, lhs, rhs)? {
            return Ok(Some(Flow::Continue));
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let has = self.probe_has_property(PropertyTest::Any, rhs, lhs)?;
        let has = self.branch_if_empty(&mut slow_paths, has);
        let result = self.join_slow_paths(slow_paths, Some(has));
        self.write(dst, result.expect("In has a value"))?;
        Ok(Some(Flow::Continue))
    }

    /// Whether `object` has the property `key` names under `test`, or
    /// the empty value where `ProbeHasProperty` cannot tell.
    fn probe_has_property(
        &mut self,
        test: PropertyTest,
        object: Operand,
        key: Operand,
    ) -> Result<NodeId, CompileFailure> {
        let short_name = match self.function.layout.slot_kind(key) {
            SlotKind::Constant(index) => self.snapshot[self.function.executable.short_string_constants]
                .get(index as usize)
                .copied()
                .unwrap_or(0),
            _ => 0,
        };
        let object = self.read(object)?;
        let (key, short_name) = match short_array_index(short_name) {
            Some(index) => (self.constant(value::int32(index)), 0),
            None => (self.read(key)?, short_name),
        };
        if test == PropertyTest::Any {
            self.embed(self.runtime.array_prototype);
            self.embed(self.runtime.object_prototype);
        }
        Ok(self.emit(
            Op::ProbeHasProperty { test, short_name },
            &[object, key],
            Some(Repr::Tagged),
        ))
    }
}
