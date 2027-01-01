/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Keyed accesses speculated on one elements kind, from the interpreter's
//! keyed feedback: a site that only ever used int32 indices in bounds of
//! packed or holey arrays (or of typed arrays of one kind) checks the kind of
//! the object, checks the index against the element count, and loads or
//! stores the element directly, checking that holey elements have no hole
//! there. Each check exits.

use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::code::Dependency;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use crate::ir::value;
use crate::snapshot::TypedArraySnapshot;
use crate::snapshot::keyed_feedback_bits::DIRECT_INDEXED_GETTER;
use crate::snapshot::keyed_feedback_bits::HOLEY;
use crate::snapshot::keyed_feedback_bits::INT32_INDEX;
use crate::snapshot::keyed_feedback_bits::KEY_KINDS_MASK;
use crate::snapshot::keyed_feedback_bits::OTHER_ELEMENTS;
use crate::snapshot::keyed_feedback_bits::OUT_OF_BOUNDS;
use crate::snapshot::keyed_feedback_bits::PACKED;
use crate::snapshot::keyed_feedback_bits::TYPED_ARRAY_SHIFT;

const PACKED_AND_HOLEY: u32 = PACKED | HOLEY;

/// A typed array with a dynamic bound can wait until after its bounds check to load the
/// data offset. This leaves the length load next to the check for instruction fusion and
/// keeps the data address out of the way of the values needed at the exit.
enum ElementStorage {
    Address(NodeId),
    TypedArray(NodeId),
}

impl ElementStorage {
    fn address(self, builder: &mut GraphBuilder<'_, '_>) -> NodeId {
        match self {
            Self::Address(address) => address,
            Self::TypedArray(view) => {
                let offset = builder.emit(Op::LoadTypedArrayDataOffset, &[view], Some(Repr::Pointer));
                builder.emit(Op::TypedArrayDataAddress, &[offset], Some(Repr::Pointer))
            }
        }
    }
}

impl GraphBuilder<'_, '_> {
    /// The bits of the keyed feedback of `instruction`, if it has a slot.
    pub(super) fn keyed_feedback_bits(&self, instruction: &Instruction) -> Option<u32> {
        let slot = instruction.feedback_slots().keyed?;
        Some(
            self.snapshot[self.function.executable.feedback.keyed]
                .get(usize::from(slot))?
                .bits,
        )
    }

    /// The typed array element kinds keyed feedback `bits` saw.
    pub(super) fn typed_array_elements_seen(&self, bits: u32) -> impl Iterator<Item = TypedArrayElement> + '_ {
        TypedArrayElement::ALL.into_iter().filter(move |element| {
            bits & (1 << (TYPED_ARRAY_SHIFT + u32::from(self.typed_array_kind_value(*element)))) != 0
        })
    }

    /// Loads can take shared storage. Keep the same check as for a store
    /// at sites that have only seen writable elements.
    pub(super) fn load_kind(&self, instruction: &Instruction, kind: ElementsKind) -> ElementsKind {
        if self
            .keyed_feedback_bits(instruction)
            .is_some_and(|bits| bits & crate::snapshot::keyed_feedback_bits::SHARED_ELEMENTS != 0)
        {
            kind.including_shared()
        } else {
            kind
        }
    }

    /// The elements kind the keyed feedback of `instruction` saw, if it saw
    /// only int32 indices in bounds of one kind.
    fn speculated_elements_kind(&self, instruction: &Instruction) -> Option<ElementsKind> {
        let bits = self.keyed_feedback_bits(instruction)?;
        if bits & KEY_KINDS_MASK != INT32_INDEX || bits & (OTHER_ELEMENTS | OUT_OF_BOUNDS | DIRECT_INDEXED_GETTER) != 0
        {
            return None;
        }
        let mut typed_arrays = self.typed_array_elements_seen(bits);
        let (first_typed_array, more_typed_arrays) = (typed_arrays.next(), typed_arrays.next().is_some());
        let kind = match (bits & (PACKED | HOLEY), first_typed_array, more_typed_arrays) {
            (PACKED, None, _) => ElementsKind::Packed,
            // NB: Holey accesses take packed elements too.
            (HOLEY | PACKED_AND_HOLEY, None, _) => ElementsKind::Holey,
            (0, Some(element), false) => ElementsKind::TypedArray(element),
            _ => return None,
        };
        let gates = [ExitKind::BadElements, ExitKind::OutOfBounds, ExitKind::NotInt32];
        gates.into_iter().all(|kind| self.may_speculate(kind)).then_some(kind)
    }

    pub(super) fn typed_array_kind_value(&self, element: TypedArrayElement) -> u8 {
        let layout = &self.runtime.layout;
        match element {
            TypedArrayElement::Uint8 => layout.typed_array_kind_uint8,
            TypedArrayElement::Uint8Clamped => layout.typed_array_kind_uint8_clamped,
            TypedArrayElement::Int8 => layout.typed_array_kind_int8,
            TypedArrayElement::Uint16 => layout.typed_array_kind_uint16,
            TypedArrayElement::Int16 => layout.typed_array_kind_int16,
            TypedArrayElement::Int32 => layout.typed_array_kind_int32,
            TypedArrayElement::Uint32 => layout.typed_array_kind_uint32,
            TypedArrayElement::Float32 => layout.typed_array_kind_float32,
            TypedArrayElement::Float64 => layout.typed_array_kind_float64,
        }
    }

    /// The storage of the elements of `kind` of the object at `address`,
    /// which element accesses take as their input 0, and the bound an index
    /// into them must be below. Packed and holey elements are accessed
    /// through the object, and must be below the array-like size and the
    /// capacity of their storage (which holey elements may have less of), so
    /// below the smaller of the two. Typed arrays are accessed through their
    /// storage offset, and must be below their length.
    ///
    /// Typed arrays known to have a fixed length use it as a constant once
    /// their storage offset is checked to be valid, which exits, so only
    /// where the elements kind may be speculated on. Accesses take the
    /// checked offset: with a constant index, the bounds check folds away,
    /// and the check of the offset is all that keeps them behind it.
    ///
    /// Where the snapshot knows the storage offset too, the code depends on
    /// it staying as it is, and loads and checks nothing. All views of the
    /// start of a buffer then share one data address.
    pub(super) fn element_storage_and_bound(&mut self, kind: ElementsKind, address: NodeId) -> (NodeId, NodeId) {
        let (storage, bound) = self.element_bound(kind, address);
        (storage.address(self), bound)
    }

    fn element_bound(&mut self, kind: ElementsKind, address: NodeId) -> (ElementStorage, NodeId) {
        let count = |builder: &mut Self, op| builder.emit(op, &[address], Some(Repr::Int32));
        match kind {
            ElementsKind::Packed | ElementsKind::Holey | ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared => {
                let length = count(self, Op::LoadElementsLength);
                let capacity = count(self, Op::LoadElementsCapacity);
                let bound = self.emit(Op::Uint32Min, &[length, capacity], Some(Repr::Int32));
                (ElementStorage::Address(address), bound)
            }
            ElementsKind::TypedArray(_) => {
                let fixed_length = self
                    .typed_array_constant_at(address)
                    .and_then(|array| array.fixed_length);
                let data = |builder: &mut Self, offset| {
                    builder.emit(Op::TypedArrayDataAddress, &[offset], Some(Repr::Pointer))
                };
                let storage = self.typed_array_constant_at(address).and_then(|array| array.storage);
                match fixed_length {
                    Some(length)
                        if i32::try_from(length).is_ok()
                            && self.may_speculate(ExitKind::OutOfBounds)
                            && let Some((array, offset)) = storage =>
                    {
                        self.assume(Dependency::TypedArrayStorage { array, offset });
                        let offset = self.graph.typed_constant(offset, Repr::Pointer);
                        let data = data(self, offset);
                        self.constant_storage_owners.insert(data, address);
                        (ElementStorage::Address(data), self.int32_constant(length as i32))
                    }
                    Some(length) if i32::try_from(length).is_ok() && self.may_speculate(ExitKind::OutOfBounds) => {
                        let offset = self.emit(Op::LoadTypedArrayDataOffset, &[address], Some(Repr::Pointer));
                        let offset = self.emit_checked(Op::CheckTypedArrayStorage, &[offset], Some(Repr::Pointer));
                        (
                            ElementStorage::Address(data(self, offset)),
                            self.int32_constant(length as i32),
                        )
                    }
                    _ => (
                        ElementStorage::TypedArray(address),
                        count(self, Op::LoadTypedArrayLength),
                    ),
                }
            }
        }
    }

    /// The typed array at `address`, if the address is that of a typed array constant, refined or not.
    fn typed_array_constant_at(&self, address: NodeId) -> Option<TypedArraySnapshot> {
        let node = self.graph.node(address);
        let address = match node.op {
            Op::CellAddress => self.graph.cell_address_of(self.graph.constant_value(node.inputs[0])?),
            Op::Constant(address) => address,
            _ => return None,
        };
        self.graph
            .typed_array_constants
            .iter()
            .find(|(bits, _)| self.graph.cell_address_of(*bits) == address)
            .map(|(_, array)| *array)
    }

    /// The inputs of an access of the elements of `kind` with the `storage`
    /// that `element_storage_and_bound()` gave, at `index` (and of `value`,
    /// for a store). Accesses of typed arrays take the address of the typed
    /// array last: their storage is a bare address into the cage, which
    /// passes may compute long before the access (out of a loop, say), and
    /// which keeps nothing alive.
    fn element_access_inputs(
        &self,
        kind: ElementsKind,
        storage: NodeId,
        index: NodeId,
        value: Option<NodeId>,
    ) -> ([NodeId; 4], usize) {
        let mut inputs = [storage, index, index, index];
        let mut count = 2;
        if let Some(value) = value {
            inputs[count] = value;
            count += 1;
        }
        if let ElementsKind::TypedArray(_) = kind {
            let data = self.graph.node(storage);
            assert_eq!(
                data.op,
                Op::TypedArrayDataAddress,
                "typed arrays are accessed at their data address"
            );
            inputs[count] = if let Some(address) = self.constant_storage_owners.get(&storage) {
                *address
            } else {
                let mut offset = self.graph.node(data.inputs[0]);
                if offset.op == Op::CheckTypedArrayStorage {
                    offset = self.graph.node(offset.inputs[0]);
                }
                assert_eq!(
                    offset.op,
                    Op::LoadTypedArrayDataOffset,
                    "a data address is that of a storage offset"
                );
                offset.inputs[0]
            };
            count += 1;
        }
        (inputs, count)
    }

    /// The element at `index` of the elements of `kind` with the `storage`
    /// that `element_storage_and_bound()` gave, with doubles boxed.
    pub(super) fn load_element(&mut self, kind: ElementsKind, storage: NodeId, index: NodeId) -> NodeId {
        let (inputs, count) = self.element_access_inputs(kind, storage, index, None);
        let inputs = &inputs[..count];
        // OPTIMIZATION: A Uint32 element is read as its bits and converted, so that the uses that only want the bits
        //               back (bitwise operations, stores to integer typed arrays) take them without the double.
        if kind == ElementsKind::TypedArray(TypedArrayElement::Uint32) {
            let bits = ElementsKind::TypedArray(TypedArrayElement::Int32);
            let element = self.emit(Op::LoadElementAt { kind: bits }, inputs, Some(Repr::Int32));
            let number = self.emit(Op::Uint32ToFloat64, &[element], Some(Repr::Float64));
            return self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged));
        }
        let element = self.emit(Op::LoadElementAt { kind }, inputs, Some(kind.loaded_repr()));
        match kind.loaded_repr() {
            Repr::Float64 => self.emit(Op::BoxFloat64, &[element], Some(Repr::Tagged)),
            _ => element,
        }
    }

    /// Stores `value` at the checked `index` of the elements of `kind` with
    /// the `storage` that `element_storage_and_bound()` gave.
    pub(super) fn store_element(&mut self, kind: ElementsKind, storage: NodeId, index: NodeId, value: NodeId) {
        let (inputs, count) = self.element_access_inputs(kind, storage, index, Some(value));
        self.emit(Op::StoreElementAt { kind }, &inputs[..count], None);
    }

    /// The storage of the checked object (see
    /// `element_storage_and_bound()`) and the checked index of an element
    /// access of `kind`: the object has elements of `kind`, and the index is
    /// in their bounds.
    fn element_access(
        &mut self,
        kind: ElementsKind,
        base: Operand,
        property: Operand,
    ) -> Result<(NodeId, NodeId), CompileFailure> {
        let object = self.read(base)?;
        let index = self.read_value(property)?;
        let index = self.int32(index);
        let address = self.cell_address(object);
        let object = self.emit_checked(Op::CheckElements { kind }, &[object, address], None);
        let address = self.cell_address(object);
        let (storage, bound) = self.element_bound(kind, address);
        let index = self.emit_checked(Op::CheckBounds, &[index, bound], Some(Repr::Int32));
        Ok((storage.address(self), index))
    }

    /// For `if (index in object) ... object[index]`, use the load's feedback to guard
    /// both operations. A failed check resumes at `in`, before looking up the property
    /// or converting the key.
    pub(super) fn try_build_element_presence(
        &mut self,
        dst: Operand,
        index: Operand,
        object: Operand,
    ) -> Result<bool, CompileFailure> {
        let [branch, load, ..] = &self.function.instructions[self.function.instruction_index + 1..] else {
            return Ok(false);
        };
        if !matches!(branch.instruction, Instruction::JumpFalse { condition, .. }
            if condition == dst)
            || !matches!(load.instruction, Instruction::GetByValue { base, property, .. }
                if base == object && property == index)
        {
            return Ok(false);
        }
        let Some(kind @ (ElementsKind::Packed | ElementsKind::Holey)) =
            self.speculated_elements_kind(&load.instruction)
        else {
            return Ok(false);
        };
        let (address, index) = self.element_access(self.load_kind(&load.instruction, kind), object, index)?;
        let mut present = self.constant(value::TRUE);
        if kind == ElementsKind::Holey {
            // A hole is absent only if the prototype chain supplies no element.
            let element = self.load_element(kind, address, index);
            let empty = self.constant(value::EMPTY);
            let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
            self.exit_instead_of_slow_path(&mut slow_paths);
            let (found, hole) =
                self.branch_with_cold_side(BranchCondition::TaggedEquals { equal: true }, &[element, empty], false);
            self.block = hole;
            self.branch_if_elements_may_be_inherited(&mut slow_paths, address);
            let absent = self.constant(value::FALSE);
            self.end_hot_path(&mut slow_paths, &[absent]);
            self.block = found;
            present = self.join_slow_paths(slow_paths, Some(present)).expect("In has a value");
        }
        self.write(dst, present)?;
        Ok(true)
    }

    /// Builds `dst = base[property]` as an element load, if the keyed
    /// feedback speculates on one elements kind. Returns false, having built
    /// nothing, otherwise.
    pub(super) fn try_build_element_load(
        &mut self,
        instruction: &Instruction,
        dst: Operand,
        base: Operand,
        property: Operand,
    ) -> Result<bool, CompileFailure> {
        // A host object's indexed getter has no ordinary indexed storage. Try its own bounds and class
        // checks before falling back to a probe with a slow path at sites that have missed.
        if let Some(bits) = self.keyed_feedback_bits(instruction)
            && bits == INT32_INDEX | DIRECT_INDEXED_GETTER
            && self.may_speculate(ExitKind::SlowPath)
            && self.may_speculate(ExitKind::NotInt32)
        {
            let object = self.read(base)?;
            let index = self.read_value(property)?;
            let index = self.int32(index);
            let probe = Op::ProbeDirectIndexedGetter { reads_past_end: false };
            let value = self.emit(probe, &[object, index], Some(Repr::Tagged));
            let value = self.exit_if_empty(value, ExitKind::SlowPath);
            self.write(dst, value)?;
            return Ok(true);
        }
        let Some(kind) = self.speculated_elements_kind(instruction) else {
            return Ok(false);
        };
        let (storage, index) = self.element_access(self.load_kind(instruction, kind), base, property)?;
        let mut value = self.load_element(kind, storage, index);
        if kind == ElementsKind::Holey {
            value = self.emit_checked(Op::CheckNotHole, &[value], Some(Repr::Tagged));
        }
        self.write(dst, value)?;
        Ok(true)
    }

    /// Builds `base[property] = src` as an element store, if the keyed
    /// feedback speculates on one elements kind. Typed arrays check and
    /// convert numeric values. Returns false, having built nothing, otherwise.
    pub(super) fn try_build_element_store(
        &mut self,
        instruction: &Instruction,
        base: Operand,
        property: Operand,
        src: Operand,
    ) -> Result<bool, CompileFailure> {
        let Some(kind) = self.speculated_elements_kind(instruction) else {
            return Ok(false);
        };
        // The general store can copy shared buffers without exiting.
        // An inlined literal may already have its own storage even
        // though the interpreter saw a shared buffer.
        if self.load_kind(instruction, kind) != kind
            && !self
                .peek(base)
                .is_some_and(|base| matches!(self.graph.node(base.node).op, Op::AllocateArray { shared: None, .. }))
        {
            return Ok(false);
        }
        let value = self.read_value(src)?;
        let value = match (kind.stored_repr(), self.graph.node(value).repr) {
            (Repr::Int32, Some(Repr::Int32)) => value,
            (Repr::Float64, Some(Repr::Int32)) => self.emit(Op::Int32ToFloat64, &[value], Some(Repr::Float64)),
            (Repr::Int32, _) if self.may_speculate(ExitKind::BadType) => {
                let number = self.number(value);
                let conversion = if kind == ElementsKind::TypedArray(TypedArrayElement::Uint8Clamped) {
                    Op::Float64ToUint8Clamped
                } else {
                    Op::Float64ToInt32
                };
                self.emit(conversion, &[number], Some(Repr::Int32))
            }
            (Repr::Float64, _) if self.may_speculate(ExitKind::BadType) => self.number(value),
            (Repr::Tagged, _) => self.tagged(value),
            _ => return Ok(false),
        };
        let (storage, index) = self.element_access(kind, base, property)?;
        // NB: Holes are filled by the slow path.
        if kind == ElementsKind::Holey {
            let old = self.emit(Op::LoadElementAt { kind }, &[storage, index], Some(Repr::Tagged));
            self.emit_checked(Op::CheckNotHole, &[old], Some(Repr::Tagged));
        }
        self.store_element(kind, storage, index, value);
        Ok(true)
    }
}
