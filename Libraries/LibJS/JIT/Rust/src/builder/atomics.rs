/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls of the functions of `Atomics` that compiled code runs inline: the
//! accesses of the elements of integer typed arrays, `isLockFree` and `pause`.

use super::Flow;
use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::Repr;
use crate::ir::AtomicsOperation;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::Builtin;
use crate::ir::Comparison;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use crate::ir::value;
use libjs_abi::atomics::LOCK_FREE_SIZES;

/// The functions of `Atomics` that compiled code runs inline on an element of
/// an integer typed array, and what they do to it.
pub const ATOMICS_ACCESSES: [(Builtin, AtomicsOperation); 9] = [
    (Builtin::AtomicsLoad, AtomicsOperation::Load),
    (Builtin::AtomicsStore, AtomicsOperation::Store),
    (Builtin::AtomicsAdd, AtomicsOperation::Add),
    (Builtin::AtomicsSub, AtomicsOperation::Sub),
    (Builtin::AtomicsAnd, AtomicsOperation::And),
    (Builtin::AtomicsOr, AtomicsOperation::Or),
    (Builtin::AtomicsXor, AtomicsOperation::Xor),
    (Builtin::AtomicsExchange, AtomicsOperation::Exchange),
    (Builtin::AtomicsCompareExchange, AtomicsOperation::CompareExchange),
];

/// The element types whose typed arrays compiled code accesses atomically, in
/// the order it tests them: first `Int32Array`, which `Atomics.wait` and
/// `Atomics.notify` take too. Clamped, float and BigInt elements take the slow
/// path, where the builtin throws for the first two.
const ATOMICS_ELEMENTS: [TypedArrayElement; 6] = [
    TypedArrayElement::Int32,
    TypedArrayElement::Uint8,
    TypedArrayElement::Int8,
    TypedArrayElement::Uint16,
    TypedArrayElement::Int16,
    TypedArrayElement::Uint32,
];

impl GraphBuilder<'_, '_> {
    /// Builds `dst = Atomics.<op>(typedArray, index, ...operands)`, a `Call` of
    /// `builtin` (see `start_builtin_call()`), for a typed array of one of
    /// `ATOMICS_ELEMENTS` and an int32 index below its length. The operands of
    /// a store must be int32 values, which is what the store returns; those of
    /// the other operations int32 values or doubles, of which they use the low
    /// bits that ToInt32 gives, as the builtin does with what
    /// ToIntegerOrInfinity gives. Converting these runs no code. Other
    /// operands, receivers and indices out of bounds take the slow path, which
    /// calls the builtin, and so do typed arrays whose data compiled code does
    /// not reach (see `Op::LoadAtomicTypedArrayLength`).
    pub(super) fn build_atomics_access(
        &mut self,
        builtin: Builtin,
        op: AtomicsOperation,
        dst: Operand,
        callee: Operand,
        arguments: &[Operand],
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, mut slow_paths) = self.start_builtin_call(builtin, callee, call_feedback)?;
        let array = self.read(arguments[0])?;
        let index = self.read(arguments[1])?;
        let index = self.int32_or_slow_path(&mut slow_paths, index);
        let mut operands = [None; 2];
        for (operand, argument) in operands.iter_mut().zip(&arguments[2..]) {
            let value = self.read(*argument)?;
            *operand = Some(if op == AtomicsOperation::Store {
                self.int32_or_slow_path(&mut slow_paths, value)
            } else {
                self.int32_of_operand_on_path(&mut slow_paths, value, true, false)
            });
        }
        let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[array], true);
        let address = self.cell_address(object);
        let checked = self.branch_to_slow_path(&mut slow_paths, BranchCondition::TypedArray, &[address], true);
        let length = self.emit(Op::LoadAtomicTypedArrayLength, &[checked], Some(Repr::Int32));
        let offset = self.emit(Op::LoadAtomicTypedArrayDataOffset, &[checked], Some(Repr::Pointer));
        let data = self.emit(Op::TypedArrayDataAddress, &[offset], Some(Repr::Pointer));
        let index = self.branch_to_slow_path(&mut slow_paths, BranchCondition::IndexInBounds, &[index, length], true);
        let kind = self.emit(Op::LoadTypedArrayKind, &[checked], Some(Repr::Int32));
        let mut inputs = [data; 5];
        inputs[1] = index;
        let mut count = 2;
        for operand in operands.iter().flatten() {
            inputs[count] = *operand;
            count += 1;
        }
        inputs[count] = address;
        let inputs = &inputs[..=count];
        let condition = BranchCondition::Int32(Comparison::StrictlyEquals);
        let mut result = None;
        for (case, &element) in ATOMICS_ELEMENTS.iter().enumerate() {
            let expected = self.int32_constant(i32::from(self.typed_array_kind_value(element)));
            // NB: The cases do not take the edges to the next case, which the conversions of the operands sent the
            //     values on that the slow path converts.
            let other = if case + 1 == ATOMICS_ELEMENTS.len() {
                self.branch_to_slow_path(&mut slow_paths, condition, &[kind, expected], true);
                None
            } else {
                let (matched, other) = self.branch_both_ways(condition, &[kind, expected]);
                self.block = matched;
                Some(other)
            };
            let repr = (op != AtomicsOperation::Store).then_some(Repr::Int32);
            let old = self.emit(Op::AtomicsAccess { op, element }, inputs, repr);
            let value = match op {
                AtomicsOperation::Store => operands[0].expect("stores take a value"),
                _ => old,
            };
            let value = if element == TypedArrayElement::Uint32 && op != AtomicsOperation::Store {
                let number = self.emit(Op::Uint32ToFloat64, &[value], Some(Repr::Float64));
                self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged))
            } else {
                self.emit(Op::BoxInt32, &[value], Some(Repr::Tagged))
            };
            match other {
                Some(other) => {
                    self.end_hot_path(&mut slow_paths, &[value]);
                    self.block = other;
                }
                None => result = Some(value),
            }
        }
        let result = self.join_slow_paths(slow_paths, result).expect("calls have a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// Builds `dst = Atomics.isLockFree(size)`, a `Call` of the builtin (see
    /// `start_builtin_call()`), for an int32 size: whether its bit is set in
    /// the mask of lock-free sizes that the builtin tests too. Sizes of 32 and
    /// more, and negative ones, test bit 31, which no size sets. Other
    /// operands take the slow path.
    pub(super) fn build_atomics_is_lock_free(
        &mut self,
        dst: Operand,
        callee: Operand,
        size: Operand,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, mut slow_paths) = self.start_builtin_call(Builtin::AtomicsIsLockFree, callee, call_feedback)?;
        let size = self.read(size)?;
        let size = self.int32_or_slow_path(&mut slow_paths, size);
        const { assert!(LOCK_FREE_SIZES >> 31 == 0) };
        let last_bit = self.int32_constant(31);
        let bit = self.emit(Op::Uint32Min, &[size, last_bit], Some(Repr::Int32));
        let mask = self.int32_constant(LOCK_FREE_SIZES as i32);
        let shifted = self.int32_binary(BinaryOp::RightShift, mask, bit);
        let one = self.int32_constant(1);
        let flag = self.int32_binary(BinaryOp::BitwiseAnd, shifted, one);
        let zero = self.int32_constant(0);
        let is_lock_free = self.emit(
            Op::Int32Compare {
                comparison: Comparison::StrictlyInequals,
            },
            &[flag, zero],
            Some(Repr::Bool),
        );
        let result = self.emit(Op::BoxBool, &[is_lock_free], Some(Repr::Tagged));
        let result = self
            .join_slow_paths(slow_paths, Some(result))
            .expect("calls have a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// Builds `dst = Atomics.pause(...)`, a `Call` of the builtin (see
    /// `start_builtin_call()`), which reads no arguments: the hint that the
    /// code spins in a loop, and `undefined`.
    pub(super) fn build_atomics_pause(
        &mut self,
        dst: Operand,
        callee: Operand,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, slow_paths) = self.start_builtin_call(Builtin::AtomicsPause, callee, call_feedback)?;
        self.emit(Op::SpinLoopHint, &[], None);
        let undefined: NodeId = self.constant(value::UNDEFINED);
        let result = self
            .join_slow_paths(slow_paths, Some(undefined))
            .expect("calls have a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }
}
