/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Arithmetic, comparison and update instructions, built as IR from the
//! interpreter's arithmetic feedback.
//!
//! An instruction whose operands were only ever int32 values (and whose
//! results always fit) is built as int32 nodes: its operands are checked to
//! be int32 values once (unless they already are unboxed int32 values), and
//! the operation itself exits where the result does not fit. Frame slots
//! then hold the unboxed int32 result, so the next int32 operation uses it
//! as it is; readers that need a tagged value box it. Comparisons that jump
//! branch on the raw comparison result.
//!
//! The interpreter boxes doubles that are integers as int32 values, so
//! feedback says int32 as well where floating point data was integral so far,
//! like the zeros and ones of an identity matrix. An operation on a value
//! that the graph knows to come from floating point data takes the doubles
//! instead: that needs no conversions, and no exit once the data changes.
//!
//! Instructions that only saw numbers, including doubles, check their operands
//! once and operate on unboxed doubles. Bitwise operations convert those to
//! int32 values. These checks let representation selection unbox loop phis,
//! and allow check elimination and loop invariant code motion to share them.
//!
//! Other instructions take one path per kind of operands their feedback
//! saw: int32 values, numbers (as doubles) and strings. A path starts with
//! branches on the kinds of the operands, whose refinements its plain int32,
//! double and string nodes take. Operands of other kinds go on to the next
//! path, and from the last one to the instruction's slow path, in a cold
//! block. The paths join with the instruction's values. An instruction
//! whose feedback saw none of those kinds runs as a generic node.

use super::Flow;
use super::GenericInfo;
use super::GraphBuilder;
use super::checks::SlowPaths;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Label;
use crate::bytecode::Operand;
use crate::bytecode::SlotKind;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::Float64UnaryOp;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypeofKind;
use crate::ir::value;
use crate::snapshot::arith_feedback;
use ak::ZoneVec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Minus,
    BitwiseNot,
    ToInt32,
}

/// Whether an update instruction adds or subtracts one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOp {
    Increment,
    Decrement,
}

impl UpdateOp {
    /// The operation that applies the update with an operand of one.
    fn binary_op(self) -> BinaryOp {
        match self {
            UpdateOp::Increment => BinaryOp::Add,
            UpdateOp::Decrement => BinaryOp::Sub,
        }
    }
}

/// An operand of an operation: a frame slot, or an int32 immediate from
/// the instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationInput {
    Operand(Operand),
    Int32(i32),
}

/// What a comparison does with its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Writes it to the operand, as a boolean.
    Value(Operand),
    /// Jumps to the first label if it is true, and to the second otherwise.
    Jump(Label, Label),
}

/// What an arithmetic, comparison or update instruction computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// `dst = lhs op rhs`.
    Binary {
        op: BinaryOp,
        dst: Operand,
        lhs: OperationInput,
        rhs: OperationInput,
    },
    /// `dst = op src`.
    Unary { op: UnaryOp, dst: Operand, src: Operand },
    /// `src = src ± 1`, and for the postfix forms first `old_value =
    /// ToNumeric(src)`.
    Update {
        op: UpdateOp,
        src: Operand,
        old_value: Option<Operand>,
    },
    /// `lhs comparison rhs`.
    Compare {
        comparison: Comparison,
        lhs: Operand,
        rhs: OperationInput,
        outcome: Outcome,
    },
}

impl Operation {
    /// The operation of an instruction, if it is one.
    pub fn of(instruction: &Instruction) -> Option<Self> {
        use Comparison as C;
        use Instruction as I;
        use OperationInput::Int32;
        use OperationInput::Operand as Slot;
        let binary = |op, dst, lhs, rhs| Some(Operation::Binary { op, dst, lhs, rhs });
        let compare = |comparison, lhs, rhs, outcome| {
            Some(Operation::Compare {
                comparison,
                lhs,
                rhs,
                outcome,
            })
        };
        macro_rules! compare_jumps {
            ($($comparison:ident: $slots:ident, $loop_slots:ident, $int32:ident, $loop_int32:ident;)*) => {
                match *instruction {
                    $(
                        I::$slots { lhs, rhs, true_target, false_target, .. }
                        | I::$loop_slots { lhs, rhs, true_target, false_target, .. } => {
                            return compare(C::$comparison, lhs, Slot(rhs), Outcome::Jump(true_target, false_target));
                        }
                        I::$int32 { lhs, rhs, true_target, false_target, .. }
                        | I::$loop_int32 { lhs, rhs, true_target, false_target, .. } => {
                            return compare(C::$comparison, lhs, Int32(rhs), Outcome::Jump(true_target, false_target));
                        }
                    )*
                    _ => {}
                }
            };
        }
        compare_jumps! {
            LessThan: JumpLessThan, JumpLessThanLoop, JumpLessThanRhsInt32, JumpLessThanLoopRhsInt32;
            LessThanEquals: JumpLessThanEquals, JumpLessThanEqualsLoop, JumpLessThanEqualsRhsInt32,
                JumpLessThanEqualsLoopRhsInt32;
            GreaterThan: JumpGreaterThan, JumpGreaterThanLoop, JumpGreaterThanRhsInt32, JumpGreaterThanLoopRhsInt32;
            GreaterThanEquals: JumpGreaterThanEquals, JumpGreaterThanEqualsLoop, JumpGreaterThanEqualsRhsInt32,
                JumpGreaterThanEqualsLoopRhsInt32;
            StrictlyEquals: JumpStrictlyEquals, JumpStrictlyEqualsLoop, JumpStrictlyEqualsRhsInt32,
                JumpStrictlyEqualsLoopRhsInt32;
            LooselyEquals: JumpLooselyEquals, JumpLooselyEqualsLoop, JumpLooselyEqualsRhsInt32,
                JumpLooselyEqualsLoopRhsInt32;
        }
        macro_rules! compares {
            ($($comparison:ident: $slots:ident, $int32:ident;)*) => {
                match *instruction {
                    $(
                        I::$slots { dst, lhs, rhs, .. } => {
                            return compare(C::$comparison, lhs, Slot(rhs), Outcome::Value(dst));
                        }
                        I::$int32 { dst, lhs, rhs, .. } => {
                            return compare(C::$comparison, lhs, Int32(rhs), Outcome::Value(dst));
                        }
                    )*
                    _ => {}
                }
            };
        }
        compares! {
            LessThan: LessThan, LessThanRhsInt32;
            LessThanEquals: LessThanEquals, LessThanEqualsRhsInt32;
            GreaterThan: GreaterThan, GreaterThanRhsInt32;
            GreaterThanEquals: GreaterThanEquals, GreaterThanEqualsRhsInt32;
            StrictlyEquals: StrictlyEquals, StrictlyEqualsRhsInt32;
            StrictlyInequals: StrictlyInequals, StrictlyInequalsRhsInt32;
            LooselyEquals: LooselyEquals, LooselyEqualsRhsInt32;
            LooselyInequals: LooselyInequals, LooselyInequalsRhsInt32;
        }
        let unary = |op, dst, src| Some(Operation::Unary { op, dst, src });
        let update = |op, src, old_value| Some(Operation::Update { op, src, old_value });
        match *instruction {
            I::Add { dst, lhs, rhs, .. } => binary(BinaryOp::Add, dst, Slot(lhs), Slot(rhs)),
            I::AddLhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Add, dst, Int32(lhs), Slot(rhs)),
            I::AddRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Add, dst, Slot(lhs), Int32(rhs)),
            I::Sub { dst, lhs, rhs, .. } => binary(BinaryOp::Sub, dst, Slot(lhs), Slot(rhs)),
            I::SubRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Sub, dst, Slot(lhs), Int32(rhs)),
            I::Mul { dst, lhs, rhs, .. } => binary(BinaryOp::Mul, dst, Slot(lhs), Slot(rhs)),
            I::MulRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Mul, dst, Slot(lhs), Int32(rhs)),
            I::Div { dst, lhs, rhs, .. } => binary(BinaryOp::Div, dst, Slot(lhs), Slot(rhs)),
            I::DivRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Div, dst, Slot(lhs), Int32(rhs)),
            I::Mod { dst, lhs, rhs, .. } => binary(BinaryOp::Mod, dst, Slot(lhs), Slot(rhs)),
            I::ModRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::Mod, dst, Slot(lhs), Int32(rhs)),
            I::BitwiseAnd { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseAnd, dst, Slot(lhs), Slot(rhs)),
            I::BitwiseAndRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseAnd, dst, Slot(lhs), Int32(rhs)),
            I::BitwiseOr { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseOr, dst, Slot(lhs), Slot(rhs)),
            I::BitwiseOrRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseOr, dst, Slot(lhs), Int32(rhs)),
            I::BitwiseXor { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseXor, dst, Slot(lhs), Slot(rhs)),
            I::BitwiseXorRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::BitwiseXor, dst, Slot(lhs), Int32(rhs)),
            I::LeftShift { dst, lhs, rhs, .. } => binary(BinaryOp::LeftShift, dst, Slot(lhs), Slot(rhs)),
            I::LeftShiftRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::LeftShift, dst, Slot(lhs), Int32(rhs)),
            I::RightShift { dst, lhs, rhs, .. } => binary(BinaryOp::RightShift, dst, Slot(lhs), Slot(rhs)),
            I::RightShiftRhsInt32 { dst, lhs, rhs, .. } => binary(BinaryOp::RightShift, dst, Slot(lhs), Int32(rhs)),
            I::UnsignedRightShift { dst, lhs, rhs, .. } => {
                binary(BinaryOp::UnsignedRightShift, dst, Slot(lhs), Slot(rhs))
            }
            I::UnsignedRightShiftRhsInt32 { dst, lhs, rhs, .. } => {
                binary(BinaryOp::UnsignedRightShift, dst, Slot(lhs), Int32(rhs))
            }
            I::UnaryPlus { dst, src, .. } => unary(UnaryOp::Plus, dst, src),
            I::UnaryMinus { dst, src, .. } => unary(UnaryOp::Minus, dst, src),
            I::BitwiseNot { dst, src, .. } => unary(UnaryOp::BitwiseNot, dst, src),
            I::ToInt32 { dst, value, .. } => unary(UnaryOp::ToInt32, dst, value),
            I::Increment { dst, .. } => update(UpdateOp::Increment, dst, None),
            I::Decrement { dst, .. } => update(UpdateOp::Decrement, dst, None),
            I::PostfixIncrement { dst, src, .. } => update(UpdateOp::Increment, src, Some(dst)),
            I::PostfixDecrement { dst, src, .. } => update(UpdateOp::Decrement, src, Some(dst)),
            _ => None,
        }
    }
}

impl<'a> GraphBuilder<'a, '_> {
    /// A short-circuiting builtin like Array.prototype.every may have returned from the first
    /// iteration on every call so far. Still build the loop counter update with int32 checks.
    pub(super) fn is_builtin_counter_update(&self, instruction: &Instruction) -> bool {
        self.function.executable.builtin
            && matches!(
                instruction,
                Instruction::Increment { .. } | Instruction::Decrement { .. }
            )
    }

    /// The arithmetic feedback of the instruction being built.
    fn arith_feedback(&self, instruction: &Instruction) -> Option<u8> {
        let slot = instruction.feedback_slots().arith?;
        self.snapshot[self.function.executable.feedback.arith]
            .get(usize::from(slot))
            .copied()
    }

    /// Returns `None` if the operation needs paths for what its feedback did not see.
    fn try_build_speculatively(
        &mut self,
        instruction: &Instruction,
        operation: Operation,
    ) -> Result<Option<Flow>, CompileFailure> {
        if let Some(flow) = self.try_build_int32(instruction, operation)? {
            return Ok(Some(flow));
        }
        if let Some(flow) = self.try_build_number(instruction, operation)? {
            return Ok(Some(flow));
        }
        if let Operation::Compare {
            comparison,
            lhs,
            rhs: OperationInput::Operand(rhs),
            outcome,
        } = operation
        {
            if let Some(flow) = self.try_build_typeof_comparison(comparison, lhs, rhs, outcome)? {
                return Ok(Some(flow));
            }
            return self.try_build_equality_without_slow_path(instruction, comparison, lhs, rhs, outcome);
        }
        Ok(None)
    }

    pub(super) fn build_strict_equality(&mut self, instruction: &Instruction) -> Result<Flow, CompileFailure> {
        let operation = Operation::of(instruction).expect("strict equality is an operation");
        if let Some(flow) = self.try_build_speculatively(instruction, operation)? {
            return Ok(flow);
        }
        let Operation::Compare {
            comparison,
            lhs,
            rhs,
            outcome,
        } = operation
        else {
            unreachable!("strict equality is a comparison")
        };
        let feedback = self.arith_feedback(instruction).unwrap_or(0);
        let (lhs, rhs) = (self.read_value(lhs)?, self.read_input(rhs)?);
        // NB: Operands that are known to be int32 values need no feedback.
        if let (Some(lhs), Some(rhs)) = (self.int32_value_of(lhs), self.int32_value_of(rhs)) {
            let result = self.emit(Op::Int32Compare { comparison }, &[lhs, rhs], Some(Repr::Bool));
            return self.finish_comparison(result, outcome);
        }
        let result = match self.build_comparison_paths(comparison, lhs, rhs, feedback, Repr::Bool)? {
            Some(paths) => self.join_hot_paths(paths).expect("comparisons have one value"),
            None => self.call_strictly_equals(comparison, lhs, rhs),
        };
        self.finish_comparison(result, outcome)
    }

    fn call_strictly_equals(&mut self, comparison: Comparison, lhs: NodeId, rhs: NodeId) -> NodeId {
        let equal = comparison == Comparison::StrictlyEquals;
        let (lhs, rhs) = (self.tagged(lhs), self.tagged(rhs));
        self.emit(Op::StrictlyEquals { equal }, &[lhs, rhs], Some(Repr::Bool))
    }

    /// Builds `dst = lhs ** rhs`. Squares of numbers multiply, as `exp_double()` of the runtime does, where feedback only
    /// saw numbers. Everything else takes the slow path, which converts an object only once.
    pub(super) fn build_exp_rhs_int32(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
        dst: Operand,
        lhs: Operand,
        rhs: i32,
    ) -> Result<Flow, CompileFailure> {
        if rhs == 2 {
            let square = Operation::Binary {
                op: BinaryOp::Mul,
                dst,
                lhs: OperationInput::Operand(lhs),
                rhs: OperationInput::Operand(lhs),
            };
            if let Some(flow) = self.try_build_speculatively(instruction, square)? {
                return Ok(flow);
            }
        }
        self.build_generic(instruction, info)
    }

    /// Builds an arithmetic, relational, loose equality or update instruction.
    pub(super) fn build_operation(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
        operation: Operation,
    ) -> Result<Flow, CompileFailure> {
        if let Some(flow) = self.try_build_speculatively(instruction, operation)? {
            return Ok(flow);
        }
        let feedback = self.arith_feedback(instruction).unwrap_or(0);
        // NB: The slow paths of arithmetic that only ever saw numbers make
        //     numbers too, which join the other paths' numbers as such.
        let numbers = feedback & arith_feedback::NON_NUMERIC == 0 && self.may_speculate(ExitKind::BadType);
        match operation {
            Operation::Binary { op, dst, lhs, rhs } => {
                let (lhs, rhs) = (self.read_input(lhs)?, self.read_input(rhs)?);
                let Some(paths) = self.build_binary_paths(op, lhs, rhs, feedback)? else {
                    return self.build_generic(instruction, info);
                };
                let numbers = numbers && !op.is_bitwise();
                let [result] = self.join_hot_paths_with(paths, |builder, outputs| {
                    builder.slow_path_numbers(numbers, outputs, &[dst]);
                })[..] else {
                    unreachable!("binary operations have one value")
                };
                self.write(dst, result)?;
            }
            Operation::Unary { op, dst, src } => {
                let value = self.read_value(src)?;
                let Some(paths) = self.build_unary_paths(op, value, feedback)? else {
                    return self.build_generic(instruction, info);
                };
                let numbers = numbers && matches!(op, UnaryOp::Plus | UnaryOp::Minus);
                let [result] = self.join_hot_paths_with(paths, |builder, outputs| {
                    builder.slow_path_numbers(numbers, outputs, &[dst]);
                })[..] else {
                    unreachable!("unary operations have one value")
                };
                self.write(dst, result)?;
            }
            Operation::Update { op, src, old_value } => {
                let value = self.read_value(src)?;
                let Some(paths) = self.build_update_paths(op, value, old_value.is_some(), feedback)? else {
                    return self.build_generic(instruction, info);
                };
                let destinations = match old_value {
                    Some(old_value) => &[old_value, src][..],
                    None => &[src][..],
                };
                let values = self.join_hot_paths_with(paths, |builder, outputs| {
                    builder.slow_path_numbers(numbers, outputs, destinations);
                });
                match (values, old_value) {
                    ([new_value], None) => self.write(src, *new_value)?,
                    ([old, new_value], Some(dst)) => {
                        self.write(dst, *old)?;
                        self.write(src, *new_value)?;
                    }
                    _ => unreachable!("updates have one value, and postfix ones the old value too"),
                }
            }
            Operation::Compare {
                comparison,
                lhs,
                rhs,
                outcome,
            } => {
                let (lhs, rhs) = (self.read_value(lhs)?, self.read_input(rhs)?);
                // NB: A comparison's slow path makes a boolean, a jump's the
                //     pc it jumps to.
                let slow_repr = match outcome {
                    Outcome::Value(_) => Repr::Tagged,
                    Outcome::Jump(..) => Repr::Int32,
                };
                let Some(paths) = self.build_comparison_paths(comparison, lhs, rhs, feedback, slow_repr)? else {
                    return self.build_generic(instruction, info);
                };
                let result = match outcome {
                    Outcome::Value(_) => {
                        let [result] = self.join_hot_paths_with(paths, |builder, outputs| {
                            let truth = builder.constant(value::TRUE);
                            outputs[0] =
                                builder.emit(Op::TaggedEquals { equal: true }, &[outputs[0], truth], Some(Repr::Bool));
                        })[..] else {
                            unreachable!("comparisons have one value")
                        };
                        result
                    }
                    Outcome::Jump(true_target, _) => {
                        let [result] = self.join_hot_paths_with(paths, |builder, outputs| {
                            let true_pc = builder.int32_constant(true_target.0.cast_signed());
                            outputs[0] = builder.emit(
                                Op::Int32Compare {
                                    comparison: Comparison::StrictlyEquals,
                                },
                                &[outputs[0], true_pc],
                                Some(Repr::Bool),
                            );
                        })[..] else {
                            unreachable!("comparisons have one value")
                        };
                        result
                    }
                };
                return self.finish_comparison(result, outcome);
            }
        }
        Ok(Flow::Continue)
    }

    /// The values the slow path of an arithmetic instruction writes to
    /// `destinations`, `outputs`, as the numbers its other paths make
    /// (boxed doubles) if `numbers`: the code exits after the instruction
    /// where they are no numbers (like bigints).
    fn slow_path_numbers(&mut self, numbers: bool, outputs: &mut ZoneVec<'a, NodeId>, destinations: &[Operand]) {
        if !numbers {
            return;
        }
        // NB: The exit continues after the instruction, which wrote the
        //     outputs.
        let frame = self.frame.clone();
        for (destination, output) in destinations.iter().zip(outputs.iter()) {
            self.write(*destination, *output)
                .expect("the instruction's destinations are in the frame");
        }
        let frame_state = self.resume_after_frame_state(Operand::INVALID);
        self.frame = frame;
        for output in outputs.iter_mut() {
            let number = self.emit(Op::CheckNumber, &[*output], Some(Repr::Float64));
            self.graph.nodes[number.index()].frame_state = Some(frame_state);
            *output = self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged));
        }
    }

    fn box_number_result(&mut self, value: NodeId) -> NodeId {
        if self.graph.node(value).repr == Some(Repr::Float64) {
            self.emit(Op::BoxFloat64, &[value], Some(Repr::Tagged))
        } else {
            self.tagged(value)
        }
    }

    /// The number `value` is, as an unboxed double, checked where needed.
    pub(super) fn number(&mut self, value: NodeId) -> NodeId {
        if let Some(double) = self.float64_value_of(value) {
            return double;
        }
        if let Some(integer) = self.int32_value_of(value) {
            return self.int32_to_float64(integer);
        }
        let value = self.tagged(value);
        self.emit_checked(Op::CheckNumber, &[value], Some(Repr::Float64))
    }

    /// Builds numeric instructions that saw doubles with number guards,
    /// leaving non-numeric operands to the interpreter before any coercion.
    /// So do operations other than bitwise ones that saw int32 operands, but
    /// that int32 speculation did not build (like divisions, whose results
    /// are rarely int32 values, and operations whose results overflowed).
    fn try_build_number(
        &mut self,
        instruction: &Instruction,
        operation: Operation,
    ) -> Result<Option<Flow>, CompileFailure> {
        let feedback = self.arith_feedback(instruction).unwrap_or(0);
        let is_bitwise = match operation {
            Operation::Binary { op, .. } => op.is_bitwise(),
            Operation::Unary { op, .. } => matches!(op, UnaryOp::BitwiseNot | UnaryOp::ToInt32),
            Operation::Update { .. } | Operation::Compare { .. } => false,
        };
        let saw_numbers =
            feedback & arith_feedback::DOUBLE != 0 || (!is_bitwise && feedback & arith_feedback::SAW_INT32 != 0);
        if !saw_numbers
            || feedback & arith_feedback::NON_NUMERIC != 0
            || !self.may_speculate(ExitKind::BadType)
            || matches!(operation, Operation::Binary { op: BinaryOp::Mod, .. })
        {
            return Ok(None);
        }
        match operation {
            Operation::Binary { op, dst, lhs, rhs } => {
                let (lhs, rhs) = (self.read_input(lhs)?, self.read_input(rhs)?);
                let lhs = self.number(lhs);
                let rhs = self.number(rhs);
                let result = if op.is_bitwise() {
                    let lhs = self.emit(Op::Float64ToInt32, &[lhs], Some(Repr::Int32));
                    let rhs = self.emit(Op::Float64ToInt32, &[rhs], Some(Repr::Int32));
                    if op == BinaryOp::UnsignedRightShift {
                        let bits = self.emit(Op::Int32WrappingBinary { op }, &[lhs, rhs], Some(Repr::Int32));
                        self.emit(Op::Uint32ToFloat64, &[bits], Some(Repr::Float64))
                    } else {
                        self.int32_binary(op, lhs, rhs)
                    }
                } else {
                    self.emit(Op::Float64Binary { op }, &[lhs, rhs], Some(Repr::Float64))
                };
                let result = self.box_number_result(result);
                self.write(dst, result)?;
            }
            Operation::Unary { op, dst, src } => {
                let value = self.read_value(src)?;
                let number = self.number(value);
                let result = match op {
                    UnaryOp::Plus => number,
                    UnaryOp::Minus => self.emit(
                        Op::Float64Unary {
                            op: Float64UnaryOp::Negate,
                        },
                        &[number],
                        Some(Repr::Float64),
                    ),
                    UnaryOp::ToInt32 | UnaryOp::BitwiseNot => {
                        let integer = self.emit(Op::Float64ToInt32, &[number], Some(Repr::Int32));
                        if op == UnaryOp::BitwiseNot {
                            let all_ones = self.int32_constant(-1);
                            self.int32_binary(BinaryOp::BitwiseXor, integer, all_ones)
                        } else {
                            integer
                        }
                    }
                };
                let result = self.box_number_result(result);
                self.write(dst, result)?;
            }
            Operation::Update { op, src, old_value } => {
                let value = self.read_value(src)?;
                let number = self.number(value);
                let one = self.typed_constant(1f64.to_bits(), Repr::Float64);
                let result = self.emit(
                    Op::Float64Binary { op: op.binary_op() },
                    &[number, one],
                    Some(Repr::Float64),
                );
                if let Some(dst) = old_value {
                    let number = self.box_number_result(number);
                    self.write(dst, number)?;
                }
                let result = self.box_number_result(result);
                self.write(src, result)?;
            }
            Operation::Compare {
                comparison,
                lhs,
                rhs,
                outcome,
            } => {
                let (lhs, rhs) = (self.read_value(lhs)?, self.read_input(rhs)?);
                let lhs = self.number(lhs);
                let rhs = self.number(rhs);
                let result = self.emit(Op::Float64Compare { comparison }, &[lhs, rhs], Some(Repr::Bool));
                return self.finish_comparison(result, outcome).map(Some);
            }
        }
        Ok(Some(Flow::Continue))
    }

    // Int32 speculation.

    /// Whether `value` is a number made from floating point data (elements of
    /// float typed arrays and DataViews, and arithmetic on them), which only
    /// happens to be an int32 where feedback says so. Results of rounding are
    /// not: code rounds to get integers.
    fn is_floating_point_data(&self, value: NodeId) -> bool {
        // NB: Layers of merges with many inputs would take exponential time without a limit on the nodes to visit.
        const MAX_VISITS: u32 = 64;
        self.is_floating_point_data_within(value, 0, &mut { MAX_VISITS })
    }

    /// The same, looking at no more than `visits` nodes, which it counts down.
    fn is_floating_point_data_within(&self, value: NodeId, depth: u32, visits: &mut u32) -> bool {
        const MAX_DEPTH: u32 = 6;
        if depth > MAX_DEPTH || *visits == 0 {
            return false;
        }
        *visits -= 1;
        let node = self.graph.node(value);
        match node.op {
            Op::BoxFloat64 => self.is_floating_point_data_within(node.inputs[0], depth + 1, visits),
            Op::LoadElementAt {
                kind: ElementsKind::TypedArray(element),
            }
            | Op::LoadDataViewValue { element } => element.is_float(),
            Op::Float64Unary {
                op: Float64UnaryOp::Negate | Float64UnaryOp::Sqrt | Float64UnaryOp::Abs,
            } => self.is_floating_point_data_within(node.inputs[0], depth + 1, visits),
            Op::Float64Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
            } => node
                .inputs
                .iter()
                .any(|input| self.is_floating_point_data_within(*input, depth + 1, visits)),
            // NB: Constants fit in with both kinds of numbers.
            Op::Phi => {
                let is_constant = |input: NodeId| self.graph.constant_value(input).is_some();
                let mut inputs = node
                    .inputs
                    .iter()
                    .copied()
                    .filter(|input| !is_constant(*input))
                    .peekable();
                inputs.peek().is_some()
                    && inputs.all(|input| self.is_floating_point_data_within(input, depth + 1, visits))
            }
            _ => false,
        }
    }

    /// Whether `operation` computes with floating point data, and can do so with doubles.
    fn computes_with_floating_point_data(&mut self, operation: Operation) -> Result<bool, CompileFailure> {
        let (first, second) = match operation {
            Operation::Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                lhs,
                rhs,
                ..
            } => (lhs, Some(rhs)),
            Operation::Compare { lhs, rhs, .. } => (OperationInput::Operand(lhs), Some(rhs)),
            Operation::Unary {
                op: UnaryOp::Plus | UnaryOp::Minus,
                src,
                ..
            }
            | Operation::Update { src, .. } => (OperationInput::Operand(src), None),
            Operation::Binary { .. } | Operation::Unary { .. } => return Ok(false),
        };
        // NB: Operations on doubles exit for other operands than numbers.
        if !self.may_speculate(ExitKind::BadType) {
            return Ok(false);
        }
        for input in [Some(first), second].into_iter().flatten() {
            let value = self.read_input(input)?;
            if self.is_floating_point_data(value) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the instruction being built may speculate that its operands
    /// are int32 values, and its result too if `can_overflow`.
    fn may_speculate_int32(&self, instruction: &Instruction, can_overflow: bool) -> bool {
        let feedback = self.arith_feedback(instruction);
        (feedback == Some(arith_feedback::INT32)
            || (feedback == Some(0) && self.is_builtin_counter_update(instruction)))
            && self.may_speculate(ExitKind::NotInt32)
            && (!can_overflow || self.may_speculate(ExitKind::Overflow))
    }

    /// The `Repr::Int32` form of `value`, checked to be an int32 if it is
    /// a tagged value.
    pub(super) fn int32(&mut self, value: NodeId) -> NodeId {
        let node = self.graph.node(value);
        match (&node.op, node.repr) {
            (_, Some(Repr::Int32)) => value,
            (Op::BoxInt32, _) => node.inputs[0],
            (Op::Constant(bits), _) if let Some(integer) = value::as_int32(*bits) => self.int32_constant(integer),
            _ => self.emit_checked(Op::CheckInt32, &[value], Some(Repr::Int32)),
        }
    }

    fn read_int32(&mut self, input: OperationInput) -> Result<NodeId, CompileFailure> {
        match input {
            OperationInput::Operand(operand) => {
                let value = self.read_value(operand)?;
                Ok(self.int32(value))
            }
            OperationInput::Int32(integer) => Ok(self.int32_constant(integer)),
        }
    }

    /// The value of an input, in whatever representation the frame holds
    /// it.
    fn read_input(&mut self, input: OperationInput) -> Result<NodeId, CompileFailure> {
        match input {
            OperationInput::Operand(operand) => self.read_value(operand),
            OperationInput::Int32(integer) => Ok(self.int32_constant(integer)),
        }
    }

    /// `lhs op rhs` of two `Repr::Int32` values, which exits where the
    /// result is not an int32.
    pub(super) fn int32_binary(&mut self, op: BinaryOp, lhs: NodeId, rhs: NodeId) -> NodeId {
        // An unsigned shift can only overflow when shifting a negative int32 by zero.
        if op == BinaryOp::UnsignedRightShift
            && (self.graph.int32_constant(rhs).is_some_and(|count| count & 31 != 0)
                || self.graph.is_non_negative_int32(lhs))
        {
            return self.emit(Op::Int32WrappingBinary { op }, &[lhs, rhs], Some(Repr::Int32));
        }
        let node = self.emit(Op::Int32Binary { op }, &[lhs, rhs], Some(Repr::Int32));
        if op.int32_can_overflow() {
            let frame_state = self.eager_frame_state();
            self.graph.nodes[node.index()].frame_state = Some(frame_state);
        }
        node
    }

    /// Builds an operation as int32 operations, if its feedback says it
    /// only ever saw int32 values. Returns `None`, having built nothing,
    /// otherwise.
    fn try_build_int32(
        &mut self,
        instruction: &Instruction,
        operation: Operation,
    ) -> Result<Option<Flow>, CompileFailure> {
        if self.computes_with_floating_point_data(operation)? {
            return Ok(None);
        }
        match operation {
            Operation::Binary { op, dst, lhs, rhs } => {
                if op == BinaryOp::Div || !self.may_speculate_int32(instruction, op.int32_can_overflow()) {
                    return Ok(None);
                }
                let lhs = self.read_int32(lhs)?;
                let rhs = self.read_int32(rhs)?;
                let result = self.int32_binary(op, lhs, rhs);
                self.write(dst, result)?;
            }
            Operation::Unary { op, dst, src } => {
                let value = if self.may_speculate_int32(instruction, op == UnaryOp::Minus) {
                    self.read_int32(OperationInput::Operand(src))?
                } else {
                    // NB: ToInt32 of a boolean is 0 or 1, like `(a < b) | 0`
                    //     reads it.
                    let value = self.read_value(src)?;
                    if !matches!(op, UnaryOp::ToInt32 | UnaryOp::BitwiseNot) || !self.is_boolean(value) {
                        return Ok(None);
                    }
                    let value = self.boolean_as_int32(value);
                    self.int32(value)
                };
                let result = match op {
                    UnaryOp::Plus => value,
                    // NB: The truncation pass needs to see what only reads
                    //     the low 32 bits of a value; simplification removes
                    //     the operation afterwards.
                    UnaryOp::ToInt32 => {
                        let zero = self.int32_constant(0);
                        self.int32_binary(BinaryOp::BitwiseOr, value, zero)
                    }
                    UnaryOp::BitwiseNot => {
                        let all_ones = self.int32_constant(-1);
                        self.int32_binary(BinaryOp::BitwiseXor, value, all_ones)
                    }
                    // NB: The product exits for 0, whose negation is -0.
                    UnaryOp::Minus => {
                        let minus_one = self.int32_constant(-1);
                        self.int32_binary(BinaryOp::Mul, value, minus_one)
                    }
                };
                self.write(dst, result)?;
            }
            Operation::Update { op, src, old_value } => {
                if !self.may_speculate_int32(instruction, true) {
                    return Ok(None);
                }
                // NB: ToNumeric of an int32 is the int32 itself.
                let value = self.read_int32(OperationInput::Operand(src))?;
                let result = self.int32_update(op, value);
                if let Some(dst) = old_value {
                    self.write(dst, value)?;
                }
                self.write(src, result)?;
            }
            Operation::Compare {
                comparison,
                lhs,
                rhs,
                outcome,
            } => {
                if !self.may_speculate_int32(instruction, false) {
                    return Ok(None);
                }
                let lhs = self.read_int32(OperationInput::Operand(lhs))?;
                let rhs = self.read_int32(rhs)?;
                let result = self.emit(Op::Int32Compare { comparison }, &[lhs, rhs], Some(Repr::Bool));
                return self.finish_comparison(result, outcome).map(Some);
            }
        }
        Ok(Some(Flow::Continue))
    }

    fn int32_update(&mut self, op: UpdateOp, value: NodeId) -> NodeId {
        let one = self.int32_constant(1);
        self.int32_binary(op.binary_op(), value, one)
    }

    // Comparisons that need no bytecode slow path.

    /// Builds comparisons by identity, or strict equality with a constant string.
    /// Returns `None` if the comparison needs the general paths.
    fn try_build_equality_without_slow_path(
        &mut self,
        instruction: &Instruction,
        comparison: Comparison,
        lhs: Operand,
        rhs: Operand,
        outcome: Outcome,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Some(equal) = comparison.equality() else {
            return Ok(None);
        };
        let feedback = self.arith_feedback(instruction).unwrap_or(0);
        if comparison.is_loose() {
            if feedback != arith_feedback::OBJECT_PAIR || !self.may_speculate(ExitKind::NotObject) {
                return Ok(None);
            }
            let lhs = self.read(lhs)?;
            let rhs = self.read(rhs)?;
            let lhs = self.check_object(lhs);
            let rhs = self.check_object(rhs);
            // https://tc39.es/ecma262/#sec-islooselyequal
            // 1. If SameType(x, y) is true, then
            //    a. Return IsStrictlyEqual(x, y).
            // NB: Objects are strictly equal only by identity.
            let result = self.emit(Op::TaggedEquals { equal }, &[lhs, rhs], Some(Repr::Bool));
            return self.finish_comparison(result, outcome).map(Some);
        }
        let (lhs_operand, rhs_operand) = (lhs, rhs);
        let lhs = self.read(lhs)?;
        let rhs = self.read(rhs)?;
        // NB: Constants that are compared by identity need no check.
        let constant_compares_by_identity = [lhs, rhs].iter().any(|value| {
            self.graph
                .constant_value(*value)
                .is_some_and(value::is_identity_comparable)
        });
        // A non-string is never strictly equal to a string. In particular, a switch on string
        // literals needs no generic comparison path for every case.
        if !constant_compares_by_identity
            && let Some(result) = self.compare_constant_string(equal, (lhs, lhs_operand), (rhs, rhs_operand))
        {
            return self.finish_comparison(result, outcome).map(Some);
        }
        let (lhs, rhs) = if constant_compares_by_identity {
            (lhs, rhs)
        } else if feedback == arith_feedback::OBJECT_PAIR && self.may_speculate(ExitKind::NotObject) {
            // Strict equality needs only one object. Prefer checking the
            // earlier definition, which may come from outside a search loop.
            if rhs < lhs {
                (lhs, self.check_object(rhs))
            } else {
                (self.check_object(lhs), rhs)
            }
        } else {
            if feedback == 0
                || feedback & !arith_feedback::IDENTITY_COMPARABLE != 0
                || !self.may_speculate(ExitKind::BadType)
            {
                return Ok(None);
            }
            (self.emit_checked(Op::CheckIdentityComparable, &[lhs, rhs], None), rhs)
        };
        let result = self.emit(Op::TaggedEquals { equal }, &[lhs, rhs], Some(Repr::Bool));
        self.finish_comparison(result, outcome).map(Some)
    }

    /// SameValue always holds for identical bits. The converse holds
    /// for identity comparisons and for doubles without an int32 form,
    /// including NaN and negative zero.
    pub(super) fn same_value(&mut self, lhs: NodeId, rhs: NodeId, arguments: &[Operand]) -> NodeId {
        let operands = [lhs, rhs];
        if let (Some(a), Some(b)) = (self.int32_value_of(lhs), self.int32_value_of(rhs)) {
            return self.emit(
                Op::Int32Compare {
                    comparison: Comparison::StrictlyEquals,
                },
                &[a, b],
                Some(Repr::Bool),
            );
        }
        if lhs == rhs
            || operands.iter().any(|&id| {
                self.graph.constant_value(id).is_some_and(|bits| {
                    value::is_identity_comparable(bits)
                        || (value::is_double(bits) && value::number(f64::from_bits(bits)) == bits)
                })
            })
        {
            return self.emit(Op::TaggedEquals { equal: true }, &operands, Some(Repr::Bool));
        }
        if let Some(result) = self.compare_constant_string(true, (lhs, arguments[0]), (rhs, arguments[1])) {
            return result;
        }
        self.emit(Op::SameValue, &operands, Some(Repr::Bool))
    }

    /// Strict equality and SameValue both compare strings by contents.
    fn compare_constant_string(
        &mut self,
        equal: bool,
        (lhs, lhs_operand): (NodeId, Operand),
        (rhs, rhs_operand): (NodeId, Operand),
    ) -> Option<NodeId> {
        let (string, string_operand, other) = if self.is_constant_string(lhs) {
            (lhs, lhs_operand, rhs)
        } else if self.is_constant_string(rhs) {
            (rhs, rhs_operand, lhs)
        } else {
            return None;
        };
        let executable = &self.function.executable;
        let (interned, short_string) = match self.function.layout.slot_kind(string_operand) {
            SlotKind::Constant(index) => (
                executable.string_constants_are_interned,
                self.snapshot[executable.short_string_constants]
                    .get(index as usize)
                    .copied()
                    .unwrap_or(0),
            ),
            _ => (false, 0),
        };
        Some(self.emit(
            Op::StringEqualsValue {
                equal,
                interned,
                short_string,
            },
            &[string, other],
            Some(Repr::Bool),
        ))
    }

    fn is_constant_string(&self, id: NodeId) -> bool {
        self.graph
            .constant_value(id)
            .is_some_and(|bits| value::tag(bits) == value::STRING_TAG)
    }

    /// `typeof x === "kind"`, its negation and its loose forms, and their
    /// jumps, where the string is a constant: a test of the kind of `x`
    /// that never makes the string `typeof` results in.
    fn try_build_typeof_comparison(
        &mut self,
        comparison: Comparison,
        lhs: Operand,
        rhs: Operand,
        outcome: Outcome,
    ) -> Result<Option<Flow>, CompileFailure> {
        // NB: `typeof` results in a string, which is loosely equal to a
        //     string exactly when it is strictly equal to it.
        let Some(equal) = comparison.equality() else {
            return Ok(None);
        };
        let strings = self.runtime.layout.typeof_strings;
        if strings.number == 0 {
            return Ok(None);
        }
        let (lhs, rhs) = (self.read(lhs)?, self.read(rhs)?);
        let kinds = [
            (strings.number, TypeofKind::Number),
            (strings.undefined, TypeofKind::Undefined),
            (strings.object, TypeofKind::Object),
            (strings.string, TypeofKind::String),
            (strings.symbol, TypeofKind::Symbol),
            (strings.boolean, TypeofKind::Boolean),
            (strings.bigint, TypeofKind::Bigint),
            (strings.function, TypeofKind::Function),
        ];
        let kind_of = |bits| kinds.iter().find(|(string, _)| *string == bits).map(|(_, kind)| *kind);
        let canonical = |node| match self.graph.node(node).op {
            Op::Typeof => true,
            Op::Constant(bits) => kind_of(bits).is_some(),
            _ => false,
        };
        let is_type_name = |node| match self.graph.node(node).op {
            Op::Phi => self
                .current_phi_inputs(node)
                .is_some_and(|inputs| inputs.iter().copied().all(canonical)),
            _ => canonical(node),
        };
        let (value, kind) = match (&self.graph.node(lhs).op, &self.graph.node(rhs).op) {
            (Op::Typeof, _) if let Some(bits) = self.graph.constant_value(rhs) => {
                (self.graph.node(lhs).inputs[0], kind_of(bits))
            }
            (_, Op::Typeof) if let Some(bits) = self.graph.constant_value(lhs) => {
                (self.graph.node(rhs).inputs[0], kind_of(bits))
            }
            // A merge of type names, like a helper returning either "undefined" or
            // typeof x, still holds one of the VM's unique strings for these names.
            (Op::Typeof, Op::Typeof) | (Op::Phi, _) | (_, Op::Phi) if is_type_name(lhs) && is_type_name(rhs) => {
                let result = self.emit(Op::TaggedEquals { equal }, &[lhs, rhs], Some(Repr::Bool));
                return self.finish_comparison(result, outcome).map(Some);
            }
            _ => return Ok(None),
        };
        let Some(kind) = kind else {
            return Ok(None);
        };
        self.assume_no_htmldda_objects();
        // A jump on a kind that a branch condition tests exactly branches on
        // it, which tells the code after the branch what the value is. Only
        // `[[IsHTMLDDA]]` objects are "undefined" and not `undefined`.
        let condition = match kind {
            TypeofKind::String => Some(BranchCondition::String),
            TypeofKind::Undefined if self.runtime.no_htmldda_objects => Some(BranchCondition::Undefined),
            _ => None,
        };
        if let (Some(condition), Outcome::Jump(true_target, false_target)) = (condition, outcome) {
            let (true_target, false_target) = if equal {
                (true_target, false_target)
            } else {
                (false_target, true_target)
            };
            let if_true = self.block_for_label(true_target)?;
            let if_false = self.block_for_label(false_target)?;
            self.end_with_branch(
                |if_true, if_false| Op::Branch {
                    condition,
                    if_true,
                    if_false,
                },
                &[value],
                if_true,
                if_false,
            )?;
            return Ok(Some(Flow::Ended));
        }
        let result = self.emit(Op::TypeofIs { kind, equal }, &[value], Some(Repr::Bool));
        self.finish_comparison(result, outcome).map(Some)
    }

    /// Ends a comparison built as the `Repr::Bool` `result`: with a branch
    /// to the targets of a jump, or by writing its boolean.
    fn finish_comparison(&mut self, result: NodeId, outcome: Outcome) -> Result<Flow, CompileFailure> {
        match outcome {
            Outcome::Jump(true_target, false_target) => {
                let if_true = self.block_for_label(true_target)?;
                let if_false = self.block_for_label(false_target)?;
                self.end_with_branch(
                    |if_true, if_false| Op::Branch {
                        condition: BranchCondition::Bool,
                        if_true,
                        if_false,
                    },
                    &[result],
                    if_true,
                    if_false,
                )?;
                Ok(Flow::Ended)
            }
            Outcome::Value(dst) => {
                let boolean = self.emit(Op::BoxBool, &[result], Some(Repr::Tagged));
                self.write(dst, boolean)?;
                Ok(Flow::Continue)
            }
        }
    }

    // Operands on paths.

    /// The tagged int32 constant `value` is, if it is one.
    pub(super) fn int32_constant_of(&self, value: NodeId) -> Option<i32> {
        let bits = self.graph.constant_value(value)?;
        if self.graph.node(value).repr != Some(Repr::Tagged) {
            return None;
        }
        value::as_int32(bits)
    }

    /// The bits of the double the tagged constant `value` is, if it is one.
    fn double_constant_of(&self, value: NodeId) -> Option<u64> {
        let bits = self.graph.constant_value(value)?;
        (self.graph.node(value).repr == Some(Repr::Tagged) && value::is_double(bits)).then_some(bits)
    }

    /// Whether `values` may all be int32 values: they are no constants of
    /// other kinds.
    pub(super) fn may_be_int32(&self, values: &[NodeId]) -> bool {
        values.iter().all(|value| {
            self.graph.constant_value(*value).is_none()
                || self.int32_value_of(*value).is_some()
                || self.int32_constant_of(*value).is_some()
        })
    }

    /// Whether `values` may all be numbers: they are no constants of other
    /// kinds.
    pub(super) fn may_be_number(&self, values: &[NodeId]) -> bool {
        values
            .iter()
            .all(|value| self.may_be_int32(&[*value]) || self.double_constant_of(*value).is_some())
    }

    /// `value` as a `Repr::Int32`, where it is an int32: a test sends other
    /// values on.
    fn int32_on_path(&mut self, paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        if let Some(integer) = self.int32_value_of(value) {
            return integer;
        }
        if let Some(integer) = self.int32_constant_of(value) {
            return self.int32_constant(integer);
        }
        let refined = self.branch_to_next_case(paths, BranchCondition::Int32Value, &[value], true);
        self.emit(Op::UnboxInt32, &[refined], Some(Repr::Int32))
    }

    /// `value` as a `Repr::Float64`, where it is a number: tests send other
    /// values on.
    fn float64_on_path(&mut self, paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        self.float64_of(value, |builder, condition, inputs| {
            builder.branch_to_next_case(paths, condition, inputs, true)
        })
    }

    /// `value` as a `Repr::Float64`, where it is a number: `otherwise`
    /// branches on what it is (see `on_int32_or_double()`).
    pub(super) fn float64_of(
        &mut self,
        value: NodeId,
        otherwise: impl FnOnce(&mut Self, BranchCondition, &[NodeId]) -> NodeId,
    ) -> NodeId {
        if let Some(double) = self.float64_value_of(value) {
            return double;
        }
        if let Some(integer) = self.int32_value_of(value) {
            return self.int32_to_float64(integer);
        }
        if let Some(integer) = self.int32_constant_of(value) {
            return self.typed_constant(f64::from(integer).to_bits(), Repr::Float64);
        }
        if let Some(bits) = self.double_constant_of(value) {
            return self.typed_constant(bits, Repr::Float64);
        }
        self.on_int32_or_double(
            value,
            Repr::Float64,
            Self::int32_to_float64,
            |_, number| number,
            otherwise,
        )
    }

    /// ToInt32 of `value`, taking the low bits for values that pass
    /// `integer` and converting doubles if `doubles`. Other values go on.
    pub(super) fn int32_of_operand_on_path(
        &mut self,
        paths: &mut SlowPaths<'a>,
        value: NodeId,
        doubles: bool,
        integer: BranchCondition,
    ) -> NodeId {
        if self.int32_value_of(value).is_some() || self.int32_constant_of(value).is_some() {
            return self.int32_on_path(paths, value);
        }
        if !doubles {
            let refined = self.branch_to_next_case(paths, integer, &[value], true);
            return self.emit(Op::UnboxInt32, &[refined], Some(Repr::Int32));
        }
        self.on_integer_or_double(
            integer,
            value,
            Repr::Int32,
            |_, integer| integer,
            |builder, number| builder.emit(Op::Float64ToInt32, &[number], Some(Repr::Int32)),
            |builder, condition, inputs| builder.branch_to_next_case(paths, condition, inputs, true),
        )
    }

    /// Makes the cold edges of an operation with `feedback` exit
    /// instead of running its slow path, if the feedback saw nothing but
    /// numbers and booleans: the slow path then only handles operands that
    /// never came, and running it would make the code after the operation
    /// forget what it knew (see `exit_instead_of_slow_path()`).
    fn exit_for_rare_numeric_operands(&mut self, paths: &mut SlowPaths<'a>, feedback: u8) {
        if feedback & (arith_feedback::STRING | arith_feedback::BIG_INT | arith_feedback::OTHER) == 0 {
            self.exit_instead_of_slow_path(paths);
        }
    }

    /// Whether int32 operations that exit where their results are no int32
    /// fit an instruction with `feedback`.
    fn may_speculate_int32_results(&self, feedback: u8) -> bool {
        feedback & arith_feedback::INT32 != 0
            && feedback & arith_feedback::INT32_OVERFLOW == 0
            && self.may_speculate(ExitKind::Overflow)
    }

    /// Whether `value` is known to be a boolean: a boxing of one, or a
    /// boolean constant.
    fn is_boolean(&self, value: NodeId) -> bool {
        self.graph.node(value).op == Op::BoxBool
            || matches!(self.graph.constant_value(value), Some(value::TRUE | value::FALSE))
    }

    /// The boxed int32 0 or 1 of `value`, if it is known to be a boolean, or
    /// `value` itself.
    fn boolean_as_int32(&mut self, value: NodeId) -> NodeId {
        match self.graph.constant_value(value) {
            Some(value::TRUE) => return self.constant(value::int32(1)),
            Some(value::FALSE) => return self.constant(value::int32(0)),
            _ => {}
        }
        let node = self.graph.node(value);
        if node.op != Op::BoxBool {
            return value;
        }
        let boolean = node.inputs[0];
        let integer = self.emit(Op::BoolToInt32, &[boolean], Some(Repr::Int32));
        self.emit(Op::BoxInt32, &[integer], Some(Repr::Tagged))
    }

    // The paths of each kind of operation.

    fn build_binary_paths(
        &mut self,
        op: BinaryOp,
        lhs: NodeId,
        rhs: NodeId,
        feedback: u8,
    ) -> Result<Option<SlowPaths<'a>>, CompileFailure> {
        let int32_results =
            self.may_speculate_int32_results(feedback) && op != BinaryOp::Div && self.may_be_int32(&[lhs, rhs]);
        // NB: Comparators subtract predicates, and counters add them to integers.
        //     ToNumber and ToInt32 agree for booleans and int32s. Addition and
        //     subtraction still need to check for overflow.
        let boolean_arithmetic = matches!(op, BinaryOp::Add | BinaryOp::Sub)
            && feedback & !arith_feedback::INT32 == arith_feedback::BOOLEAN
            && self.may_speculate(ExitKind::Overflow);
        if op.is_bitwise() || boolean_arithmetic {
            // NB: ToInt32 of a boolean is 0 or 1, like `(a < b) & (c < d)`
            //     of compiled asm.js code reads it.
            let known_int32 = [lhs, rhs]
                .iter()
                .all(|value| self.int32_value_of(*value).is_some() || self.is_boolean(*value));
            // NB: Operands that are sometimes booleans, like a local that
            //     holds a comparison or an int32, saw booleans.
            let booleans = feedback & arith_feedback::BOOLEAN != 0;
            if !known_int32
                && (feedback & (arith_feedback::SAW_INT32 | arith_feedback::DOUBLE | arith_feedback::BOOLEAN) == 0
                    || !(booleans || self.may_be_number(&[lhs, rhs])))
            {
                return Ok(None);
            }
            let (lhs, rhs) = (self.boolean_as_int32(lhs), self.boolean_as_int32(rhs));
            // Only bitwise operations may truncate a double.
            let doubles =
                op.is_bitwise() && (feedback & arith_feedback::DOUBLE != 0 || !self.may_be_int32(&[lhs, rhs]));
            let mut paths = self.start_slow_paths(Some(Repr::Tagged))?;
            self.exit_for_rare_numeric_operands(&mut paths, feedback);
            let integer = if boolean_arithmetic {
                BranchCondition::Int32OrBoolean
            } else {
                BranchCondition::Int32Payload
            };
            let lhs = self.int32_of_operand_on_path(&mut paths, lhs, doubles, integer);
            let rhs = self.int32_of_operand_on_path(&mut paths, rhs, doubles, integer);
            let result = if op == BinaryOp::UnsignedRightShift && !int32_results {
                let bits = self.emit(Op::Int32WrappingBinary { op }, &[lhs, rhs], Some(Repr::Int32));
                let number = self.emit(Op::Uint32ToFloat64, &[bits], Some(Repr::Float64));
                self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged))
            } else {
                let result = self.int32_binary(op, lhs, rhs);
                self.tagged(result)
            };
            self.end_hot_path(&mut paths, &[result]);
            return Ok(Some(paths));
        }
        let numbers = (feedback & (arith_feedback::DOUBLE | arith_feedback::INT32_OVERFLOW) != 0
            || (feedback & arith_feedback::INT32 != 0 && !int32_results))
            && self.may_be_number(&[lhs, rhs]);
        let strings = op == BinaryOp::Add
            && feedback & arith_feedback::STRING != 0
            && self.runtime.rope_allocation.allocator != 0;
        if !int32_results && !numbers && !strings {
            return Ok(None);
        }
        let mut paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let mut started = false;
        if int32_results {
            let (lhs, rhs) = (self.int32_on_path(&mut paths, lhs), self.int32_on_path(&mut paths, rhs));
            let result = self.int32_binary(op, lhs, rhs);
            let result = self.tagged(result);
            self.end_hot_path(&mut paths, &[result]);
            started = true;
        }
        if numbers && (!started || self.start_next_case(&mut paths)) {
            let (lhs, rhs) = (
                self.float64_on_path(&mut paths, lhs),
                self.float64_on_path(&mut paths, rhs),
            );
            let result = if op == BinaryOp::Mod {
                self.integer_remainder_on_path(&mut paths, lhs, rhs)
            } else {
                self.emit(Op::Float64Binary { op }, &[lhs, rhs], Some(Repr::Float64))
            };
            let result = self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged));
            self.end_hot_path(&mut paths, &[result]);
            started = true;
        }
        if strings && (!started || self.start_next_case(&mut paths)) {
            let integers = feedback & arith_feedback::SAW_INT32 != 0 && self.runtime.layout.numeric_string_cache != 0;
            self.build_concatenation_paths(&mut paths, lhs, rhs, integers);
        }
        Ok(Some(paths))
    }

    /// The remainder of two doubles, where they are positive integers below 2^53: tests send other values on.
    ///
    /// NB: The remainder is exact, as the truncated quotient is the integer part of the exact one. Rounding moves a
    ///     quotient of a dividend below 2^53 by less than 1 / rhs, while the next integer is at least that far away.
    fn integer_remainder_on_path(&mut self, paths: &mut SlowPaths<'a>, lhs: NodeId, rhs: NodeId) -> NodeId {
        const LIMIT: f64 = 9_007_199_254_740_992.0;
        let trunc = Op::Float64Unary {
            op: Float64UnaryOp::Trunc,
        };
        for operand in [lhs, rhs] {
            if self.graph.constant_value(operand).is_some_and(|bits| {
                let number = f64::from_bits(bits);
                number > 0.0 && number < LIMIT && number.fract() == 0.0
            }) {
                continue;
            }
            for (comparison, bound) in [(Comparison::GreaterThan, 0.0_f64), (Comparison::LessThan, LIMIT)] {
                let bound = self.typed_constant(bound.to_bits(), Repr::Float64);
                self.branch_to_next_case(paths, BranchCondition::Float64(comparison), &[operand, bound], true);
            }
            let integer = self.emit(trunc.clone(), &[operand], Some(Repr::Float64));
            let is_integer = BranchCondition::Float64(Comparison::StrictlyEquals);
            self.branch_to_next_case(paths, is_integer, &[integer, operand], true);
        }
        let binary =
            |this: &mut Self, op, lhs, rhs| this.emit(Op::Float64Binary { op }, &[lhs, rhs], Some(Repr::Float64));
        let quotient = binary(self, BinaryOp::Div, lhs, rhs);
        let quotient = self.emit(trunc, &[quotient], Some(Repr::Float64));
        let product = binary(self, BinaryOp::Mul, quotient, rhs);
        binary(self, BinaryOp::Sub, lhs, product)
    }

    /// The paths of an `Add` of strings: two strings, and if `integers`, a
    /// string and an integer whose string the VM has.
    fn build_concatenation_paths(&mut self, paths: &mut SlowPaths<'a>, lhs: NodeId, rhs: NodeId, integers: bool) {
        let (lhs, rhs) = (self.tagged(lhs), self.tagged(rhs));
        // A constant string fixes which operand may need conversion. Avoid building a
        // second case when that conversion misses the integer string cache.
        if self.is_constant_string(rhs) {
            let other = self.string_on_path(paths, lhs, integers);
            self.finish_concatenation(paths, other, rhs);
            return;
        }
        let try_integer_lhs = integers && !self.is_constant_string(lhs);
        let string = self.branch_to_next_case(paths, BranchCondition::String, &[lhs], true);
        let other = self.string_on_path(paths, rhs, integers);
        self.finish_concatenation(paths, string, other);
        if try_integer_lhs && self.start_next_case(paths) {
            let string = self.branch_to_next_case(paths, BranchCondition::String, &[rhs], true);
            let other = self.string_on_path(paths, lhs, true);
            self.finish_concatenation(paths, other, string);
        }
    }

    /// `ConcatString`: the string in `dst` (which is one) and the string of
    /// `src`, where `src` is a string or an integer whose string the VM has.
    pub(super) fn build_concat_string(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
        dst: Operand,
        src: Operand,
    ) -> Result<Flow, CompileFailure> {
        if self.runtime.rope_allocation.allocator == 0 {
            return self.build_generic(instruction, info);
        }
        let (lhs, rhs) = (self.read(dst)?, self.read(src)?);
        let mut paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let (lhs, rhs) = (self.tagged(lhs), self.tagged(rhs));
        let string = self.branch_to_next_case(&mut paths, BranchCondition::String, &[lhs], true);
        let integers = self.runtime.layout.numeric_string_cache != 0;
        let other = self.string_on_path(&mut paths, rhs, integers);
        self.finish_concatenation(&mut paths, string, other);
        let result = self.join_hot_paths(paths).expect("ConcatString has a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// The string `value` is, or if `integers`, the string of the integer
    /// it is, where the VM has that: tests send other values on.
    fn string_on_path(&mut self, paths: &mut SlowPaths<'a>, value: NodeId, integers: bool) -> NodeId {
        if !integers {
            return self.branch_to_next_case(paths, BranchCondition::String, &[value], true);
        }
        let (string_block, other) = self.branch_both_ways(BranchCondition::String, &[value]);
        self.block = string_block;
        let string = self.refine(BranchCondition::String, true, &[value]);
        let string_end = self.block;

        self.block = other;
        let integer = self.int32_on_path(paths, value);
        let converted = self.emit(Op::IntegerToString, &[integer], Some(Repr::Tagged));
        let converted = self.test_not_empty(paths, converted);
        let converted_end = self.block;

        self.join_blocks(&[string_end, converted_end]);
        self.add_phi(&[string, converted])
    }

    /// `value`, which is the empty value where only the slow path can make
    /// it: a test sends that on.
    fn test_not_empty(&mut self, paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        let empty = self.constant(value::EMPTY);
        self.branch_to_next_case(
            paths,
            BranchCondition::TaggedEquals { equal: false },
            &[value, empty],
            true,
        )
    }

    fn finish_concatenation(&mut self, paths: &mut SlowPaths<'a>, lhs: NodeId, rhs: NodeId) {
        // Both operands have already been converted to strings on this path.
        let empty = self.runtime.layout.empty_string;
        let result = if empty != 0 && self.graph.constant_value(lhs) == Some(empty) {
            rhs
        } else if empty != 0 && self.graph.constant_value(rhs) == Some(empty) {
            lhs
        } else {
            let result = self.emit(Op::ConcatenateStrings { key: false }, &[lhs, rhs], Some(Repr::Tagged));
            self.test_not_empty(paths, result)
        };
        self.end_hot_path(paths, &[result]);
    }

    fn build_unary_paths(
        &mut self,
        op: UnaryOp,
        value: NodeId,
        feedback: u8,
    ) -> Result<Option<SlowPaths<'a>>, CompileFailure> {
        let int32s = feedback & arith_feedback::SAW_INT32 != 0;
        let doubles = feedback & arith_feedback::DOUBLE != 0;
        // NB: ToInt32 of a boolean is 0 or 1 (see `build_binary_paths()`).
        let booleans = matches!(op, UnaryOp::BitwiseNot | UnaryOp::ToInt32) && feedback & arith_feedback::BOOLEAN != 0;
        if !int32s && !doubles && !booleans {
            return Ok(None);
        }
        let mut paths = self.start_slow_paths(Some(Repr::Tagged))?;
        if matches!(op, UnaryOp::BitwiseNot | UnaryOp::ToInt32) {
            self.exit_for_rare_numeric_operands(&mut paths, feedback);
        }
        match op {
            UnaryOp::Plus => {
                // NB: ToNumber of a number is the number itself.
                if self.int32_value_of(value).is_some() || self.graph.node(value).repr == Some(Repr::Float64) {
                    let result = self.tagged(value);
                    self.end_hot_path(&mut paths, &[result]);
                    return Ok(Some(paths));
                }
                let mut started = false;
                for (seen, condition) in [
                    (int32s, BranchCondition::Int32Value),
                    (doubles, BranchCondition::Double),
                ] {
                    if seen && (!started || self.start_next_case(&mut paths)) {
                        let number = self.branch_to_next_case(&mut paths, condition, &[value], true);
                        self.end_hot_path(&mut paths, &[number]);
                        started = true;
                    }
                }
            }
            UnaryOp::Minus => {
                let int32_results = self.may_speculate_int32_results(feedback);
                if int32_results {
                    // NB: The product exits for 0, whose negation is -0.
                    let integer = self.int32_on_path(&mut paths, value);
                    let minus_one = self.int32_constant(-1);
                    let result = self.int32_binary(BinaryOp::Mul, integer, minus_one);
                    let result = self.tagged(result);
                    self.end_hot_path(&mut paths, &[result]);
                }
                if doubles || !int32_results {
                    if int32_results && !self.start_next_case(&mut paths) {
                        return Ok(Some(paths));
                    }
                    let number = self.float64_on_path(&mut paths, value);
                    let result = self.emit(
                        Op::Float64Unary {
                            op: Float64UnaryOp::Negate,
                        },
                        &[number],
                        Some(Repr::Float64),
                    );
                    let result = self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged));
                    self.end_hot_path(&mut paths, &[result]);
                }
            }
            UnaryOp::BitwiseNot | UnaryOp::ToInt32 => {
                let integer = self.int32_of_operand_on_path(&mut paths, value, doubles, BranchCondition::Int32Payload);
                let result = if op == UnaryOp::BitwiseNot {
                    let all_ones = self.int32_constant(-1);
                    self.int32_binary(BinaryOp::BitwiseXor, integer, all_ones)
                } else if crate::passes::may_stand_for_result(&self.graph, integer) {
                    integer
                } else {
                    let double = self.int32_to_float64(integer);
                    self.emit(Op::Float64ToInt32, &[double], Some(Repr::Int32))
                };
                let result = self.tagged(result);
                self.end_hot_path(&mut paths, &[result]);
            }
        }
        Ok(Some(paths))
    }

    /// The paths of an update of `value`, whose values are its new value
    /// and, if `postfix`, first the old one.
    fn build_update_paths(
        &mut self,
        op: UpdateOp,
        value: NodeId,
        postfix: bool,
        feedback: u8,
    ) -> Result<Option<SlowPaths<'a>>, CompileFailure> {
        let int32_results = self.may_speculate_int32_results(feedback);
        let numbers = feedback & (arith_feedback::DOUBLE | arith_feedback::INT32_OVERFLOW) != 0
            || (feedback & arith_feedback::INT32 != 0 && !int32_results);
        if !int32_results && !numbers {
            return Ok(None);
        }
        // NB: ToNumeric of a number is the number itself.
        let old_value = self.tagged(value);
        // NB: The values are the old value, if `postfix`, and the new value.
        let first_value = usize::from(!postfix);
        let values = |new_value| [old_value, new_value];
        let mut paths = self.start_slow_paths(Some(Repr::Tagged))?;
        if int32_results {
            let integer = self.int32_on_path(&mut paths, value);
            let result = self.int32_update(op, integer);
            let result = self.tagged(result);
            self.end_hot_path(&mut paths, &values(result)[first_value..]);
        }
        if numbers && (!int32_results || self.start_next_case(&mut paths)) {
            let number = self.float64_on_path(&mut paths, value);
            let one = self.typed_constant(1f64.to_bits(), Repr::Float64);
            let result = self.emit(
                Op::Float64Binary { op: op.binary_op() },
                &[number, one],
                Some(Repr::Float64),
            );
            let result = self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged));
            self.end_hot_path(&mut paths, &values(result)[first_value..]);
        }
        Ok(Some(paths))
    }

    /// The paths of a comparison, whose value is a `Repr::Bool`.
    fn build_comparison_paths(
        &mut self,
        comparison: Comparison,
        lhs: NodeId,
        rhs: NodeId,
        feedback: u8,
        slow_repr: Repr,
    ) -> Result<Option<SlowPaths<'a>>, CompileFailure> {
        let equality = comparison.equality();
        // NB: `x == null`: undefined, null and [[IsHTMLDDA]] objects are loosely
        //     equal to undefined and null, and nothing else is.
        if let Some(equal) = equality
            && comparison.is_loose()
        {
            let nullish = |builder: &Self, value: NodeId| {
                builder
                    .graph
                    .constant_value(value)
                    .is_some_and(|bits| bits == value::UNDEFINED || bits == value::NULL)
            };
            let other = if nullish(self, rhs) {
                Some(lhs)
            } else if nullish(self, lhs) {
                Some(rhs)
            } else {
                None
            };
            if let Some(other) = other {
                let other = self.tagged(other);
                let matches_nullish = self.typed_constant(u64::from(equal), Repr::Bool);
                let does_not_match = self.typed_constant(u64::from(!equal), Repr::Bool);
                let mut paths = self.start_slow_paths(Some(slow_repr))?;
                self.branch_to_next_case(&mut paths, BranchCondition::Nullish, &[other], true);
                self.end_hot_path(&mut paths, &[matches_nullish]);
                self.start_next_case(&mut paths);
                if self.runtime.no_htmldda_objects {
                    self.assume_no_htmldda_objects();
                } else {
                    let object = self.branch_to_next_case(&mut paths, BranchCondition::Object, &[other], true);
                    let address = self.cell_address(object);
                    self.branch_to_next_case(&mut paths, BranchCondition::HtmlDdaObject, &[address], true);
                    self.end_hot_path(&mut paths, &[matches_nullish]);
                    self.start_next_case(&mut paths);
                }
                self.end_hot_path(&mut paths, &[does_not_match]);
                return Ok(Some(paths));
            }
        }
        let int32s = feedback & arith_feedback::INT32 != 0 && self.may_be_int32(&[lhs, rhs]);
        let doubles = feedback & arith_feedback::DOUBLE != 0 && self.may_be_number(&[lhs, rhs]);
        let with_int32 = [lhs, rhs]
            .iter()
            .any(|value| self.int32_value_of(*value).is_some() || self.int32_constant_of(*value).is_some());
        let strings = feedback & arith_feedback::STRING != 0 && !with_int32;
        // NB: Strict equality with an int32 is false for anything but
        //     numbers.
        let strict_with_int32 = equality.is_some() && !comparison.is_loose() && with_int32;
        let identities = equality.is_some()
            && !comparison.is_loose()
            && !strict_with_int32
            && feedback & arith_feedback::IDENTITY_COMPARABLE != 0;
        if !int32s && !doubles && !strings && !strict_with_int32 && !identities {
            return Ok(None);
        }
        let mut paths = self.start_slow_paths(Some(slow_repr))?;
        let mut started = false;
        if int32s || strict_with_int32 {
            let (lhs, rhs) = (self.int32_on_path(&mut paths, lhs), self.int32_on_path(&mut paths, rhs));
            let result = self.emit(Op::Int32Compare { comparison }, &[lhs, rhs], Some(Repr::Bool));
            self.end_hot_path(&mut paths, &[result]);
            started = true;
        }
        if (doubles || strict_with_int32) && (!started || self.start_next_case(&mut paths)) {
            let (lhs, rhs) = (
                self.float64_on_path(&mut paths, lhs),
                self.float64_on_path(&mut paths, rhs),
            );
            let result = self.emit(Op::Float64Compare { comparison }, &[lhs, rhs], Some(Repr::Bool));
            self.end_hot_path(&mut paths, &[result]);
            started = true;
        }
        // A relational comparison with an integer converts null to zero and
        // undefined to NaN. Only null can give a true result on this path.
        if equality.is_none() && feedback & arith_feedback::OTHER != 0 && int32s {
            let integer = |id| self.graph.int32_constant(id).or_else(|| self.int32_constant_of(id));
            let nullish = match (integer(lhs), integer(rhs)) {
                (Some(n), None) => Some((rhs, comparison.compare_int32(n, 0))),
                (None, Some(n)) => Some((lhs, comparison.compare_int32(0, n))),
                _ => None,
            };
            if let Some((other, null_matches)) = nullish
                && self.start_next_case(&mut paths)
            {
                let other = self.tagged(other);
                self.branch_to_next_case(&mut paths, BranchCondition::Nullish, &[other], true);
                let result = if null_matches {
                    let null = self.constant(value::NULL);
                    self.emit(Op::TaggedEquals { equal: true }, &[other, null], Some(Repr::Bool))
                } else {
                    self.typed_constant(0, Repr::Bool)
                };
                self.end_hot_path(&mut paths, &[result]);
            }
        }
        if strings && (!started || self.start_next_case(&mut paths)) {
            let (lhs, rhs) = (self.tagged(lhs), self.tagged(rhs));
            let lhs = self.branch_to_next_case(&mut paths, BranchCondition::String, &[lhs], true);
            let rhs = self.branch_to_next_case(&mut paths, BranchCondition::String, &[rhs], true);
            let result = if let Some(equal) = equality {
                self.emit(Op::StringsEqual { equal }, &[lhs, rhs], Some(Repr::Bool))
            } else {
                let lhs = self.emit(Op::StringAddress, &[lhs], Some(Repr::Pointer));
                let rhs = self.emit(Op::StringAddress, &[rhs], Some(Repr::Pointer));
                let order = self.emit(Op::StringOrder, &[lhs, rhs], Some(Repr::Int32));
                let zero = self.int32_constant(0);
                self.emit(Op::Int32Compare { comparison }, &[order, zero], Some(Repr::Bool))
            };
            self.end_hot_path(&mut paths, &[result]);
            started = true;
        }
        // NB: Strict equality with a value of one of these kinds compares bits.
        if let Some(equal) = equality
            && identities
            && (!started || self.start_next_case(&mut paths))
        {
            let (lhs, rhs) = (self.tagged(lhs), self.tagged(rhs));
            self.branch_to_next_case(&mut paths, BranchCondition::IdentityComparable, &[lhs, rhs], true);
            let result = self.emit(Op::TaggedEquals { equal }, &[lhs, rhs], Some(Repr::Bool));
            self.end_hot_path(&mut paths, &[result]);
        }
        if strict_with_int32 && self.start_next_case(&mut paths) {
            let truth = self.typed_constant(u64::from(equality == Some(false)), Repr::Bool);
            self.end_hot_path(&mut paths, &[truth]);
        }
        if equality.is_some() && !comparison.is_loose() && self.start_cold_case(&mut paths) {
            let result = self.call_strictly_equals(comparison, lhs, rhs);
            self.end_hot_path(&mut paths, &[result]);
        }
        Ok(Some(paths))
    }
}
