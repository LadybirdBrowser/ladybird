/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Named property accesses that speculation does not cover, built as IR on
//! the probes of the interpreter's property lookup caches: `GetById` and
//! `PutById` probe the cache of the instruction, `GetLength` branches on
//! arrays, other objects (through the cache) and strings, and
//! `IteratorClose` probes the cache for the return method of the iterator.
//! The getters of accessors are read or called where they are raw native
//! functions the cache saw. Other accessors take the instruction's slow path.

use super::Flow;
use super::GraphBuilder;
use super::checks::SlowPaths;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::bytecode::PUT_KIND_NORMAL;
use crate::code::Dependency;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::AccessorPart;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::FrameField;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;
use crate::snapshot::NativeCallTarget;
use crate::snapshot::PropertyCacheKind;
use ak::ZoneVec;

/// The raw native getters a probe of a property lookup cache dispatches (see
/// `GraphBuilder::native_getters_of_cache()`).
pub(super) struct NativeGetters<'a, 'z> {
    /// Every getter the probe dispatches, for its op.
    pub(super) listed: &'z [(CellId, Option<&'static DirectGetter>)],
    /// The getters without a direct field, which the graph calls.
    called: &'a [NativeCallTarget],
    inlined_frame_bytes: Option<u32>,
}

impl<'a, 'z> GraphBuilder<'a, 'z> {
    /// Builds `GetById` (`Handling::Expanded`): the property the cache has
    /// for the value (see `Op::ProbePropertyCache`).
    pub(super) fn build_get_by_id(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let Instruction::GetById {
            dst,
            base,
            property,
            cache,
            ..
        } = *instruction
        else {
            unreachable!("only GetById is built here");
        };
        let value = self.read(base)?;
        // OPTIMIZATION: The gets of several properties of one object share a check that it is one, and their probes
        //               then need no code for other values.
        let sees_only_objects = self.snapshot[self.function.executable.property_caches]
            .get(cache as usize)
            .is_some_and(|cache| cache.kind == PropertyCacheKind::Megamorphic && !cache.megamorphic_for_primitives);
        let value = if sees_only_objects && self.may_speculate(ExitKind::NotObject) {
            self.check_object(value)
        } else {
            value
        };
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let property = self.probe_property_cache(&mut slow_paths, value, cache, property.0, Some((dst, base)));
        let result = self.join_slow_paths(slow_paths, Some(property));
        self.write(dst, result.expect("GetById has a value"))?;
        Ok(Flow::Continue)
    }

    /// Builds `PutById` (`Handling::Expanded`): stores and additions the
    /// cache has for objects.
    pub(super) fn build_put_by_id(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let Instruction::PutById {
            base,
            property,
            src,
            kind,
            cache,
        } = *instruction
        else {
            unreachable!("only PutById is built here");
        };
        let mut slow_paths = self.start_slow_paths(None)?;
        let object = self.read(base)?;
        let value = self.read(src)?;
        let executable = self.function.index;
        let property = if kind == PUT_KIND_NORMAL { property.0 } else { u32::MAX };
        let stored = self.emit(
            Op::ProbePropertyStore {
                executable,
                cache,
                property,
            },
            &[object, value],
            Some(Repr::Bool),
        );
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::Bool, &[stored], true);
        self.join_slow_paths(slow_paths, None);
        Ok(Flow::Continue)
    }

    /// Builds `DefineField` (`Handling::Expanded`): additions the cache has
    /// for objects.
    pub(super) fn build_define_field(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let Instruction::DefineField {
            object,
            value,
            has_fixed_name,
            cache,
            ..
        } = *instruction
        else {
            unreachable!("only DefineField is built here");
        };
        let mut slow_paths = self.start_slow_paths(None)?;
        let object = self.read(object)?;
        let value = self.read(value)?;
        let executable = self.function.index;
        let defined = if has_fixed_name {
            let op = Op::ProbePropertyStore {
                executable,
                cache,
                property: u32::MAX,
            };
            self.emit(op, &[object, value], Some(Repr::Bool))
        } else {
            let constructor = self.frame_field(FrameField::Function)?;
            let constructor = self.emit(Op::BoxCell, &[constructor], Some(Repr::Tagged));
            let op = Op::ProbeFieldDefinition { executable, cache };
            self.emit(op, &[object, constructor, value], Some(Repr::Bool))
        };
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::Bool, &[defined], true);
        self.join_slow_paths(slow_paths, None);
        Ok(Flow::Continue)
    }

    /// Builds `IteratorClose` (`Handling::Expanded`): an iterator without a
    /// return method closes without doing anything. After a close for an
    /// exception, the next instruction throws it.
    pub(super) fn build_iterator_close(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let Instruction::IteratorClose {
            iterator_object,
            iterator_next,
            cache,
            ..
        } = *instruction
        else {
            unreachable!("only IteratorClose is built here");
        };
        let mut slow_paths = self.start_slow_paths(None)?;
        let iterator = self.read(iterator_object)?;

        // A string and a non-negative index stand in for the iterator.
        // Check the return method at the close, since it can change during iteration.
        let next = self.read(iterator_next)?;
        if let Some(set) = self.runtime.string_iterator_return_watchpoint_set {
            let (string, other) = self.branch_both_ways(BranchCondition::String, &[next]);
            self.block = string;
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::NonNegativeInt32, &[iterator], true);
            self.embed(set);
            self.assume(Dependency::WatchpointSetValid(set));
            self.end_hot_path(&mut slow_paths, &[]);
            self.block = other;
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[next], false);
        }

        // NB: In fast array mode, the iterator operand holds the index of the
        //     next element (see `try_build_get_iterator()`), and a watchpoint
        //     set of the realm tells if array iterators have a return method.
        if let Some(return_watchpoint_set) = self.runtime.array_iterator_return_watchpoint_set {
            let (fast_array_mode, iterator_object) =
                self.branch_both_ways(BranchCondition::NonNegativeInt32, &[iterator]);
            self.block = fast_array_mode;
            self.embed(return_watchpoint_set);
            self.assume(Dependency::WatchpointSetValid(return_watchpoint_set));
            self.end_hot_path(&mut slow_paths, &[]);
            self.block = iterator_object;
        }

        let return_method = self.probe_property_cache(&mut slow_paths, iterator, cache, u32::MAX, None);
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::Nullish, &[return_method], true);
        self.join_slow_paths(slow_paths, None);
        Ok(Flow::Continue)
    }

    /// The property that cache `cache` of the instruction has for the value
    /// `object`, taking a slow path where it has none. `property` is the
    /// index of its name in the property key table, if it has one there (see
    /// `Op::ProbePropertyCache`).
    ///
    /// With `calls`, the destination and base operands of a get, the getters
    /// the cache saw that are raw native functions without a direct field are
    /// called where the probe finds them, on paths that end the instruction.
    fn probe_property_cache(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        object: NodeId,
        cache: u32,
        property: u32,
        calls: Option<(Operand, Operand)>,
    ) -> NodeId {
        // NB: The probe looks up the properties of strings, numbers and
        //     booleans in their prototypes, whose addresses it embeds.
        let snapshot = &self.function.executable;
        let prototypes = [
            snapshot.string_prototype,
            snapshot.number_prototype,
            snapshot.boolean_prototype,
        ];
        for prototype in prototypes.into_iter().flatten() {
            self.embed(prototype);
        }
        let getters = self.native_getters_of_cache(cache, calls);
        let executable = self.function.index;
        let property = self.emit(
            Op::ProbePropertyCache {
                executable,
                cache,
                property,
                native_getters: getters.listed,
            },
            &[object],
            Some(Repr::Tagged),
        );
        let property = self.branch_if_empty(slow_paths, property);
        self.call_native_getters(slow_paths, object, property, calls, &getters);
        property
    }

    /// The raw native getters that the entries of property lookup cache
    /// `cache` lead to, for a probe of the cache (see
    /// `Op::ProbePropertyCache`), and those of them the graph calls where
    /// the probe finds them: none without `calls` (see
    /// `probe_property_cache()`).
    pub(super) fn native_getters_of_cache(
        &mut self,
        cache: u32,
        calls: Option<(Operand, Operand)>,
    ) -> NativeGetters<'a, 'z> {
        // OPTIMIZATION: Dispatch once per distinct getter, even when many shapes share one.
        //               Each getter checks its receiver: a direct getter's field read checks the class, and
        //               the others check it themselves. That also covers shapes the probe has yet to see.
        let snapshot = self.snapshot;
        let caches = &snapshot[self.function.executable.property_caches];
        let inlined_frame_bytes = calls.and_then(|(_, base)| self.accessor_inlined_frame_bytes(&[base]));
        let mut listed = ZoneVec::new_in(self.graph.zone);
        let mut called = ZoneVec::new_in(self.work);
        if let Some(cache) = caches.get(cache as usize) {
            for entry in &snapshot[cache.entries] {
                let Some(target) = entry.accessor_function.and_then(|accessor| accessor.native) else {
                    continue;
                };
                if listed.iter().any(|&(getter, _)| getter == target.function)
                    || (target.direct_getter.is_none() && inlined_frame_bytes.is_none())
                {
                    continue;
                }
                self.embed(target.function);
                listed.push((target.function, target.direct_getter));
                if target.direct_getter.is_none() {
                    called.push(target);
                }
            }
        }
        NativeGetters {
            listed: listed.into_slice(),
            called: called.into_slice(),
            inlined_frame_bytes,
        }
    }

    /// Calls the getters of `getters` that the graph calls where `property`,
    /// what a probe of them found for the receiver `object`, is their
    /// accessor, on paths that end the instruction, and goes on where it is
    /// another value.
    pub(super) fn call_native_getters(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        object: NodeId,
        property: NodeId,
        calls: Option<(Operand, Operand)>,
        getters: &NativeGetters<'_, '_>,
    ) {
        let (Some((dst, _)), Some(inlined_frame_bytes)) = (calls, getters.inlined_frame_bytes) else {
            return;
        };
        let called = getters.called;
        if called.is_empty() {
            return;
        }
        // NB: The probe returns an accessor only for one of the getters it calls, so the last needs no check.
        let (accessor, data) = self.branch_both_ways(BranchCondition::Accessor { getter: None }, &[property]);
        self.block = accessor;
        for (index, target) in called.iter().enumerate() {
            let next = if index + 1 < called.len() {
                let getter = Some(target.function);
                let (hit, next) = self.branch_both_ways(BranchCondition::Accessor { getter }, &[property]);
                self.block = hit;
                Some(next)
            } else {
                None
            };
            let value = self.emit_native_accessor_call(
                AccessorPart::Getter,
                *target,
                &[object],
                dst.raw(),
                inlined_frame_bytes,
            );
            self.end_hot_path(slow_paths, &[value]);
            if let Some(next) = next {
                self.block = next;
            }
        }
        self.block = data;
    }

    /// Builds `GetLength` (`Handling::Expanded`): the length of objects with
    /// a magical length (like arrays), the property the cache has for other
    /// objects, and the length of strings.
    pub(super) fn build_get_length(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let Instruction::GetLength { dst, base, cache, .. } = *instruction else {
            unreachable!("only GetLength is built here");
        };
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let value = self.read(base)?;
        let conditions = [BranchCondition::Object, BranchCondition::String];
        self.branch_on_cases(
            &mut slow_paths,
            value,
            &conditions,
            false,
            |builder, slow_paths, case, value| {
                if case == 0 {
                    let address = builder.cell_address(value);
                    let (magical, named) = builder.branch_both_ways(BranchCondition::MagicalLength, &[address]);
                    builder.block = magical;
                    let array = builder.refine(BranchCondition::MagicalLength, true, &[address]);
                    let length = builder.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
                    let length = builder.guard_int32_length(slow_paths, length);
                    let length = builder.emit(Op::BoxInt32, &[length], Some(Repr::Tagged));
                    builder.end_hot_path(slow_paths, &[length]);
                    builder.block = named;
                    let length = builder.probe_property_cache(slow_paths, value, cache, u32::MAX, None);
                    builder.end_hot_path(slow_paths, &[length]);
                } else {
                    let address = builder.emit(Op::StringAddress, &[value], Some(Repr::Pointer));
                    let length = builder.int32_string_length(slow_paths, address);
                    let length = builder.emit(Op::BoxInt32, &[length], Some(Repr::Tagged));
                    builder.end_hot_path(slow_paths, &[length]);
                }
            },
        );
        let result = self.join_hot_paths(slow_paths);
        self.write(dst, result.expect("GetLength has a value"))?;
        Ok(Flow::Continue)
    }

    /// The nonnegative int32 length of the string at `address`. The bound also
    /// makes an unsigned index comparison reject every negative int32 index.
    pub(super) fn int32_string_length(&mut self, slow_paths: &mut SlowPaths<'a>, address: NodeId) -> NodeId {
        let length = self.emit(Op::StringLength, &[address], Some(Repr::Int32));
        // OPTIMIZATION: The runtime already enforces a length limit on all strings.
        //               Keep the guard if the snapshot doesn't provide that guarantee.
        if (1..=i32::MAX as u32).contains(&self.runtime.rope_allocation.max_length) {
            return length;
        }
        self.guard_int32_length(slow_paths, length)
    }

    fn guard_int32_length(&mut self, slow_paths: &mut SlowPaths<'a>, length: NodeId) -> NodeId {
        let zero = self.int32_constant(0);
        self.branch_to_slow_path(
            slow_paths,
            BranchCondition::Int32(Comparison::GreaterThanEquals),
            &[length, zero],
            true,
        )
    }
}
