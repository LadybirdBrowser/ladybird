/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Speculative `GetById` and `PutById`, from what the interpreter's property
//! lookup caches have seen, in their guard and action form (see `caches`).
//!
//! A monomorphic or polymorphic cache whose entries all describe a property
//! of the object or of a prototype (for gets) or an existing writable own data
//! property (for puts) becomes an object check, a shape check and a direct
//! load or store of the property's slot. When the shapes keep the property at
//! different places, a shape switch dispatches to one load or store per shape.
//! Properties that held an accessor when the snapshot was taken are left to
//! inlined accessor calls or to the instruction's handling, and loads and
//! stores still exit for properties that hold one at run time.
//!
//! Methods found on a prototype become constants: the load of the property
//! is checked against the object the prototype held at compile time (a
//! valid prototype chain does not rule out assignments to the property), and
//! uses of it, like calls, see that object as a constant.
//!
//! Every access emits all of its checks and loads; check elimination (see
//! `passes`) removes those that earlier ones make redundant.
//!
//! The caches of keyed accesses (`GetByValue`, `PutByValue`) have one entry
//! per (shape, key) pair. With a key known at compile time, or a single key
//! the cache saw (checked at run time), they are built like named accesses.

use super::Flow;
use super::GraphBuilder;
use super::caches::Action;
use super::caches::CacheEntry;
use super::caches::Holder;
use super::inlining::InlineValue;
use crate::CompileFailure;
use crate::bytecode::ACCUMULATOR_REGISTER;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::code::Dependency;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::AccessorPart;
use crate::ir::Block;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::FrameField;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::ShapeCheck;
use crate::ir::TypeofKind;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::DirectCallTarget;
use crate::snapshot::DirectGetter;
use crate::snapshot::HelperOperand;
use crate::snapshot::HelperResult;
use crate::snapshot::Intrinsic;
use crate::snapshot::NativeCallTarget;
use crate::snapshot::PrimitiveReceiver;
use crate::snapshot::PropertyCacheEntrySnapshot;
use crate::snapshot::ProxyGetKind;
use crate::snapshot::keyed_feedback_bits;
use ak::ZoneVec;

/// A check that a key is the one a keyed access speculates on: `key` must
/// be `expected`, the encoded key cell `cell`.
#[derive(Debug, Clone, Copy)]
pub(super) struct KeyCheck {
    key: NodeId,
    expected: u64,
    cell: CellId,
}

/// Cache entries of a keyed access for one key, and the check of the key.
type KeyedEntries<'a> = (&'a [CacheEntry], Option<KeyCheck>);

impl<'a, 'z> GraphBuilder<'a, 'z> {
    /// The speculation gate: whether the current instruction may speculate
    /// in a way that exits with `kind`. A speculation that already failed at
    /// the same place is never made again.
    pub(super) fn may_speculate(&self, kind: ExitKind) -> bool {
        let executable = self.function.executable;
        if executable.is_inlined_builtin() {
            let site = (executable.cell, self.function.pc, kind);
            return !self.snapshot[self.snapshot.executables[0].builtin_exit_sites].contains(&site);
        }
        !self.snapshot[executable.exit_sites].contains(&(self.function.pc, kind))
    }

    pub(super) fn embed(&mut self, cell: CellId) {
        if !self.graph.embedded_cells.contains(&cell) {
            self.graph.embedded_cells.push(cell);
        }
    }

    /// Embeds the cell of the NaN-boxed value `bits`, if it is one, for code
    /// that has the value as a constant, which keeps the cell where it is.
    pub(super) fn embed_value(&mut self, bits: u64) {
        let pattern = self.runtime.shifted_is_cell_pattern;
        if bits & pattern == pattern {
            let offset = bits & self.runtime.heap_region_offset_mask;
            self.embed(CellId::from_address(self.runtime.heap_region_base + offset));
        }
    }

    /// Embeds the environment in `fields`, which the frames of calls of
    /// the function start with, for code that stores it as a constant.
    pub(super) fn embed_frame_fields(&mut self, fields: crate::snapshot::FunctionFrameFields) {
        if !fields.environment.is_null() {
            self.embed(fields.environment);
        }
    }

    /// Emits a node that may exit with the current instruction's eager frame
    /// state. The value of a check is the input it refines (see
    /// `Op::refined_input()`).
    pub(super) fn emit_checked(&mut self, op: Op<'z>, inputs: &[NodeId], repr: Option<Repr>) -> NodeId {
        let repr = repr.or_else(|| self.graph.node(inputs[op.refined_input()?]).repr);
        let frame_state = self.eager_frame_state();
        let node = self.emit(op, inputs, repr);
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        node
    }

    /// `value`, refined: known to be an object, or the code exits.
    /// Allocations and object constants need no check.
    pub(super) fn check_object(&mut self, value: NodeId) -> NodeId {
        if self.graph.known_tag(value) == Some(value::OBJECT_TAG) {
            return value;
        }
        self.emit_checked(Op::CheckObject, &[value], None)
    }

    /// Check a single non-dictionary shape.
    pub(super) fn check_object_with_shape(&mut self, value: NodeId, shape: CellId) -> NodeId {
        let object = self.check_object(value);
        self.check_shapes(
            object,
            &[ShapeCheck {
                shape,
                dictionary_generation: None,
            }],
        )
    }

    /// Check that the shape accounts for all the object's own keys.
    /// Other classes may have additional keys, and adding an index
    /// does not cause a shape transition.
    pub(super) fn check_plain_named_object(&mut self, object: NodeId) -> Result<(), CompileFailure> {
        let address = self.cell_address(object);
        let mut slow_paths = self.start_slow_paths(None)?;
        self.exit_with_instead_of_slow_path(&mut slow_paths, ExitKind::BadShape);
        self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::PlainNamedObject(None),
            &[address],
            true,
        );
        self.join_slow_paths(slow_paths, None);
        Ok(())
    }

    /// `object`, refined: known to have one of `shapes`, or the code exits.
    pub(super) fn check_shapes(&mut self, object: NodeId, shapes: &[ShapeCheck]) -> NodeId {
        if let Some(bits) = self.graph.constant_value(object)
            && let Some(&known) = self.constant_shapes.get(&bits)
            && shapes
                .iter()
                .any(|shape| shape.shape == known && shape.dictionary_generation.is_none())
        {
            self.embed(known);
            self.assume(Dependency::StableShape(known));
            return object;
        }
        for shape in shapes {
            self.embed(shape.shape);
        }
        let address = self.cell_address(object);
        self.emit_checked(
            Op::CheckShape {
                shapes: self.graph.zone.alloc_slice_copy(shapes),
            },
            &[object, address],
            None,
        )
    }

    /// Makes sure that the `WatchpointSet` cell `validity` is still
    /// valid: the code depends on it staying valid if it was when the
    /// snapshot was taken (`valid`), and checks it otherwise.
    pub(super) fn check_prototype_chain(&mut self, validity: CellId, valid: bool) {
        if valid {
            self.assume_watchpoint_set_valid(validity);
            return;
        }
        self.embed(validity);
        self.emit_checked(Op::CheckPrototypeChainValid { validity }, &[], None);
    }

    /// Makes the code depend on no `[[IsHTMLDDA]]` object existing, if none
    /// existed when the snapshot was taken, for the current instruction,
    /// which tests the truthiness, type or loose equality with null of a
    /// value. Code depending on it treats every object as truthy, of type
    /// "object" or "function", and not loosely equal to null.
    pub(super) fn assume_no_htmldda_objects(&mut self) {
        if self.runtime.no_htmldda_objects {
            self.assume(Dependency::NoHtmlDdaObjects);
        }
    }

    /// Whether arrays whose prototype is the realm's `%Array.prototype%`
    /// inherited no indexed properties when the snapshot was taken, so that
    /// code may depend on that.
    pub(super) fn arrays_inherit_no_elements(&self) -> bool {
        self.runtime.default_array_prototype_chain_watchpoint_set.is_some()
    }

    /// Makes the code depend on `arrays_inherit_no_elements()`, which must be
    /// true, for `Op::CheckAppendableArray` and
    /// `BranchCondition::HoleFillableArray`.
    pub(super) fn assume_arrays_inherit_no_elements(&mut self) {
        let watchpoint_set = self
            .runtime
            .default_array_prototype_chain_watchpoint_set
            .expect("arrays inherited no elements when the snapshot was taken");
        self.embed(self.runtime.array_prototype);
        self.assume_watchpoint_set_valid(watchpoint_set);
    }

    pub(super) fn assume_watchpoint_set_valid(&mut self, set: CellId) {
        self.embed(set);
        self.assume(Dependency::WatchpointSetValid(set));
    }

    /// Makes the code depend on `dependency` (see `Op::AssumeValid`) from
    /// the current instruction on.
    pub(super) fn assume(&mut self, dependency: Dependency) {
        self.graph.depend_on(dependency);
        self.emit_checked(Op::AssumeValid, &[], None);
    }

    pub(super) fn load_named(&mut self, object: NodeId, offset: u32) -> NodeId {
        self.load_named_holding(object, offset, false)
    }

    /// Loads the named property at `offset` of `object`, which checks before
    /// ensure holds data if `holds_data`.
    pub(super) fn load_named_holding(&mut self, object: NodeId, offset: u32, holds_data: bool) -> NodeId {
        let address = self.cell_address(object);
        let op = Op::LoadNamed { offset, holds_data };
        if holds_data {
            return self.emit(op, &[object, address], Some(Repr::Tagged));
        }
        self.emit_checked(op, &[object, address], Some(Repr::Tagged))
    }

    pub(super) fn store_named(&mut self, object: NodeId, offset: u32, value: NodeId) {
        self.store_named_holding(object, offset, value, false);
    }

    /// Stores into the named property at `offset` of `object`, which checks
    /// before ensure holds data if `holds_data`.
    pub(super) fn store_named_holding(&mut self, object: NodeId, offset: u32, value: NodeId, holds_data: bool) {
        let address = self.cell_address(object);
        let op = Op::StoreNamed { offset, holds_data };
        if holds_data {
            self.emit(op, &[object, value, address], None);
            return;
        }
        self.emit_checked(op, &[object, value, address], None);
    }

    /// Loads the property a `Get` entry describes, from the object itself or
    /// from the prototype holding it.
    pub(super) fn load_entry(&mut self, object: NodeId, entry: &CacheEntry) -> NodeId {
        if let Action::GetMissing { prototype_chain } = entry.action {
            self.emit_checked(Op::CheckPropertyAbsenceCacheable, &[object], None);
            if let Some((validity, valid)) = prototype_chain {
                self.check_prototype_chain(validity, valid);
            }
            return self.constant(value::UNDEFINED);
        }
        let Action::Get { holder, offset } = entry.action else {
            unreachable!("only gets load");
        };
        let (prototype, validity, valid) = match holder {
            Holder::Receiver => return self.load_named_holding(object, offset, entry.property_holds_data),
            Holder::ReceiverValue { validity, valid } => {
                self.check_prototype_chain(validity, valid);
                return self.load_named_holding(object, offset, entry.property_holds_data);
            }
            Holder::Prototype {
                prototype,
                validity,
                valid,
            } => (prototype, validity, valid),
        };
        self.check_prototype_chain(validity, valid);
        self.embed(prototype);
        let holder = self.boxed_object(prototype);
        let holder = self.constant(holder);
        match entry.prototype_property {
            Some((expected, intrinsic)) if self.may_speculate(ExitKind::UnexpectedValue) => {
                let bits = self.boxed_object(expected);
                if let Some(intrinsic) = intrinsic {
                    self.intrinsics.insert(bits, intrinsic);
                }
                if let Some(index) = entry.prototype_property_inline_executable {
                    self.inlinable_functions.insert(bits, index);
                }
                if let Some(target) = self.snapshot.optional(entry.prototype_property_direct_call) {
                    self.direct_call_functions.insert(bits, target);
                }
                // NB: While the watchpoint set is valid, the prototype holds
                //     the object in the property, which needs no load.
                if let Some(watchpoint) = entry.prototype_property_watchpoint {
                    self.embed(expected);
                    self.assume_watchpoint_set_valid(watchpoint);
                    return self.constant(bits);
                }
                self.load_constant_named(holder, offset, expected)
            }
            _ => self.load_named(holder, offset),
        }
    }

    /// Loads property `offset` of `holder`, which held the object `expected`
    /// at compile time, as a constant: the load is checked against it.
    pub(super) fn load_constant_named(&mut self, holder: NodeId, offset: u32, expected: CellId) -> NodeId {
        self.embed(expected);
        let expected = self.boxed_object(expected);
        let constant = self.constant(expected);
        let loaded = self.load_named(holder, offset);
        self.emit_checked(
            Op::CheckValue {
                expected,
                kind: ExitKind::UnexpectedValue,
            },
            &[loaded],
            None,
        );
        constant
    }

    /// Read a property of a primitive as a constant under watchpoints, exiting for a different kind
    /// of receiver. Returns false, having built nothing, where the code cannot speculate.
    pub(super) fn try_build_primitive_property(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let property = self.snapshot[self.function.executable.property_caches]
            .get(cache as usize)
            .and_then(|cache| cache.primitive_property);
        let Some(property) = property else {
            return Ok(false);
        };
        if !self.may_speculate(ExitKind::BadType) || !self.may_speculate(ExitKind::UnexpectedValue) {
            return Ok(false);
        }
        let value = self.read(base)?;
        if property.receiver == PrimitiveReceiver::Number {
            self.number(value);
        } else if property.receiver == PrimitiveReceiver::String {
            self.emit_checked(Op::CheckString, &[value], None);
        } else {
            let kind = match property.receiver {
                PrimitiveReceiver::Boolean => TypeofKind::Boolean,
                PrimitiveReceiver::Symbol => TypeofKind::Symbol,
                PrimitiveReceiver::BigInt => TypeofKind::Bigint,
                _ => unreachable!("checked strings and numbers above"),
            };
            let matches = self.emit(Op::TypeofIs { kind, equal: true }, &[value], Some(Repr::Bool));
            let mut slow_paths = self.start_slow_paths(None)?;
            self.exit_with_instead_of_slow_path(&mut slow_paths, ExitKind::BadType);
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Bool, &[matches], true);
            self.join_slow_paths(slow_paths, None);
        }
        self.assume_watchpoint_set_valid(property.watchpoint);
        if let Some(chain) = property.prototype_chain {
            self.assume_watchpoint_set_valid(chain);
        }
        self.embed(property.result);
        let bits = self.boxed_object(property.result);
        if let Some(intrinsic) = property.intrinsic {
            self.intrinsics.insert(bits, intrinsic);
        }
        let constant = self.constant(bits);
        self.write(dst, constant)?;
        Ok(true)
    }

    /// Builds `dst = base.property` from the instruction's property cache.
    /// Returns false, having built nothing that matters, if it cannot speculate.
    pub(super) fn try_build_get_by_id(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some(entries) = self
            .cache_entries(cache)
            .or_else(|| self.megamorphic_entries_for_known_shape(cache, base))
        else {
            return Ok(false);
        };
        self.build_get(dst, base, entries, None)
    }

    /// At a site that has only seen primitive strings, guard the tag and
    /// read the length directly. A different receiver resumes at GetLength.
    pub(super) fn try_build_string_length(
        &mut self,
        instruction: &Instruction,
        dst: Operand,
        base: Operand,
    ) -> Result<bool, CompileFailure> {
        if self.keyed_feedback_bits(instruction) != Some(keyed_feedback_bits::STRING_LENGTH)
            || !self.may_speculate(ExitKind::BadType)
        {
            return Ok(false);
        }

        let string = self.read(base)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_with_instead_of_slow_path(&mut slow_paths, ExitKind::BadType);
        let string = self.emit_checked(Op::CheckString, &[string], None);
        let address = self.emit(Op::StringAddress, &[string], Some(Repr::Pointer));
        let length = self.int32_string_length(&mut slow_paths, address);
        let boxed = self.emit(Op::BoxInt32, &[length], Some(Repr::Tagged));
        self.finish(slow_paths, boxed, dst)?;
        Ok(true)
    }

    /// Arrays whose magical length property was the only receiver kind seen
    /// need no property lookup or fallback call. Lengths above i32::MAX exit
    /// before boxing, so the interpreter can produce their double value.
    pub(super) fn try_build_array_length(
        &mut self,
        instruction: &Instruction,
        dst: Operand,
        base: Operand,
    ) -> Result<bool, CompileFailure> {
        if self.keyed_feedback_bits(instruction) != Some(keyed_feedback_bits::MAGICAL_LENGTH)
            || !self.may_speculate(ExitKind::BadType)
            || !self.may_speculate(ExitKind::Overflow)
        {
            return Ok(false);
        }
        self.build_checked_array_length(dst, base)?;
        Ok(true)
    }

    pub(super) fn build_checked_array_length(&mut self, dst: Operand, base: Operand) -> Result<(), CompileFailure> {
        let object = self.read(base)?;
        let address = self.cell_address(object);
        let array = self.emit_checked(Op::CheckArray, &[object, address], Some(Repr::Tagged));
        let address = self.cell_address(array);
        let length = self.emit(Op::LoadElementsLength, &[address], Some(Repr::Int32));
        let length = self.emit_checked(Op::CheckNonNegativeInt32, &[length], Some(Repr::Int32));
        let boxed = self.emit(Op::BoxInt32, &[length], Some(Repr::Tagged));
        self.write(dst, boxed)
    }

    /// Builds `dst = base.length` for typed arrays, whose `length` the
    /// instruction's cache entries all found to be the getter of
    /// `%TypedArray%.prototype.length` on the same prototype: the length the
    /// typed array caches, after checking the getter and that the object is
    /// a typed array. Typed arrays without a cached length (empty, detached
    /// or viewing a resizable buffer) exit, or take the instruction's slow
    /// path where that happened before.
    pub(super) fn try_build_typed_array_length(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(false);
        };
        let first = entries[0];
        let Some(getter) = first.accessor_function else {
            return Ok(false);
        };
        let location @ Some((Some(_), _)) = first.accessor_location(AccessorPart::Getter) else {
            return Ok(false);
        };
        // NB: Typed arrays of each kind reach the getter through the prototype
        //     of their kind, so each kind's entries have their own validity cell.
        let same_length_getter = getter.intrinsic == Some(Intrinsic::TypedArrayPrototypeLength)
            && entries.iter().all(|entry| {
                entry.holds_accessor
                    && entry.accessor_location(AccessorPart::Getter) == location
                    && entry.accessor_function.map(|accessor| accessor.function) == Some(getter.function)
            });
        let gates = [
            ExitKind::NotObject,
            ExitKind::BadShape,
            ExitKind::UnexpectedValue,
            ExitKind::BadElements,
        ];
        if !same_length_getter || !gates.into_iter().all(|kind| self.may_speculate(kind)) {
            return Ok(false);
        }
        // A check can move out of a loop bounded by the length. Keep the
        // slow path for sites which have needed the getter before.
        let mut slow_paths = if self.may_speculate(ExitKind::SlowPath) {
            None
        } else {
            Some(self.start_slow_paths(Some(Repr::Tagged))?)
        };
        let (object, checked_getter) = self.check_accessor_call(base, entries, AccessorPart::Getter)?;
        debug_assert!(checked_getter.is_none(), "all entries have the same checked getter");
        let typed_array = self.emit_checked(Op::CheckTypedArray, &[object], Some(Repr::Tagged));
        let address = self.cell_address(typed_array);
        let length = self.emit(Op::LoadTypedArrayLength, &[address], Some(Repr::Int32));
        let length = if let Some(paths) = &mut slow_paths {
            let zero = self.int32_constant(0);
            self.branch_to_slow_path(
                paths,
                BranchCondition::Int32(Comparison::GreaterThan),
                &[length, zero],
                true,
            )
        } else {
            self.emit_checked(Op::CheckTypedArrayLength, &[length], Some(Repr::Int32))
        };
        let mut result = self.emit(Op::BoxInt32, &[length], Some(Repr::Tagged));
        if let Some(paths) = slow_paths {
            result = self
                .join_slow_paths(paths, Some(result))
                .expect("GetLength has a value");
        }
        self.write(dst, result)?;
        Ok(true)
    }

    /// The entries of the instruction's property cache if they all call the
    /// `part` of the same accessor property with functions of the same
    /// executable (see `try_inline_getter()`), whose call may be inlined,
    /// with the index of that executable in the snapshot.
    fn accessor_call_entries(&self, cache: u32, part: AccessorPart) -> Option<(&'a [CacheEntry], u32)> {
        let entries = self.cache_entries(cache)?;
        let first = entries[0];
        let executable_of = |entry: &CacheEntry| {
            let index = entry.accessor_function?.inline_executable?;
            Some(self.snapshot.executables.get(index as usize)?.cell)
        };
        let location = first.accessor_location(part)?;
        let index = self.inlinable_accessor(entries)?;
        let executable = executable_of(&first)?;
        let same_executable = entries.iter().all(|entry| {
            entry.calls_accessor(part)
                && entry.accessor_location(part) == Some(location)
                && executable_of(entry) == Some(executable)
        });
        let gates = [ExitKind::NotObject, ExitKind::BadShape, ExitKind::BadCallTarget];
        if !same_executable || !gates.into_iter().all(|kind| self.may_speculate(kind)) {
            return None;
        }
        Some((entries, index))
    }

    /// The snapshot index of the executable of the accessor function `entries` call, if the call may be inlined.
    fn inlinable_accessor(&self, entries: &[CacheEntry]) -> Option<u32> {
        let index = entries[0].accessor_function?.inline_executable?;
        let checks_closure = !self.calls_known_accessor(entries);
        self.may_inline_accessor_call(index, checks_closure).then_some(index)
    }

    /// Whether `entries` all call one accessor function, which code may check for.
    fn calls_known_accessor(&self, entries: &[CacheEntry]) -> bool {
        let function_of = |entry: &CacheEntry| entry.accessor_function.map(|accessor| accessor.function);
        let function = function_of(&entries[0]);
        self.may_speculate(ExitKind::UnexpectedValue) && entries.iter().all(|entry| function_of(entry) == function)
    }

    /// The entries of the instruction's property cache if they all call the
    /// `part` of the same accessor property (at one offset of the receiver,
    /// or of one prototype) with the same raw native function, with the
    /// target through which JIT code calls it (see `try_build_native_getter()`).
    fn native_accessor_entries(&self, cache: u32, part: AccessorPart) -> Option<(&'a [CacheEntry], NativeCallTarget)> {
        self.native_accessor_entries_of(self.cache_entries(cache)?, part)
    }

    /// Like `native_accessor_entries()`, of the entries of a cache for one
    /// key.
    fn native_accessor_entries_of(
        &self,
        entries: &'a [CacheEntry],
        part: AccessorPart,
    ) -> Option<(&'a [CacheEntry], NativeCallTarget)> {
        let target = entries[0].accessor_function?.native?;
        self.call_one_checked_accessor(entries, part)
            .then_some((entries, target))
    }

    /// Whether `entries` all call the `part` of the same accessor property (at one offset of the receiver, or of one
    /// prototype) with the same function, which code may check for.
    fn call_one_checked_accessor(&self, entries: &[CacheEntry], part: AccessorPart) -> bool {
        let first = entries[0];
        let (Some(accessor), Some(location)) = (first.accessor_function, first.accessor_location(part)) else {
            return false;
        };
        let same_accessor = entries.iter().all(|entry| {
            entry.holds_accessor
                && entry.accessor_location(part) == Some(location)
                && entry.accessor_function.map(|accessor| accessor.function) == Some(accessor.function)
        });
        let gates = [ExitKind::NotObject, ExitKind::BadShape, ExitKind::UnexpectedValue];
        same_accessor && gates.into_iter().all(|kind| self.may_speculate(kind))
    }

    /// The ECMAScript function `entries` all call as an accessor, if code may check for it and call it directly.
    fn directly_callable_accessor(&self, entries: &[CacheEntry]) -> Option<DirectCallTarget> {
        let target = self.snapshot.optional(entries[0].accessor_function?.direct_call)?;
        // NB: The runtime calls ECMAScript functions of another realm (see `RuntimeOffsets::vm_current_realm`).
        (target.function.realm == self.runtime.realm && self.calls_known_accessor(entries)).then_some(target)
    }

    /// Builds `dst = base.property`, or `base.property = src` if there is a `src`, for a property that holds an
    /// accessor whose function is an ECMAScript function that is not inlined, as a direct call of it, like
    /// `try_build_native_getter()`.
    pub(super) fn try_build_direct_accessor_call(
        &mut self,
        dst: Operand,
        base: Operand,
        src: Option<Operand>,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let part = match src {
            None => AccessorPart::Getter,
            Some(_) => AccessorPart::Setter,
        };
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(false);
        };
        let Some(target) = self.directly_callable_accessor(entries) else {
            return Ok(false);
        };
        let inlined_frame_bytes = match src {
            None => self.accessor_inlined_frame_bytes(&[base]),
            Some(src) => self.accessor_inlined_frame_bytes(&[base, src]),
        };
        let Some(inlined_frame_bytes) = inlined_frame_bytes else {
            return Ok(false);
        };
        if !self.call_one_checked_accessor(entries, part) {
            return Ok(false);
        }
        let argument = src.map(|src| self.read(src)).transpose()?;
        let (object, function) = self.check_accessor_call(base, entries, part)?;
        assert!(function.is_none(), "all entries have the same checked function");
        let result =
            self.emit_direct_accessor_call(target, object, argument.as_slice(), dst, inlined_frame_bytes, false);
        if part == AccessorPart::Getter {
            self.write(dst, result)?;
        }
        Ok(true)
    }

    /// Check for revocation, then look up a trap on the handler.
    pub(super) fn load_proxy_trap(&mut self, address: NodeId, entry: &PropertyCacheEntrySnapshot) -> (NodeId, NodeId) {
        let handler = self.emit_checked(Op::LoadProxyHandler, &[address], Some(Repr::Tagged));
        let lookup = CacheEntry::of(entry).expect("a cached handler lookup");
        let handler = self.check_shapes(handler, &[lookup.shape]);
        (handler, self.load_entry(handler, &lookup))
    }

    /// Builds `dst = base.property` for a site that saw only proxies. Guard the handler lookup before
    /// either calling its trap or reading from the target.
    pub(super) fn try_build_proxy_get(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let get = self.snapshot[self.function.executable.property_caches]
            .get(cache as usize)
            .and_then(|cache| self.snapshot.optional(cache.proxy_get));
        let Some(get) = get else {
            return Ok(false);
        };
        let gates = [ExitKind::NotObject, ExitKind::BadShape, ExitKind::UnexpectedValue];
        if !gates.into_iter().all(|kind| self.may_speculate(kind)) {
            return Ok(false);
        }
        if let ProxyGetKind::Trap { trap, .. } = get.kind
            && trap.function.realm != self.runtime.realm
        {
            return Ok(false);
        }
        let Some(inlined_frame_bytes) = self.accessor_inlined_frame_bytes(&[base]) else {
            return Ok(false);
        };
        let proxy = self.read(base)?;
        let proxy = self.check_object_with_shape(proxy, get.shape);
        let address = self.cell_address(proxy);
        let (handler, method) = self.load_proxy_trap(address, &get.handler);
        let target = self.emit_checked(Op::LoadProxyTarget, &[address], Some(Repr::Tagged));
        let result = match get.kind {
            ProxyGetKind::Forward(entry) => {
                let lookup = CacheEntry::of(&entry).expect("a cached target lookup");
                let target = self.check_shapes(target, &[lookup.shape]);
                self.load_entry(target, &lookup)
            }
            ProxyGetKind::Trap { trap, key, key_cell } => {
                self.check_constant(
                    method,
                    self.boxed_object(trap.function.function),
                    ExitKind::UnexpectedValue,
                );
                self.embed(key_cell);
                let key = self.constant(key);
                self.emit_direct_accessor_call(trap, handler, &[target, key, proxy], dst, inlined_frame_bytes, true)
            }
        };
        self.write(dst, result)?;
        Ok(true)
    }

    /// For a direct or native accessor call of the instruction being built, whose
    /// operands `operands` are its `this` value and argument: 0 in the
    /// compiled function, and in an inlined callee, the bytes of the frames
    /// of the inlined calls it is in, which it runs without (see
    /// `Op::CallDirect`). `None` if it cannot run without them.
    ///
    /// Those frames must all run in the compiled function's script (see
    /// `inlined_frames_run_in_compiled_function_script()`). The legacy
    /// `arguments` of those that have them come from their frame states, so
    /// the operands must all be values.
    pub(super) fn accessor_inlined_frame_bytes(&self, operands: &[Operand]) -> Option<u32> {
        let Some(call) = self.function.inline.as_ref() else {
            return Some(0);
        };
        // NB: The runtime links the frames of the inlined calls to the
        //     accessor's frame at a `GetById`, `GetLength`, `GetByValue` or `PutById` only.
        let instruction = &self.function.instructions[self.function.instruction_index].instruction;
        if !matches!(
            instruction,
            Instruction::GetById { .. }
                | Instruction::GetLength { .. }
                | Instruction::GetByValue { .. }
                | Instruction::PutById { .. }
        ) || operands.iter().any(|operand| self.holds_virtual_arguments(*operand))
            || !self.inlined_frames_run_in_compiled_function_script()
        {
            return None;
        }
        u32::try_from(call.frame_bytes).ok().filter(|bytes| *bytes != 0)
    }

    /// A `CallNativeAccessor` node calling the `part` of an accessor, the
    /// raw native function `target`, with `inputs`, whose frame state resumes
    /// after the instruction with its result in `dst`, without the frames of
    /// `inlined_frame_bytes` of the inlined calls it is in.
    pub(super) fn emit_native_accessor_call(
        &mut self,
        part: AccessorPart,
        target: NativeCallTarget,
        inputs: &[NodeId],
        dst: u32,
        inlined_frame_bytes: u32,
    ) -> NodeId {
        let argument_count = inputs.len() as u64 - 1;
        let slots_offset = u64::from(self.runtime.offsets.execution_context_slots);
        self.reserve_call_frame(slots_offset + 8 * argument_count);
        self.embed(target.function);
        self.embed(target.realm);
        // NB: A call of a function of another realm makes this code's realm current again when it returns.
        self.embed(self.runtime.realm);
        let op = Op::CallNativeAccessor {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes,
            part,
            target,
        };
        let node = self.emit(op, inputs, Some(Repr::Tagged));
        let frame_state = self.resume_after_frame_state(dst);
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        node
    }

    /// Builds `dst = base.property` for a property that holds an accessor
    /// whose getter is a raw native function, like the getters of platform
    /// objects, as a direct call of it: the instruction's cache entries must
    /// all find the same getter at the same place (see
    /// `native_accessor_entries()`).
    pub(super) fn try_build_native_getter(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, target)) = self.native_accessor_entries(cache, AccessorPart::Getter) else {
            return Ok(false);
        };
        let Some(inlined_frame_bytes) = self.accessor_inlined_frame_bytes(&[base]) else {
            return Ok(false);
        };
        let (object, getter) = self.check_accessor_call(base, entries, AccessorPart::Getter)?;
        debug_assert!(getter.is_none(), "all entries have the same checked getter");
        // OPTIMIZATION: A field read that exits where the getter needs to run is a load the optimizer can move
        //               out of loops. After such an exit, keep the inline read with a call as its fallback.
        let value = if let Some(descriptor) = target.direct_getter
            && self.may_speculate(ExitKind::SlowPath)
        {
            self.build_direct_getter(object, target.function, descriptor)
        } else {
            self.emit_native_accessor_call(AccessorPart::Getter, target, &[object], dst.raw(), inlined_frame_bytes)
        };
        self.write(dst, value)?;
        Ok(true)
    }

    /// Builds `dst = base.property` (or `base[key]`, with the check of the
    /// key) for a property that holds an accessor whose getter returns its
    /// `this` value (`Intrinsic::ReturnsThisValue`), like `Map[@@species]`:
    /// the receiver, after the checks of `try_build_native_getter()`. The
    /// getter does nothing else, so it needs no call.
    pub(super) fn try_build_this_value_getter(
        &mut self,
        dst: Operand,
        base: Operand,
        entries: &'a [CacheEntry],
        key_check: Option<KeyCheck>,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, _)) = self.native_accessor_entries_of(entries, AccessorPart::Getter) else {
            return Ok(false);
        };
        if entries[0].accessor_function.and_then(|accessor| accessor.intrinsic) != Some(Intrinsic::ReturnsThisValue) {
            return Ok(false);
        }
        self.check_key(key_check);
        let (object, getter) = self.check_accessor_call(base, entries, AccessorPart::Getter)?;
        debug_assert!(getter.is_none(), "all entries have the same checked getter");
        self.write(dst, object)?;
        Ok(true)
    }

    /// Builds `dst = base.property` for a property that holds an accessor
    /// whose getter is a builtin that JIT code calls through its runtime
    /// helper (see `Intrinsic::helper_call()`), like `Map.prototype.size`:
    /// the checks of `try_build_native_getter()`, then a `CallIntrinsic` of
    /// the receiver, without a native frame. The helper declines for
    /// receivers the getter throws for, and the instruction's slow path
    /// calls the getter then, or the code exits there for lookups (see
    /// `HelperResult::Lookup`). Only getters of the realm of the calling
    /// code are called that way, since helpers run in that realm. Keyed
    /// gets (`base[key]`) check the key first.
    pub(super) fn try_build_helper_getter(
        &mut self,
        dst: Operand,
        base: Operand,
        entries: &'a [CacheEntry],
        key_check: Option<KeyCheck>,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, target)) = self.native_accessor_entries_of(entries, AccessorPart::Getter) else {
            return Ok(false);
        };
        let Some(intrinsic) = entries[0].accessor_function.and_then(|accessor| accessor.intrinsic) else {
            return Ok(false);
        };
        let realm = self.calling_realm();
        // NB: The getter takes the receiver as its `this` value, whatever it
        //     is, and nothing else.
        let Some(call) = intrinsic.helper_call() else {
            return Ok(false);
        };
        // NB: Iterator step helpers only return the yielded value. A getter must return the whole result object.
        if intrinsic.is_iterator_step()
            || call.receiver != HelperOperand::Value
            || !call.arguments.is_empty()
            || !matches!(call.result, HelperResult::Value | HelperResult::Lookup)
            || target.realm != realm
        {
            return Ok(false);
        }
        self.check_key(key_check);
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        if call.result == HelperResult::Lookup {
            self.exit_instead_of_slow_path(&mut slow_paths);
        }
        let (object, getter) = self.check_accessor_call(base, entries, AccessorPart::Getter)?;
        debug_assert!(getter.is_none(), "all entries have the same checked getter");
        let op = if intrinsic == Intrinsic::ObjectPrototypeProtoGetter {
            // check_accessor_call has checked that the receiver is an object.
            Op::GetPrototypeOf { executable: None }
        } else {
            Op::CallIntrinsic { intrinsic }
        };
        let value = self.emit(op, &[object], Some(Repr::Tagged));
        let value = self.branch_if_empty(&mut slow_paths, value);
        let value = self.join_slow_paths(slow_paths, Some(value));
        self.write(dst, value.expect("GetById has a value"))?;
        Ok(true)
    }

    /// Both a checked accessor and a zero-argument method can read a field directly.
    pub(super) fn build_direct_getter(
        &mut self,
        object: NodeId,
        getter: CellId,
        descriptor: &'static DirectGetter,
    ) -> NodeId {
        let receiver = self.cell_address(object);
        let repr = crate::snapshot::direct_getter_repr(descriptor.field.kind);
        let load = Op::LoadDirectGetter { getter, descriptor };
        let value = self.emit_checked(load, &[receiver], Some(repr));
        match repr {
            Repr::Bool => self.emit(Op::BoxBool, &[value], Some(Repr::Tagged)),
            Repr::Float64 => self.emit(Op::BoxFloat64, &[value], Some(Repr::Tagged)),
            _ => self.tagged(value),
        }
    }

    /// Builds `base.property = src` for a property that a prototype holds as
    /// an accessor whose setter is a raw native function, as a direct call of
    /// it, like `try_build_native_getter()`.
    pub(super) fn try_build_native_setter(
        &mut self,
        base: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, target)) = self.native_accessor_entries(cache, AccessorPart::Setter) else {
            return Ok(false);
        };
        let Some(inlined_frame_bytes) = self.accessor_inlined_frame_bytes(&[base, src]) else {
            return Ok(false);
        };
        let value = self.read(src)?;
        let (object, setter) = self.check_accessor_call(base, entries, AccessorPart::Setter)?;
        debug_assert!(setter.is_none(), "all entries have the same checked setter");
        if target.realm == self.calling_realm()
            && self.may_speculate(ExitKind::SlowPath)
            && let Some(intrinsic @ Intrinsic::ObjectPrototypeProtoSetter) =
                entries[0].accessor_function.and_then(|accessor| accessor.intrinsic)
        {
            let result = self.emit(Op::CallIntrinsic { intrinsic }, &[object, value], Some(Repr::Tagged));
            self.exit_if_empty(result, ExitKind::SlowPath);
            return Ok(true);
        }
        self.emit_native_accessor_call(
            AccessorPart::Setter,
            target,
            &[object, value],
            Operand::INVALID,
            inlined_frame_bytes,
        );
        Ok(true)
    }

    /// Checks that `base` is an object of the shapes of `entries`, which all
    /// call the `part` of the accessor at their property offset, and that
    /// the accessor has the function the entries saw: in the object, or in
    /// the entries' prototype with the prototype chain of every entry
    /// unchanged. Returns
    /// the checked receiver and, if the inlined call must check the function
    /// and run it with its own environment, the function as a value. The
    /// function is absent if it is the one the entries
    /// saw.
    ///
    /// NB: Accessors of objects of one shape can have other functions, such
    ///     as closures of one executable made for each object. Their calls
    ///     are inlined for the executable once a check of the function
    ///     itself failed at the access, or if the entries saw several.
    fn check_accessor_call(
        &mut self,
        base: Operand,
        entries: &[CacheEntry],
        part: AccessorPart,
    ) -> Result<(NodeId, Option<NodeId>), CompileFailure> {
        let object = self.read(base)?;
        let object = self.check_object(object);
        let work = self.work;
        let shapes = ZoneVec::from_iter_in(entries.iter().map(|entry| self.shape_guard(entry)), work);
        let object = self.check_shapes(object, &shapes);
        let function = self.check_accessor(object, entries, part);
        Ok((object, function))
    }

    /// The checks of `check_accessor_call()` after those of the shape of `object`.
    fn check_accessor(&mut self, object: NodeId, entries: &[CacheEntry], part: AccessorPart) -> Option<NodeId> {
        let first = entries[0];
        let (Action::Get { holder, offset } | Action::Set { holder, offset }) = first.action else {
            unreachable!("accessor calls get or set");
        };
        let holder = match holder {
            Holder::Prototype { prototype, .. } => {
                let mut checked_validities = ZoneVec::new_in(self.work);
                for entry in entries {
                    let (Action::Get {
                        holder: Holder::Prototype { validity, valid, .. },
                        ..
                    }
                    | Action::Set {
                        holder: Holder::Prototype { validity, valid, .. },
                        ..
                    }) = entry.action
                    else {
                        unreachable!("the entries call an accessor of the same prototype");
                    };
                    if !checked_validities.contains(&validity) {
                        checked_validities.push(validity);
                        self.check_prototype_chain(validity, valid);
                    }
                }
                self.embed(prototype);
                let prototype = self.boxed_object(prototype);
                self.constant(prototype)
            }
            Holder::Receiver => object,
            Holder::ReceiverValue { .. } => unreachable!("values on receivers are no accessors"),
        };
        if self.calls_known_accessor(entries) {
            let function = first.accessor_function.expect("the entries call a function").function;
            self.embed(function);
            // NB: While the watchpoint set is valid, the accessor of the
            //     prototype keeps the function, which needs no check.
            if let Some(watchpoint) = first.prototype_property_watchpoint {
                self.assume_watchpoint_set_valid(watchpoint);
                return None;
            }
            let address = self.cell_address(holder);
            self.emit_checked(
                Op::CheckAccessorFunction { offset, part, function },
                &[holder, address],
                None,
            );
            return None;
        }
        let address = self.cell_address(holder);
        Some(self.emit_checked(
            Op::LoadAccessorFunction { offset, part },
            &[holder, address],
            Some(Repr::Tagged),
        ))
    }

    /// Builds `dst = base.property` for a property that holds an accessor,
    /// as an inlined call of its getter: the instruction's cache entries
    /// must all be for an own property at the same offset, or for the same
    /// property of the same prototype, whose accessor must have the getter
    /// it had when the snapshot was taken. Returns `None`, having built
    /// nothing that matters, if it cannot.
    pub(super) fn try_inline_getter(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Some((entries, index)) = self.accessor_call_entries(cache, AccessorPart::Getter) else {
            return Ok(None);
        };
        let (object, getter) = self.check_accessor_call(base, entries, AccessorPart::Getter)?;
        self.try_inline_getter_call(index, getter, InlineValue::Node(object), dst)
    }

    /// Builds `dst = base.property`, or `base.property = src` if there is a
    /// `src`, for a polymorphic cache whose entries are accessors that are
    /// inlined or called directly (with different executables or holders) or a
    /// mix of such accessors and data/missing properties, switching on the
    /// receiver's shape.
    pub(super) fn try_inline_polymorphic_accessor(
        &mut self,
        instruction: &Instruction,
        dst: Operand,
        base: Operand,
        src: Option<Operand>,
        cache: u32,
    ) -> Result<Option<Flow>, CompileFailure> {
        let part = match src {
            None => AccessorPart::Getter,
            Some(_) => AccessorPart::Setter,
        };
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(None);
        };
        if entries.len() < 2 {
            return Ok(None);
        }
        let Some(dst_slot) = self.function.layout.tracked_index(dst) else {
            return Ok(None);
        };
        if self.graph.legacy_arguments.contains(&dst.raw())
            || self.holds_virtual_arguments(base)
            || src.is_some_and(|src| self.holds_virtual_arguments(src))
        {
            return Ok(None);
        }
        let gates = [ExitKind::NotObject, ExitKind::BadShape, ExitKind::BadCallTarget];
        if !gates.into_iter().all(|kind| self.may_speculate(kind)) {
            return Ok(None);
        }
        let inlined_frame_bytes = self.accessor_inlined_frame_bytes(&[]);
        let mut has_callable_accessor = false;
        for entry in entries {
            if entry.calls_accessor(part) {
                let entries = core::slice::from_ref(entry);
                has_callable_accessor |= self
                    .inlinable_accessor(entries)
                    .is_some_and(|index| self.may_inline_callee_case(index))
                    || (inlined_frame_bytes.is_some() && self.directly_callable_accessor(entries).is_some());
            } else if !entry.is_data_access() {
                return Ok(None);
            }
        }
        if !has_callable_accessor {
            return Ok(None);
        }

        let object = self.read(base)?;
        let object = self.check_object(object);
        let entries = self.entries_for_known_shape(object, entries);
        let source = self.block;
        let frame = self.frame.clone();
        let frame_state = self.eager_frame_state();
        let mut cases = ZoneVec::with_capacity_in(entries.len(), self.work);
        for entry in entries {
            let shape = self.shape_guard(entry);
            let block = self.graph.add_block(Block {
                predecessors: self.graph.list(&[source]),
                ..self.graph.new_block()
            });
            self.order.push(block);
            self.embed(shape.shape);
            cases.push((shape, block, *entry));
        }
        let address = self.cell_address(object);
        let zone = self.graph.zone;
        let switch = self.set_control(
            Op::ShapeSwitch {
                shapes: zone.alloc_slice_from_iter(cases.iter().map(|(shape, _, _)| *shape)),
                targets: zone.alloc_slice_from_iter(cases.iter().map(|(_, block, _)| *block)),
            },
            &[object, address],
        );
        self.graph.nodes[switch.index()].frame_state = Some(frame_state);

        let mut results = ZoneVec::new_in(self.work);
        let mut case_shapes = ZoneVec::new_in(self.work);
        for (shape, block, entry) in cases {
            self.block = block;
            self.frame.clone_from(&frame);
            self.function.eager_frame_state = None;
            let refined = self.refine(BranchCondition::Shape(shape), true, &[object, address]);
            let flow = match src {
                None => self.build_getter_case(instruction, refined, &entry, dst)?,
                Some(src) => self.build_setter_case(instruction, refined, &entry, src)?,
            };
            if matches!(flow, Flow::Continue) {
                let node = self.frame.slots[dst_slot].node;
                debug_assert!(
                    (0..frame.slots.len()).all(|slot| slot == dst_slot || frame.slots[slot] == self.frame.slots[slot]),
                    "polymorphic accessor cases change no slot but the destination"
                );
                results.push((self.block, node));
                case_shapes.push(self.frame.fresh_shapes.take());
            }
        }
        self.frame = frame;
        self.function.eager_frame_state = None;
        if results.is_empty() {
            return Ok(Some(Flow::Ended));
        }
        let blocks = ZoneVec::from_iter_in(results.iter().map(|(block, _)| *block), self.work);
        self.join_blocks(&blocks);
        let mut values = ZoneVec::with_capacity_in(results.len(), self.work);
        for (block, value) in &results {
            values.push(self.tagged_at_end_of(*block, *value));
        }
        let result = if values.iter().all(|value| *value == values[0]) {
            values[0]
        } else {
            self.add_phi(&values)
        };
        self.frame
            .set_common_fresh_shapes(case_shapes.iter().map(|shapes| shapes.as_slice()));
        self.write(dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// Builds the `GetById` `instruction` for an `object` with the shape of `entry`.
    fn build_getter_case(
        &mut self,
        instruction: &Instruction,
        object: NodeId,
        entry: &CacheEntry,
        dst: Operand,
    ) -> Result<Flow, CompileFailure> {
        if entry.is_data_access() {
            let value = self.load_entry(object, entry);
            self.write(dst, value)?;
            return Ok(Flow::Continue);
        }
        let entries = core::slice::from_ref(entry);
        if let Some(index) = self.inlinable_accessor(entries) {
            let getter = self.check_accessor(object, entries, AccessorPart::Getter);
            if let Some(flow) = self.try_inline_getter_call(index, getter, InlineValue::Node(object), dst)? {
                return Ok(flow);
            }
        }
        if let Some(target) = self.directly_callable_accessor(entries)
            && let Some(inlined_frame_bytes) = self.accessor_inlined_frame_bytes(&[])
        {
            self.check_accessor(object, entries, AccessorPart::Getter);
            let value = self.emit_direct_accessor_call(target, object, &[], dst, inlined_frame_bytes, false);
            self.write(dst, value)?;
            return Ok(Flow::Continue);
        }
        self.build_get_by_id(instruction)
    }

    /// Builds the `PutById` `instruction` for an `object` with the shape of `entry`.
    fn build_setter_case(
        &mut self,
        instruction: &Instruction,
        object: NodeId,
        entry: &CacheEntry,
        src: Operand,
    ) -> Result<Flow, CompileFailure> {
        if entry.is_data_access() {
            let value = self.read(src)?;
            self.store_entry(object, entry, value);
            return Ok(Flow::Continue);
        }
        let entries = core::slice::from_ref(entry);
        if let Some(index) = self.inlinable_accessor(entries) {
            let setter = self.check_accessor(object, entries, AccessorPart::Setter);
            if let Some(flow) = self.try_inline_setter_call(index, setter, InlineValue::Node(object), src)? {
                return Ok(flow);
            }
        }
        if let Some(target) = self.directly_callable_accessor(entries)
            && let Some(inlined_frame_bytes) = self.accessor_inlined_frame_bytes(&[])
        {
            let value = self.read(src)?;
            self.check_accessor(object, entries, AccessorPart::Setter);
            // NB: A setter's result goes where nothing reads it.
            let dst = Operand::from_raw(ACCUMULATOR_REGISTER);
            self.emit_direct_accessor_call(target, object, &[value], dst, inlined_frame_bytes, false);
            return Ok(Flow::Continue);
        }
        self.build_put_by_id(instruction)
    }

    /// Builds `base.property = src` for a property that a prototype holds as
    /// an accessor, as an inlined call of its setter, like
    /// `try_inline_getter()`.
    pub(super) fn try_inline_setter(
        &mut self,
        base: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Some((entries, index)) = self.accessor_call_entries(cache, AccessorPart::Setter) else {
            return Ok(None);
        };
        let (object, setter) = self.check_accessor_call(base, entries, AccessorPart::Setter)?;
        self.try_inline_setter_call(index, setter, InlineValue::Node(object), src)
    }

    /// Builds `dst = base[property]` for a string or symbol key from the
    /// instruction's keyed property cache, like `try_build_get_by_id()`.
    pub(super) fn try_build_get_by_value(
        &mut self,
        dst: Operand,
        base: Operand,
        property: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, key_check)) = self.keyed_cache_entries(cache, property)? else {
            return Ok(false);
        };
        if self.try_build_this_value_getter(dst, base, entries, key_check)?
            || self.try_build_helper_getter(dst, base, entries, key_check)?
        {
            return Ok(true);
        }
        self.build_get(dst, base, entries, key_check)
    }

    /// Builds `base[property] = src` for a string or symbol key from the
    /// instruction's keyed property cache, like `try_build_put_by_id()`.
    pub(super) fn try_build_put_by_value(
        &mut self,
        base: Operand,
        property: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, key_check)) = self.keyed_cache_entries(cache, property)? else {
            return Ok(false);
        };
        self.build_put(base, src, entries, key_check)
    }

    /// The entries of a keyed access's cache for the key in `key`: the key's
    /// own if it is a constant, or those of the only key the cache saw, with
    /// the key check to make (see `check_key()`). Returns nothing for other
    /// keys.
    fn keyed_cache_entries(&mut self, cache: u32, key: Operand) -> Result<Option<KeyedEntries<'a>>, CompileFailure> {
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(None);
        };
        if entries.iter().any(|entry| entry.key.is_none()) {
            return Ok(None);
        }
        let key_of = |entry: &CacheEntry| entry.key.map(|(value, _)| value);
        let key = self.read(key)?;
        let key_value = match self.graph.constant_value(key) {
            Some(bits) => bits,
            None => {
                let first = key_of(&entries[0]);
                if !entries.iter().all(|entry| key_of(entry) == first) || !self.may_speculate(ExitKind::UnexpectedValue)
                {
                    return Ok(None);
                }
                first.expect("every entry has a key")
            }
        };
        let entries = ZoneVec::from_iter_in(
            entries
                .iter()
                .copied()
                .filter(|entry| entry.key.is_some_and(|(value, _)| value == key_value)),
            self.work,
        )
        .into_slice();
        let Some((_, cell)) = entries.first().and_then(|entry| entry.key) else {
            return Ok(None);
        };
        let key_check = self.graph.constant_value(key).is_none().then_some(KeyCheck {
            key,
            expected: key_value,
            cell,
        });
        Ok(Some((entries, key_check)))
    }

    /// Builds `dst = base.#property` from the instruction's property cache.
    pub(super) fn try_build_get_private_by_id(
        &mut self,
        dst: Operand,
        base: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, key_check)) = self.private_cache_entries(cache)? else {
            return Ok(false);
        };
        self.build_get(dst, base, entries, key_check)
    }

    /// Builds `base.#property = src` from the instruction's property cache.
    pub(super) fn try_build_put_private_by_id(
        &mut self,
        base: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some((entries, key_check)) = self.private_cache_entries(cache)? else {
            return Ok(false);
        };
        self.build_put(base, src, entries, key_check)
    }

    /// The entries of a private access's cache, whose key is the private
    /// environment, with the check that it is the running one. Returns
    /// nothing if the cache saw several.
    fn private_cache_entries(&mut self, cache: u32) -> Result<Option<KeyedEntries<'a>>, CompileFailure> {
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(None);
        };
        let Some((expected, cell)) = entries[0].key else {
            return Ok(None);
        };
        if entries.iter().any(|entry| entry.key != entries[0].key) {
            return Ok(None);
        }
        // Inlining an exact function fixes its private environment. A
        // closure check only fixes the shared function data.
        if self.function.inline.as_ref().is_some_and(|call| call.closure.is_none()) {
            return Ok((self.function.executable.private_environment == Some(cell)).then_some((entries, None)));
        }
        if !self.may_speculate(ExitKind::UnexpectedValue) {
            return Ok(None);
        }
        let environment = self.frame_field(FrameField::PrivateEnvironment)?;
        let key = self.emit(Op::BoxCell, &[environment], Some(Repr::Tagged));
        Ok(Some((entries, Some(KeyCheck { key, expected, cell }))))
    }

    /// Checks that a key that is not a constant is the one speculated on.
    fn check_key(&mut self, check: Option<KeyCheck>) {
        let Some(check) = check else {
            return;
        };
        self.embed(check.cell);
        self.emit_checked(
            Op::CheckValue {
                expected: check.expected,
                kind: ExitKind::UnexpectedValue,
            },
            &[check.key],
            None,
        );
    }

    /// Builds `dst = base.property` from cache entries for the property.
    fn build_get(
        &mut self,
        dst: Operand,
        base: Operand,
        entries: &[CacheEntry],
        key_check: Option<KeyCheck>,
    ) -> Result<bool, CompileFailure> {
        // NB: Loads of properties that hold accessors exit, so these are left to the instruction's handling, which
        //     calls their getters, unless the getter is inlined (see `try_inline_getter()`).
        let speculatable = entries.iter().all(|entry| {
            matches!(entry.action, Action::Get { .. } | Action::GetMissing { .. }) && entry.is_data_access()
        });
        if !speculatable || !self.may_speculate(ExitKind::NotObject) || !self.may_speculate(ExitKind::BadShape) {
            return Ok(false);
        }

        self.check_key(key_check);
        let object = self.read(base)?;
        let object = self.check_object(object);
        let result = self
            .translate_entries(object, entries, |builder, entry, object| {
                Some(builder.load_entry(object, entry))
            })
            .expect("every case loads a value");
        self.write(dst, result)?;
        Ok(true)
    }

    /// Builds `base.property = src` from the instruction's property cache,
    /// for existing writable data properties.
    pub(super) fn try_build_put_by_id(
        &mut self,
        base: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(false);
        };
        self.build_put(base, src, entries, None)
    }

    /// Builds `base.property = src` from cache entries for the property.
    fn build_put(
        &mut self,
        base: Operand,
        src: Operand,
        entries: &[CacheEntry],
        key_check: Option<KeyCheck>,
    ) -> Result<bool, CompileFailure> {
        let speculatable = entries
            .iter()
            .all(|entry| matches!(entry.action, Action::Set { .. }) && entry.is_data_access());
        if !speculatable || !self.may_speculate(ExitKind::NotObject) || !self.may_speculate(ExitKind::BadShape) {
            return Ok(false);
        }

        self.check_key(key_check);
        let object = self.read(base)?;
        let value = self.read(src)?;
        let object = self.check_object(object);
        self.translate_entries(object, entries, |builder, entry, object| {
            builder.store_entry(object, entry, value);
            None
        });
        Ok(true)
    }

    /// Stores `value` into the data property of `object` that `entry` sets.
    fn store_entry(&mut self, object: NodeId, entry: &CacheEntry, value: NodeId) {
        let Action::Set { offset, .. } = entry.action else {
            unreachable!("only sets store");
        };
        self.store_named_holding(object, offset, value, entry.property_holds_data);
    }
}
