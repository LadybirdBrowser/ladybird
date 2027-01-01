/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls of builtin functions the code knows (see `Intrinsic`) that compiled
//! code runs inline.

use super::Flow;
use super::GraphBuilder;
use super::atomics::ATOMICS_ACCESSES;
use super::checks::SlowPaths;
use super::data_views::DATA_VIEW_GETTERS;
use super::data_views::DATA_VIEW_SETTERS;
use super::inlining::InlineValue;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::bytecode::PropertyKeyTableIndex;
use crate::bytecode::SlotKind;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::Builtin;
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::Float64Function;
use crate::ir::Float64UnaryOp;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::PropertyTest;
use crate::ir::ShapeCheck;
use crate::ir::value;
use crate::snapshot::ArgumentShapeSnapshot;
use crate::snapshot::CellId;
use crate::snapshot::Forwarding;
use crate::snapshot::HelperOperand;
use crate::snapshot::HelperResult;
use crate::snapshot::Intrinsic;
use crate::snapshot::OwnKeysSnapshot;
use crate::snapshot::PrimitiveReceiver;
use crate::snapshot::ShapeSnapshot;
use crate::snapshot::call_feedback_flags;
use crate::snapshot::keyed_feedback_bits;
use crate::snapshot::value_feedback;
use ak::ZoneVec;
use libjs_abi::helper_call::NO_COLLECTION;
use libjs_abi::number::MAX_SAFE_INTEGER;

/// How the code knows that a call it builds through a runtime helper calls the builtin (see `build_helper_call()`).
#[derive(Debug, Clone, Copy)]
pub(super) enum HelperCallee {
    /// The site saw only the builtin, which the code checks the callee is.
    Feedback,
    /// The site called the builtin through `call_function`, the realm's `Function.prototype.call`, which the code
    /// checks the callee is, and `target`, the builtin, which it checks the `this` value is.
    ThroughCall { call_function: CellId, target: CellId },
    /// The site called `function`, which the code checks the callee is: the builtin bound to the value `this`, and to
    /// no arguments.
    Bound { function: CellId, this: u64 },
    /// The code knows the callee is the builtin, a function of the realm of the code.
    Known,
}

/// What a call of a string builtin that reads a character returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringCharacter {
    /// `String.prototype.charCodeAt`: the code unit.
    CodeUnit,
    /// `String.prototype.charAt`: the string of the code unit.
    String,
    /// `String.prototype.codePointAt`: the code point that starts at the code unit.
    CodePoint,
    /// `String.prototype.at`: the string of the code unit, counting negative indices from the end.
    At,
}

impl StringCharacter {
    /// The builtin function that returns the character.
    fn builtin(self) -> Builtin {
        match self {
            StringCharacter::CodeUnit => Builtin::StringPrototypeCharCodeAt,
            StringCharacter::String => Builtin::StringPrototypeCharAt,
            StringCharacter::CodePoint => Builtin::StringPrototypeCodePointAt,
            StringCharacter::At => Builtin::StringPrototypeAt,
        }
    }
}

/// An absolute code unit index or one that counts from the end when negative.
pub(super) enum StringIndex {
    Absolute(NodeId),
    Relative(NodeId),
}

/// How many values `try_build_array_push()` appends inline at most.
const MAX_INLINE_PUSHED_VALUES: usize = 8;

/// How many values `try_build_array_splice()` inserts through the helper at most, which takes them on the native
/// stack (see `MAX_INPUT_VALUES`).
const MAX_INLINE_SPLICED_VALUES: usize = crate::codegen::MAX_INPUT_VALUES;

/// How many arguments `try_build_string_concat()` concatenates inline at most.
const MAX_INLINE_CONCATENATED_STRINGS: usize = 4;

/// How many arguments `try_build_math_min_max()` compares inline at most.
const MAX_MIN_MAX_ARGUMENTS: usize = 8;

/// The functions of `Math` that compiled code computes inline as a
/// `Float64Unary`.
const MATH_UNARY_OPS: [(Builtin, Float64UnaryOp); 9] = [
    (Builtin::MathAbs, Float64UnaryOp::Abs),
    (Builtin::MathFloor, Float64UnaryOp::Floor),
    (Builtin::MathCeil, Float64UnaryOp::Ceil),
    (Builtin::MathRound, Float64UnaryOp::Round),
    (Builtin::MathTrunc, Float64UnaryOp::Trunc),
    (Builtin::MathSign, Float64UnaryOp::Sign),
    (Builtin::MathFround, Float64UnaryOp::Fround),
    (Builtin::MathF16round, Float64UnaryOp::F16round),
    (Builtin::MathSqrt, Float64UnaryOp::Sqrt),
];

/// What the functions of `String.prototype` that read a character return.
const STRING_CHARACTERS: [StringCharacter; 4] = [
    StringCharacter::CodeUnit,
    StringCharacter::String,
    StringCharacter::CodePoint,
    StringCharacter::At,
];

/// A method lookup and call that consume the receiver and method in this block.
struct FollowingCall<'a> {
    property: PropertyKeyTableIndex,
    cache: usize,
    call_feedback: u16,
    dst: Operand,
    arguments: &'a [Operand],
}

impl<'a> GraphBuilder<'a, '_> {
    /// Calls the packed-array splice helper without a native frame. It
    /// declines before doing anything observable for receivers or species
    /// constructors that require the ordinary call.
    pub(super) fn try_build_array_splice(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        if arguments.len() < 2
            || arguments.len() > 2 + MAX_INLINE_SPLICED_VALUES
            || self.runtime.array_splice == 0
            || self.peek_intrinsic_callee(*call_feedback) != Some(Intrinsic::ArrayPrototypeSplice)
            || self.holds_virtual_arguments(*this_value)
            || arguments.iter().any(|argument| self.holds_virtual_arguments(*argument))
        {
            return Ok(None);
        }
        if !self.calls_native_of_own_realm(*call_feedback)
            || self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let receiver = self.read(*this_value)?;
        let mut inputs = self.node_list();
        inputs.push(receiver);
        for (index, argument) in arguments.iter().enumerate() {
            let value = self.read(*argument)?;
            inputs.push(if index < 2 {
                self.int32_or_slow_path(&mut slow_paths, value)
            } else {
                value
            });
        }
        // OPTIMIZATION: Programs mostly splice to change the array, and do not use the array of the removed elements.
        let live = self.live_out(self.function.instruction_index);
        let returns_removed = self
            .function
            .layout
            .tracked_index(*dst)
            .is_none_or(|slot| live.contains(slot));
        self.release_slot_set(live);
        let result = self.emit(Op::CallArraySplice { returns_removed }, &inputs, Some(Repr::Tagged));
        self.release_node_list(inputs);
        let result = self.branch_if_empty(&mut slow_paths, result);
        self.finish(slow_paths, result, *dst).map(Some)
    }

    /// Builds a `Call` whose feedback saw a builtin that compiled code runs
    /// inline: a function of `Math` that computes with numbers,
    /// `String.prototype.charAt`, `charCodeAt`, `codePointAt`, `at` and
    /// `concat`, `String.fromCharCode`, `Array.prototype.at`, an accessor of
    /// `DataView.prototype`, or a function of `Atomics` (but the waits and
    /// `notify`).
    /// Returns `None`, having built nothing, if it is no such call.
    pub(super) fn try_build_builtin_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return Ok(None);
        };
        if core::iter::once(&this_value)
            .chain(arguments)
            .any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        // NB: Only calls with as many arguments as the builtin reads take the inline path. The code calls the
        //     builtin directly for others, which are rare, and the slow path of the inline path would not.
        if let Some(intrinsic @ (Intrinsic::StringFromCharCode | Intrinsic::StringFromCodePoint)) =
            feedback.target_intrinsic
            && arguments.len() == 1
        {
            return self.try_build_string_from_char_code(intrinsic, call_feedback, dst, callee, arguments[0]);
        }
        if feedback.target_intrinsic == Some(Intrinsic::StringPrototypeConcat)
            && arguments.len() <= MAX_INLINE_CONCATENATED_STRINGS
        {
            return self.try_build_string_concat(call_feedback, dst, callee, this_value, arguments);
        }
        let Some(builtin) = feedback.target_builtin else {
            return Ok(None);
        };
        if let Some(function) = Float64Function::of_math_builtin(builtin) {
            if arguments.len() != function.argument_count() {
                return Ok(None);
            }
            return self
                .build_math_call(builtin, function, dst, callee, arguments, call_feedback)
                .map(Some);
        }
        if builtin == Builtin::MathHypot {
            let function = match arguments.len() {
                2 => Float64Function::Hypot2,
                3 => Float64Function::Hypot3,
                4 => Float64Function::Hypot4,
                _ => return Ok(None),
            };
            return self
                .build_math_call(builtin, function, dst, callee, arguments, call_feedback)
                .map(Some);
        }
        // NB: Getters take an index and a byte order, and setters a value between them.
        for (accessors, is_setter) in [(&DATA_VIEW_GETTERS, false), (&DATA_VIEW_SETTERS, true)] {
            let Some(&(_, element)) = accessors.iter().find(|(id, _)| *id == builtin) else {
                continue;
            };
            let required = 1 + usize::from(is_setter);
            if !(required..=required + 1).contains(&arguments.len()) {
                return Ok(None);
            }
            return self
                .build_data_view_access(
                    builtin,
                    element,
                    is_setter,
                    dst,
                    callee,
                    this_value,
                    arguments,
                    call_feedback,
                )
                .map(Some);
        }
        if let Some(&(_, op)) = ATOMICS_ACCESSES.iter().find(|(id, _)| *id == builtin) {
            if arguments.len() != 2 + op.operand_count() {
                return Ok(None);
            }
            return self
                .build_atomics_access(builtin, op, dst, callee, arguments, call_feedback)
                .map(Some);
        }
        // NB: Atomics.pause reads no arguments.
        if builtin == Builtin::AtomicsPause {
            return self.build_atomics_pause(dst, callee, call_feedback).map(Some);
        }
        if arguments.len() <= 1
            && let Some(&character) = STRING_CHARACTERS
                .iter()
                .find(|character| character.builtin() == builtin)
        {
            return self
                .build_string_character(
                    character,
                    dst,
                    callee,
                    this_value,
                    arguments.first().copied(),
                    call_feedback,
                )
                .map(Some);
        }
        let &[first] = arguments else {
            return Ok(None);
        };
        if builtin == Builtin::AtomicsIsLockFree {
            return self
                .build_atomics_is_lock_free(dst, callee, first, call_feedback)
                .map(Some);
        }
        if let Some(&(_, op)) = MATH_UNARY_OPS.iter().find(|(id, _)| *id == builtin) {
            return self
                .build_math_function(builtin, op, dst, callee, first, call_feedback)
                .map(Some);
        }
        if builtin == Builtin::MathClz32 {
            return self.build_math_clz32(dst, callee, first, call_feedback).map(Some);
        }
        if builtin == Builtin::ArrayPrototypeAt {
            return self
                .build_array_at(dst, callee, this_value, first, call_feedback)
                .map(Some);
        }
        Ok(None)
    }

    /// Starts building a `Call` of `builtin` (like a `Math` function for
    /// numbers) inline, which continues where `callee` is the builtin of any
    /// realm. The instruction's slow path, which calls the callee, handles
    /// everything else, or the code exits there where that did not happen
    /// before. A site that only saw the builtin checks that `callee` is the
    /// function it saw instead. Returns the callee's value and the slow
    /// paths.
    pub(super) fn start_builtin_call(
        &mut self,
        builtin: Builtin,
        callee: Operand,
        call_feedback: u16,
    ) -> Result<(NodeId, SlowPaths<'a>), CompileFailure> {
        let target = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_builtin(builtin))
            .filter(|_| self.may_speculate(ExitKind::BadCallTarget));
        if let Some(target) = target {
            self.check_callee(callee, target)?;
        }
        let callee = self.read(callee)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        if target.is_none() {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Builtin(builtin), &[callee], true);
        }
        Ok((callee, slow_paths))
    }

    /// Builds `Math.<op>(argument)`, a `Call` of the builtin, for numbers
    /// (see `start_builtin_call()`).
    pub(super) fn build_math_function(
        &mut self,
        builtin: Builtin,
        op: Float64UnaryOp,
        dst: Operand,
        callee: Operand,
        argument: Operand,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, mut slow_paths) = self.start_builtin_call(builtin, callee, call_feedback)?;
        let argument = self.read(argument)?;
        let result = if let Some(integer) = self.int32_value_of(argument) {
            self.build_int32_math_function(&mut slow_paths, op, integer)
        } else if let Some(double) = self.float64_value_of(argument) {
            let result = self.emit(Op::Float64Unary { op }, &[double], Some(Repr::Float64));
            self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged))
        } else {
            // NB: Int32 arguments, then doubles.
            let (int32, other) = self.branch_both_ways(BranchCondition::Int32Value, &[argument]);
            self.block = other;
            let double = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Double, &[argument], true);
            let double = self.emit(Op::UnboxDouble, &[double], Some(Repr::Float64));
            let result = self.emit(Op::Float64Unary { op }, &[double], Some(Repr::Float64));
            let double_result = self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged));
            let double = self.block;

            self.block = int32;
            let integer = self.refine(BranchCondition::Int32Value, true, &[argument]);
            let integer = self.emit(Op::UnboxInt32, &[integer], Some(Repr::Int32));
            let int32_result = self.build_int32_math_function(&mut slow_paths, op, integer);
            let int32 = self.block;

            self.join_blocks(&[int32, double]);
            self.add_phi(&[int32_result, double_result])
        };
        self.finish(slow_paths, result, dst)
    }

    /// Builds `Math.clz32(argument)`, a `Call` of the builtin, for numbers
    /// (see `start_builtin_call()`): the leading zero bits of ToInt32 of the
    /// number, whose bits are those of its ToUint32.
    fn build_math_clz32(
        &mut self,
        dst: Operand,
        callee: Operand,
        argument: Operand,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, mut slow_paths) = self.start_builtin_call(Builtin::MathClz32, callee, call_feedback)?;
        let argument = self.read(argument)?;
        let integer = match self.float64_value_of(argument) {
            Some(double) => self.emit(Op::Float64ToInt32, &[double], Some(Repr::Int32)),
            None => self.int32_of_operand_on_path(&mut slow_paths, argument, true, BranchCondition::Int32Value),
        };
        let count = self.emit(Op::Int32CountLeadingZeros, &[integer], Some(Repr::Int32));
        let result = self.emit(Op::BoxInt32, &[count], Some(Repr::Tagged));
        self.finish(slow_paths, result, dst)
    }

    /// Builds `Math.<function>(arguments...)`, a `Call` of the builtin, for
    /// numbers (see `start_builtin_call()`): the code calls the runtime's
    /// function of doubles for it, which only computes, so nothing after
    /// the call forgets what it knew. `Math.random()` takes no number: the
    /// code draws one from the generator of the callee's realm, which
    /// changes nothing but the state of that generator.
    pub(super) fn build_math_call(
        &mut self,
        builtin: Builtin,
        function: Float64Function,
        dst: Operand,
        callee: Operand,
        arguments: &[Operand],
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (callee, mut slow_paths) = self.start_builtin_call(builtin, callee, call_feedback)?;
        let mut numbers = self.node_list();
        for argument in arguments {
            let value = self.read(*argument)?;
            numbers.push(self.float64_of_number(&mut slow_paths, value));
        }
        if function == Float64Function::Random {
            let address = self.cell_address(callee);
            numbers.push(address);
        }
        // NB: exp_double() of the runtime squares a number by multiplying it too.
        let is_square = if function == Float64Function::Pow {
            let exponent = self.read(arguments[1])?;
            self.int32_constant_of(exponent) == Some(2)
        } else {
            false
        };
        let result = if is_square {
            let base = numbers[0];
            self.emit(
                Op::Float64Binary { op: BinaryOp::Mul },
                &[base, base],
                Some(Repr::Float64),
            )
        } else {
            self.emit(Op::CallFloat64Function { function }, &numbers, Some(Repr::Float64))
        };
        self.release_node_list(numbers);
        let result = self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged));
        self.finish(slow_paths, result, dst)
    }

    /// The `Repr::Int32` value of `value`, if it is known to be an int32:
    /// itself, or what it boxes.
    pub(super) fn int32_value_of(&self, value: NodeId) -> Option<NodeId> {
        let node = self.graph.node(value);
        match (node.repr, &node.op) {
            (Some(Repr::Int32), _) => Some(value),
            (_, Op::BoxInt32) => Some(node.inputs[0]),
            _ => None,
        }
    }

    /// The `Repr::Float64` value of `value`, if it is known to be a double:
    /// itself, or what it boxes.
    pub(super) fn float64_value_of(&self, value: NodeId) -> Option<NodeId> {
        let node = self.graph.node(value);
        match (node.repr, &node.op) {
            (Some(Repr::Float64), _) => Some(value),
            (_, Op::BoxFloat64) => Some(node.inputs[0]),
            _ => None,
        }
    }

    /// The `Repr::Float64` of the `Repr::Int32` `integer`.
    pub(super) fn int32_to_float64(&mut self, integer: NodeId) -> NodeId {
        match self.graph.constant_value(integer) {
            Some(bits) => self.typed_constant(f64::from((bits as u32).cast_signed()).to_bits(), Repr::Float64),
            None => self.emit(Op::Int32ToFloat64, &[integer], Some(Repr::Float64)),
        }
    }

    /// `value` as a `Repr::Float64`, where it is a number, taking a slow
    /// path of `slow_paths` otherwise.
    pub(super) fn float64_of_number(&mut self, slow_paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        self.float64_of(value, |builder, condition, inputs| {
            builder.branch_to_slow_path(slow_paths, condition, inputs, true)
        })
    }

    /// `value` as a `Repr::Int32`, where it is an int32, taking a slow path
    /// of `slow_paths` otherwise.
    pub(super) fn int32_or_slow_path(&mut self, slow_paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        if let Some(integer) = self.int32_value_of(value) {
            return integer;
        }
        let value = self.tagged(value);
        let refined = self.branch_to_slow_path(slow_paths, BranchCondition::Int32Value, &[value], true);
        self.emit(Op::UnboxInt32, &[refined], Some(Repr::Int32))
    }

    /// Branches on whether the tagged `value` is an int32, and if not on
    /// whether it is a double, where `otherwise` branches on that (and
    /// returns the refinement of the value where it is one). The value of
    /// the int32 case is `int32` of its `Repr::Int32`, that of the double
    /// case `double` of its `Repr::Float64`. Returns the phi of those, of
    /// `repr`.
    pub(super) fn on_int32_or_double(
        &mut self,
        value: NodeId,
        repr: Repr,
        int32: fn(&mut Self, NodeId) -> NodeId,
        double: fn(&mut Self, NodeId) -> NodeId,
        otherwise: impl FnOnce(&mut Self, BranchCondition, &[NodeId]) -> NodeId,
    ) -> NodeId {
        self.on_integer_or_double(BranchCondition::Int32Value, value, repr, int32, double, otherwise)
    }

    /// Like `on_int32_or_double()`, with `integer` deciding the first case:
    /// values whose low 32 bits `UnboxInt32` can use directly.
    pub(super) fn on_integer_or_double(
        &mut self,
        integer: BranchCondition,
        value: NodeId,
        repr: Repr,
        int32: fn(&mut Self, NodeId) -> NodeId,
        double: fn(&mut Self, NodeId) -> NodeId,
        otherwise: impl FnOnce(&mut Self, BranchCondition, &[NodeId]) -> NodeId,
    ) -> NodeId {
        let (int32_block, other) = self.branch_both_ways(integer, &[value]);
        self.block = int32_block;
        let refined = self.refine(integer, true, &[value]);
        let integer = self.emit(Op::UnboxInt32, &[refined], Some(Repr::Int32));
        let int32_value = int32(self, integer);
        let int32_end = self.block;

        self.block = other;
        let refined = otherwise(self, BranchCondition::Double, &[value]);
        let number = self.emit(Op::UnboxDouble, &[refined], Some(Repr::Float64));
        let double_value = double(self, number);
        let double_end = self.block;

        self.join_blocks(&[int32_end, double_end]);
        let phi = self.add_phi(&[int32_value, double_value]);
        self.graph.nodes[phi.index()].repr = Some(repr);
        phi
    }

    /// The tagged result of `Math.<op>(integer)` of a `Repr::Int32`
    /// `integer`: itself for the functions that round, where it may stand
    /// for the result (see `may_stand_for_result()`), the integer clamped
    /// to -1 and 1 for its sign, and the absolute value but for the
    /// smallest int32, whose absolute value is no int32 and goes to a slow
    /// path of `slow_paths`.
    fn build_int32_math_function(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        op: Float64UnaryOp,
        integer: NodeId,
    ) -> NodeId {
        match op {
            Float64UnaryOp::Floor | Float64UnaryOp::Ceil | Float64UnaryOp::Round | Float64UnaryOp::Trunc
                if crate::passes::may_stand_for_result(&self.graph, integer) =>
            {
                self.tagged(integer)
            }
            // NB: Negating the smallest int32 overflows, and exits.
            Float64UnaryOp::Abs if self.may_speculate(ExitKind::Overflow) => {
                let zero = self.int32_constant(0);
                let negated = self.int32_binary(BinaryOp::Sub, zero, integer);
                let result = self.emit(Op::Int32Max, &[integer, negated], Some(Repr::Int32));
                self.tagged(result)
            }
            Float64UnaryOp::Sign => {
                let (one, minus_one) = (self.int32_constant(1), self.int32_constant(-1));
                let at_most_one = self.emit(Op::Int32Min, &[integer, one], Some(Repr::Int32));
                let result = self.emit(Op::Int32Max, &[at_most_one, minus_one], Some(Repr::Int32));
                self.tagged(result)
            }
            Float64UnaryOp::Abs => {
                let smallest = self.int32_constant(i32::MIN);
                let integer = self.branch_to_slow_path(
                    slow_paths,
                    BranchCondition::Int32(Comparison::StrictlyEquals),
                    &[integer, smallest],
                    false,
                );
                let result = self.emit(Op::Int32Abs, &[integer], Some(Repr::Int32));
                self.tagged(result)
            }
            Float64UnaryOp::Sqrt
            | Float64UnaryOp::Fround
            | Float64UnaryOp::F16round
            | Float64UnaryOp::Negate
            | Float64UnaryOp::Floor
            | Float64UnaryOp::Ceil
            | Float64UnaryOp::Round
            | Float64UnaryOp::Trunc => {
                let double = self.int32_to_float64(integer);
                let result = self.emit(Op::Float64Unary { op }, &[double], Some(Repr::Float64));
                self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged))
            }
        }
    }

    /// Build charAt, charCodeAt, codePointAt and at calls on strings.
    /// Missing, null and undefined indices all start at zero. For
    /// conversions that can run user code, fall back to the original
    /// call with its original argument count.
    pub(super) fn build_string_character(
        &mut self,
        character: StringCharacter,
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        argument: Option<Operand>,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let builtin = character.builtin();
        let callee = self.read(callee)?;
        let string = self.read(this_value)?;
        let index = argument.map(|operand| self.read(operand)).transpose()?;
        // NB: A callee that is the constant the site saw is the builtin.
        let is_builtin = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_builtin(builtin))
            .is_some_and(|target| self.graph.constant_value(callee) == Some(self.boxed_object(target)));
        let code_unit = if is_builtin && matches!(character, StringCharacter::At | StringCharacter::String) {
            self.following_code_unit_read(dst)?
        } else {
            None
        };
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        // An in-bounds charCodeAt or codePointAt on a string returns an int32 without running user code.
        // Keep that knowledge through character scans until this call site needs the fallback.
        if code_unit.is_some()
            || (is_builtin && matches!(character, StringCharacter::CodeUnit | StringCharacter::CodePoint))
        {
            self.exit_instead_of_slow_path(&mut slow_paths);
        }
        if !is_builtin {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Builtin(builtin), &[callee], true);
        }
        let index = self.string_character_index(&mut slow_paths, index);
        // OPTIMIZATION: A check, unlike a branch to a slow path, can leave a
        //               loop along with the address and length it guards.
        let string = if self.may_speculate(ExitKind::BadType) {
            self.emit_checked(Op::CheckString, &[string], None)
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[string], true)
        };
        let index = if character == StringCharacter::At {
            StringIndex::Relative(index)
        } else {
            StringIndex::Absolute(index)
        };
        let method = if code_unit.is_some() {
            StringCharacter::CodeUnit
        } else {
            character
        };
        let result = self.read_string_character(&mut slow_paths, string, index, Some(method));
        self.finish(slow_paths, result, code_unit.unwrap_or(dst))
    }

    /// Only fold operations from this block that have run in the interpreter.
    pub(super) fn following_instruction(&self, distance: usize) -> Option<Instruction<'a>> {
        let block = self.function.cfg.block_for_pc(self.function.pc)?;
        let end = self.function.cfg.blocks[block].instructions.end;
        let next = self.function.instructions[..end].get(self.function.instruction_index + distance)?;
        self.instruction_has_run(next).then_some(next.instruction)
    }

    fn following_method_call(&mut self, receiver: Operand) -> Option<FollowingCall<'a>> {
        let Instruction::GetById {
            base,
            dst: method,
            property,
            cache,
            ..
        } = self.following_instruction(1)?
        else {
            return None;
        };
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = self.following_instruction(2)?
        else {
            return None;
        };
        let index = self.function.instruction_index + 2;
        if base != receiver
            || this_value != receiver
            || method == receiver
            || callee != method
            || !self.consumed_by_read(receiver, index, dst)
            || !self.consumed_by_read(method, index, dst)
        {
            return None;
        }
        Some(FollowingCall {
            property,
            cache: cache as usize,
            call_feedback,
            dst,
            arguments,
        })
    }

    /// A single code unit immediately read back with charCodeAt(0) or
    /// codePointAt(0) needs no intermediate string, even for a surrogate.
    /// Guard the lookup with the same prototype watchpoint as GetById.
    /// All failures, including out-of-bounds indices, must exit at the
    /// original character access before any user code can run.
    pub(super) fn following_code_unit_read(&mut self, character: Operand) -> Result<Option<Operand>, CompileFailure> {
        if !self.may_speculate(ExitKind::SlowPath) {
            return Ok(None);
        }
        let Some(call) = self.following_method_call(character) else {
            return Ok(None);
        };
        let caches = &self.snapshot[self.function.executable.property_caches];
        let Some(property) = caches.get(call.cache).and_then(|entry| entry.primitive_property) else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(call.call_feedback) else {
            return Ok(None);
        };
        if property.receiver != PrimitiveReceiver::String
            || ![Builtin::StringPrototypeCharCodeAt, Builtin::StringPrototypeCodePointAt]
                .iter()
                .any(|&builtin| feedback.monomorphic_builtin(builtin) == Some(property.result))
        {
            return Ok(None);
        }
        match call.arguments {
            [] => {}
            [argument] if matches!(self.function.layout.slot_kind(*argument), SlotKind::Constant(_)) => {
                let position = self.read(*argument)?;
                if self.graph.constant_value(position) != Some(value::int32(0)) {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        self.assume_watchpoint_set_valid(property.watchpoint);
        self.function.skipped_instructions = 2;
        Ok(Some(call.dst))
    }

    /// ToIntegerOrInfinity converts both null and undefined to zero.
    /// Get the ordinary int32 index on the hot path and leave other
    /// conversions, which may call user code, to the instruction.
    fn string_character_index(&mut self, slow_paths: &mut SlowPaths<'a>, index: Option<NodeId>) -> NodeId {
        let Some(index) = index else {
            return self.int32_constant(0);
        };
        if let Some(integer) = self.int32_value_of(index) {
            return integer;
        }
        match self.graph.constant_value(index) {
            Some(value::UNDEFINED | value::NULL) => return self.int32_constant(0),
            Some(_) => return self.int32_or_slow_path(slow_paths, index),
            None => {}
        }

        let index = self.tagged(index);
        let (integer, other) = self.branch_with_cold_side(BranchCondition::Int32Value, &[index], true);
        self.block = integer;
        let refined = self.refine(BranchCondition::Int32Value, true, &[index]);
        let position = self.emit(Op::UnboxInt32, &[refined], Some(Repr::Int32));

        self.block = other;
        self.branch_to_slow_path(slow_paths, BranchCondition::Nullish, &[index], true);
        let zero = self.int32_constant(0);
        self.join_blocks(&[integer, self.block]);
        let phi = self.add_phi(&[position, zero]);
        self.graph.nodes[phi.index()].repr = Some(Repr::Int32);
        phi
    }

    /// Builds `this_value.at(argument)`, a `Call` of
    /// `Array.prototype.at`, for arrays with packed or holey elements and
    /// int32 indices, if `callee` is the builtin of any realm: an index
    /// that is negative counts from the end of the array, an element that
    /// the array has is the result, and an index outside the array gives
    /// `undefined`, which the builtin returns without a Get. The
    /// instruction's slow path, which calls the callee, handles everything
    /// else, like holes and elements past the capacity, whose Get reads the
    /// prototype chain.
    fn build_array_at(
        &mut self,
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        argument: Operand,
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let builtin = Builtin::ArrayPrototypeAt;
        let callee = self.read(callee)?;
        let object = self.read(this_value)?;
        let index = self.read(argument)?;
        // NB: A callee that is the constant the site saw is the builtin.
        let is_builtin = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_builtin(builtin))
            .is_some_and(|target| self.graph.constant_value(callee) == Some(self.boxed_object(target)));
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        if !is_builtin {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Builtin(builtin), &[callee], true);
        }
        let index = self.int32_or_slow_path(&mut slow_paths, index);
        // NB: Arrays have a magical length, which is their length. Their elements of these kinds are own data
        //     properties, which a Get reads without running code.
        let kind = ElementsKind::Holey;
        let object = self.branch_unless_elements_kind(&mut slow_paths, object, kind.including_shared());
        let address = self.cell_address(object);
        let address = self.branch_to_slow_path(&mut slow_paths, BranchCondition::MagicalLength, &[address], true);
        let length = self.emit(Op::LoadElementsLength, &[address], Some(Repr::Int32));
        // NB: Lengths of 2^31 or more are negative as int32 values, and take the slow path, so that the sum below
        //     stays an int32 and the unsigned comparisons with the length are comparisons of numbers.
        let zero = self.int32_constant(0);
        let length = self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::Int32(Comparison::GreaterThanEquals),
            &[length, zero],
            true,
        );
        // NB: The length where the index is negative (all of whose bits its sign makes), and 0 otherwise.
        let thirty_one = self.int32_constant(31);
        let sign = self.int32_binary(BinaryOp::RightShift, index, thirty_one);
        let offset = self.int32_binary(BinaryOp::BitwiseAnd, sign, length);
        let index = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Add },
            &[index, offset],
            Some(Repr::Int32),
        );
        let (storage, bound) = self.element_storage_and_bound(kind, address);
        let (inside, outside) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, bound]);
        self.block = outside;
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::IndexInBounds, &[index, length], false);
        let undefined = self.constant(crate::ir::value::UNDEFINED);
        self.end_hot_path(&mut slow_paths, &[undefined]);
        self.block = inside;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, bound]);
        let element = self.load_element(kind, storage, index);
        let element = self.tagged(element);
        let element = self.branch_if_empty(&mut slow_paths, element);
        self.end_hot_path(&mut slow_paths, &[element]);
        let result = self.join_hot_paths(slow_paths).expect("the instruction has a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// Return the known result of an out-of-range call without repeating
    /// the builtin and receiver checks in the runtime. Keyed loads can
    /// find inherited properties, so they still need the slow path.
    fn string_index(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        index: NodeId,
        length: NodeId,
        method: Option<StringCharacter>,
    ) -> NodeId {
        use crate::ir::value;
        let condition = BranchCondition::IndexInBounds;
        let inputs = &[index, length];
        let outside = match method {
            Some(StringCharacter::At) => value::UNDEFINED,
            Some(StringCharacter::String) if self.runtime.layout.empty_string != 0 => self.runtime.layout.empty_string,
            // NB: Preserve the integer result of an in-bounds character scan
            //     until this site has taken a slow path.
            Some(StringCharacter::CodeUnit) if !self.may_speculate(ExitKind::SlowPath) => value::CANONICAL_NAN,
            Some(StringCharacter::CodePoint) if !self.may_speculate(ExitKind::SlowPath) => value::UNDEFINED,
            _ => return self.branch_to_slow_path(slow_paths, condition, inputs, true),
        };
        let (inside, out_of_bounds) = self.branch_with_cold_side(condition, inputs, true);
        self.block = out_of_bounds;
        let result = self.constant(outside);
        self.end_hot_path(slow_paths, &[result]);
        self.block = inside;
        self.refine(condition, true, inputs)
    }

    /// Read a character from a checked string. Keep the index origin independent of
    /// the result, since a single-unit slice and at() handle missing units differently.
    pub(super) fn read_string_character(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        string: NodeId,
        index: StringIndex,
        method: Option<StringCharacter>,
    ) -> NodeId {
        let address = self.emit(Op::StringAddress, &[string], Some(Repr::Pointer));
        let length = self.int32_string_length(slow_paths, address);
        let index = match index {
            StringIndex::Absolute(index) => index,
            StringIndex::Relative(index) => {
                // NB: The length where the index is negative (all of whose bits its sign makes), and 0 otherwise. The sum
                //     of a negative int32 and a length below 2^31 is an int32.
                let thirty_one = self.int32_constant(31);
                let sign = self.int32_binary(BinaryOp::RightShift, index, thirty_one);
                let offset = self.int32_binary(BinaryOp::BitwiseAnd, sign, length);
                self.emit(
                    Op::Int32WrappingBinary { op: BinaryOp::Add },
                    &[index, offset],
                    Some(Repr::Int32),
                )
            }
        };
        let index = self.string_index(slow_paths, index, length, method);
        let (unit, intrinsic) = if method == Some(StringCharacter::CodePoint) {
            let point = self.emit(Op::LoadStringCodePoint, &[address, index, length], Some(Repr::Int32));
            (point, Intrinsic::StringCodePointAt)
        } else {
            let unit = self.emit(Op::LoadStringCodeUnit, &[address, index], Some(Repr::Int32));
            (unit, Intrinsic::StringCodeUnitAt)
        };
        let zero = self.int32_constant(0);
        let condition = BranchCondition::Int32(Comparison::GreaterThanEquals);
        let inputs = &[unit, zero];
        let number = if (self.runtime.helper_calls.0)(intrinsic) == 0 {
            self.branch_to_slow_path(slow_paths, condition, inputs, true)
        } else {
            let (hot, deferred) = self.branch_with_cold_side(condition, inputs, true);
            self.block = hot;
            let number = self.refine(condition, true, inputs);
            self.block = deferred;
            let resolved = self.emit(Op::CallIntrinsic { intrinsic }, &[string, index], Some(Repr::Int32));
            self.join_blocks(&[hot, deferred]);
            let phi = self.add_phi(&[number, resolved]);
            self.graph.nodes[phi.index()].repr = Some(Repr::Int32);
            phi
        };
        if matches!(method, Some(StringCharacter::CodeUnit | StringCharacter::CodePoint)) {
            self.emit(Op::BoxInt32, &[number], Some(Repr::Tagged))
        } else {
            self.character_string(slow_paths, number)
        }
    }

    /// Reuse a Latin-1 string from the VM table or look up a wider character
    /// without repeating the indexed read in the slow path.
    pub(super) fn character_string(&mut self, slow_paths: &mut SlowPaths<'a>, code_unit: NodeId) -> NodeId {
        let limit = self.int32_constant(0x100);
        let latin1 = BranchCondition::Int32(Comparison::LessThan);
        let inputs = &[code_unit, limit];
        let intrinsic = Intrinsic::StringFromWideCodeUnit;
        if (self.runtime.helper_calls.0)(intrinsic) == 0 {
            let code_unit = self.branch_to_slow_path(slow_paths, latin1, inputs, true);
            return self.emit(Op::SingleCharacterString, &[code_unit], Some(Repr::Tagged));
        }

        let (hot, cold) = self.branch_with_cold_side(latin1, inputs, true);
        self.block = hot;
        let byte = self.refine(latin1, true, inputs);
        let cached = self.emit(Op::SingleCharacterString, &[byte], Some(Repr::Tagged));

        self.block = cold;
        let wide = self.emit(Op::CallIntrinsic { intrinsic }, &[code_unit], Some(Repr::Tagged));
        self.join_blocks(&[hot, cold]);
        self.add_phi(&[cached, wide])
    }

    /// Builds `array.push(...values)`, a `Call` of up to
    /// `MAX_INLINE_PUSHED_VALUES` values whose callee is known to be
    /// `Array.prototype.push`, for arrays it appends to without any
    /// observable step, and exits for anything else: the values become the
    /// next elements where the elements have room for all of them, and a
    /// cold block calls the runtime to append them one by one, growing the
    /// elements, otherwise. Returns `None`, having built nothing, if it is
    /// not such a call.
    pub(super) fn try_build_array_push(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        if arguments.is_empty()
            || arguments.len() > MAX_INLINE_PUSHED_VALUES
            || !self.may_speculate(ExitKind::SlowPath)
            || !self.may_speculate(ExitKind::Overflow)
            || self.holds_virtual_arguments(*this_value)
            || arguments.iter().any(|value| self.holds_virtual_arguments(*value))
        {
            return Ok(None);
        }
        if !self.arrays_inherit_no_elements() || self.constant_intrinsic(*callee) != Some(Intrinsic::ArrayPrototypePush)
        {
            return Ok(None);
        }
        let receiver = self.read(*this_value)?;
        let mut values = self.node_list();
        for value in *arguments {
            values.push(self.read(*value)?);
        }
        self.assume_arrays_inherit_no_elements();
        let address = self.cell_address(receiver);
        let receiver = self.emit_checked(Op::CheckAppendableArray, &[receiver, address], Some(Repr::Tagged));
        let array = self.cell_address(receiver);
        let length = self.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
        // Holey arrays may have a length of up to 2^32 - 1. Leave those above i32::MAX
        // to the builtin, since appending can reach non-index keys and throw.
        let length = self.emit_checked(Op::CheckNonNegativeInt32, &[length], Some(Repr::Int32));
        let capacity = self.emit(Op::LoadElementsCapacity, &[array], Some(Repr::Int32));
        let (room_condition, room_inputs) = if values.len() == 1 {
            (BranchCondition::IndexInBounds, &[length, capacity])
        } else {
            // Capacity and length both fit in a non-negative int32, so their difference fits too.
            let room = self.emit(
                Op::Int32WrappingBinary { op: BinaryOp::Sub },
                &[capacity, length],
                Some(Repr::Int32),
            );
            let count = self.int32_constant(values.len() as i32);
            (BranchCondition::Int32(Comparison::GreaterThanEquals), &[room, count])
        };
        let (hot, cold) = self.branch_with_cold_side(room_condition, room_inputs, true);
        self.block = cold;
        let mut pushed = None;
        for value in &values {
            pushed = Some(self.emit(Op::CallArrayPush, &[receiver, *value], Some(Repr::Tagged)));
        }
        let pushed = pushed.expect("there are values to push");
        let cold = self.block;
        self.block = hot;
        let mut new_length = if values.len() == 1 {
            self.refine(room_condition, true, room_inputs)
        } else {
            length
        };
        for &value in &values {
            new_length = self.emit(Op::AppendElement, &[array, new_length, value], Some(Repr::Int32));
        }
        self.release_node_list(values);
        let new_length = self.emit(Op::BoxInt32, &[new_length], Some(Repr::Tagged));
        let hot = self.block;
        self.join_blocks(&[hot, cold]);
        let length = self.add_phi(&[new_length, pushed]);
        self.write(*dst, length)?;
        Ok(Some(Flow::Continue))
    }

    /// Builds `array.pop()`, a `Call` whose callee is known to be
    /// `Array.prototype.pop`, for arrays that `Array.prototype.push` appends
    /// to without any observable step, and exits for anything else: an empty
    /// array gives `undefined`, and dense elements give their last one,
    /// which the code takes where the runtime keeps the elements. Where it
    /// would give memory back, which it does for elements with a capacity
    /// above `RuntimeLayout::indexed_elements_max_cell_capacity` that keep a
    /// third of it or less in use, and for arrays without indexed storage
    /// whose length is not 0, the call's slow path runs. Returns `None`,
    /// having built nothing, if it is not such a call.
    pub(super) fn try_build_array_pop(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            dst,
            callee,
            this_value,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::SlowPath)
            || self.holds_virtual_arguments(this_value)
            || !self.arrays_inherit_no_elements()
            || self.constant_intrinsic(callee) != Some(Intrinsic::ArrayPrototypePop)
        {
            return Ok(None);
        }
        let receiver = self.read(this_value)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.assume_arrays_inherit_no_elements();
        let address = self.cell_address(receiver);
        let receiver = self.emit_checked(Op::CheckAppendableArray, &[receiver, address], Some(Repr::Tagged));
        let array = self.cell_address(receiver);
        let length = self.emit(Op::LoadElementsLength, &[array], Some(Repr::Int32));
        let zero = self.int32_constant(0);
        let (empty, not_empty) =
            self.branch_both_ways(BranchCondition::Int32(Comparison::StrictlyEquals), &[length, zero]);
        self.block = empty;
        let undefined = self.constant(crate::ir::value::UNDEFINED);
        self.end_hot_path(&mut slow_paths, &[undefined]);

        self.block = not_empty;
        let one = self.int32_constant(1);
        let new_length = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Sub },
            &[length, one],
            Some(Repr::Int32),
        );
        // NB: Holey arrays may have a length greater than their capacity.
        let capacity = self.emit(Op::LoadElementsCapacity, &[array], Some(Repr::Int32));
        let new_length = self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::IndexInBounds,
            &[new_length, capacity],
            true,
        );
        // NB: The runtime keeps elements whose capacity is at most the maximum capacity of a cell, and elements that
        //     keep more than a third of their capacity (`new_length <= capacity / 3` is `capacity - 2 * new_length
        //     >= new_length`, which cannot overflow, as `new_length` is below `capacity`).
        let max_cell_capacity = self
            .int32_constant(i32::try_from(self.runtime.layout.indexed_elements_max_cell_capacity).unwrap_or(i32::MAX));
        let (small, large) = self.branch_both_ways(
            BranchCondition::Int32(Comparison::LessThanEquals),
            &[capacity, max_cell_capacity],
        );
        self.block = large;
        let rest = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Sub },
            &[capacity, new_length],
            Some(Repr::Int32),
        );
        let rest = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Sub },
            &[rest, new_length],
            Some(Repr::Int32),
        );
        self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::Int32(Comparison::LessThan),
            &[rest, new_length],
            true,
        );
        let large = self.block;
        self.join_blocks(&[small, large]);
        let element = self.emit(Op::PopElement, &[array, new_length], Some(Repr::Tagged));
        let element = self.emit(Op::EmptyToUndefined, &[element], Some(Repr::Tagged));
        self.finish(slow_paths, element, dst).map(Some)
    }

    /// Builds `Math.min` and `Math.max` of up to `MAX_MIN_MAX_ARGUMENTS`
    /// arguments, `Call`s whose feedback saw `Math.min` or `Math.max` as
    /// their single callee, as `Int32Min` or `Int32Max` of int32 arguments
    /// where the results were int32 values, and as `Float64Min` or
    /// `Float64Max` of numbers otherwise, the code exiting for other
    /// arguments. Returns `None`, having built nothing, if it is not such a
    /// call, or where arguments that were no numbers exited before.
    pub(super) fn try_build_math_min_max(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        if arguments.is_empty()
            || arguments.len() > MAX_MIN_MAX_ARGUMENTS
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return Ok(None);
        };
        let Some((target, intrinsic)) = feedback.monomorphic_intrinsic() else {
            return Ok(None);
        };
        let max = match intrinsic {
            Intrinsic::MathMin => false,
            Intrinsic::MathMax => true,
            _ => return Ok(None),
        };
        if !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        let mut values = self.node_list();
        for operand in arguments {
            values.push(self.read_value(*operand)?);
        }
        // NB: Int32 results do not prove int32 arguments (Math.min(1, 2.5)
        //     is 1). Arguments that are no int32 values exit, and code compiled
        //     after the exit computes with doubles. The results are numbers
        //     either way.
        let int32 = feedback.value == value_feedback::INT32
            && self.may_speculate(ExitKind::NotInt32)
            && self.may_be_int32(&values);
        if !int32 && !self.may_speculate(ExitKind::BadType) {
            self.release_node_list(values);
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        // NB: All the arguments are converted before the first of the operations on them.
        let result = if int32 {
            let op = if max { Op::Int32Max } else { Op::Int32Min };
            for value in &mut values {
                *value = self.int32(*value);
            }
            let result = values
                .iter()
                .copied()
                .reduce(|result, value| self.emit(op.clone(), &[result, value], Some(Repr::Int32)))
                .expect("there are arguments");
            self.emit(Op::BoxInt32, &[result], Some(Repr::Tagged))
        } else {
            let op = if max { Op::Float64Max } else { Op::Float64Min };
            for value in &mut values {
                *value = self.number(*value);
            }
            let result = values
                .iter()
                .copied()
                .reduce(|result, number| self.emit(op.clone(), &[result, number], Some(Repr::Float64)))
                .expect("there are arguments");
            self.emit(Op::BoxFloat64, &[result], Some(Repr::Tagged))
        };
        self.release_node_list(values);
        self.write(dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// Builds `Math.imul(a, b)` calls, if the site saw only that function
    /// and int32 arguments, as the low 32 bits of the int32 product.
    /// Returns `None`, having built nothing, if the `Call` is no such call.
    pub(super) fn try_build_math_imul(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        // NB: ToInt32 of an absent argument (undefined) is 0, which the slow
        //     path handles like any other call.
        if arguments.len() < 2 || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand)) {
            return Ok(None);
        }
        let Some((target, Intrinsic::MathImul)) = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) || !self.may_speculate(ExitKind::NotInt32) {
            return Ok(None);
        }
        // NB: Only the first two arguments matter; the others are only read.
        let values = [self.read_value(arguments[0])?, self.read_value(arguments[1])?];
        if !self.may_be_int32(&values) {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        let [lhs, rhs] = values.map(|value| self.int32(value));
        let product = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Mul },
            &[lhs, rhs],
            Some(Repr::Int32),
        );
        let result = self.emit(Op::BoxInt32, &[product], Some(Repr::Tagged));
        self.write(dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// Builds `isNaN(value)`, `isFinite(value)`, `Number.isNaN(value)`,
    /// `Number.isFinite(value)`, `Number.isInteger(value)` and
    /// `Number.isSafeInteger(value)`, a `Call` of the builtin, if the site saw
    /// only it. The global functions apply ToNumber, and exit before
    /// coercing a non-number. The others never coerce and return false for
    /// non-numbers: `Number.isNaN` tells them apart by its bits, and the
    /// others branch on numbers. Returns `None`, having built nothing, if the
    /// `Call` is no such call.
    pub(super) fn try_build_number_predicate(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some((
            target,
            intrinsic @ (Intrinsic::GlobalIsNaN
            | Intrinsic::NumberIsNaN
            | Intrinsic::GlobalIsFinite
            | Intrinsic::NumberIsFinite
            | Intrinsic::NumberIsInteger
            | Intrinsic::NumberIsSafeInteger),
        )) = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        let Some(&argument) = arguments.first() else {
            return Ok(None);
        };
        if self.holds_virtual_arguments(argument) || !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        let value = self.read_value(argument)?;
        let is_known_number = self.int32_value_of(value).is_some() || self.float64_value_of(value).is_some();
        let coerces = matches!(intrinsic, Intrinsic::GlobalIsNaN | Intrinsic::GlobalIsFinite);
        if coerces && !is_known_number && (!self.may_speculate(ExitKind::BadType) || !self.may_be_number(&[value])) {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        // NB: Int32 values are finite, integral and safe.
        let int32_result = u64::from(intrinsic != Intrinsic::GlobalIsNaN && intrinsic != Intrinsic::NumberIsNaN);
        let result = if self.int32_value_of(value).is_some() {
            self.typed_constant(int32_result, Repr::Bool)
        } else if intrinsic == Intrinsic::NumberIsNaN && self.float64_value_of(value).is_none() {
            // Number.isNaN never coerces its argument. Only the canonical NaN has these bits.
            let value = self.tagged(value);
            let nan = self.constant(crate::ir::value::CANONICAL_NAN);
            self.emit(Op::TaggedEquals { equal: true }, &[value, nan], Some(Repr::Bool))
        } else if !coerces && self.float64_value_of(value).is_none() {
            // The other Number functions never coerce their argument either, and return false for non-numbers.
            let value = self.tagged(value);
            let (int32, other) = self.branch_both_ways(BranchCondition::Int32Value, &[value]);
            self.block = other;
            let (double, not_number) = self.branch_both_ways(BranchCondition::Double, &[value]);
            self.block = double;
            let number = self.refine(BranchCondition::Double, true, &[value]);
            let number = self.emit(Op::UnboxDouble, &[number], Some(Repr::Float64));
            let double_result = self.build_number_predicate(intrinsic, number);
            let double = self.block;
            self.join_blocks(&[int32, double, not_number]);
            let int32_result = self.typed_constant(int32_result, Repr::Bool);
            let falsity = self.typed_constant(0, Repr::Bool);
            let result = self.add_phi(&[int32_result, double_result, falsity]);
            self.graph.nodes[result.index()].repr = Some(Repr::Bool);
            result
        } else {
            let number = self.number(value);
            self.build_number_predicate(intrinsic, number)
        };
        let boolean = self.emit(Op::BoxBool, &[result], Some(Repr::Tagged));
        self.write(dst, boolean)?;
        Ok(Some(Flow::Continue))
    }

    /// The `Repr::Bool` result of the number predicate `intrinsic` (see
    /// `try_build_number_predicate()`) of the `Repr::Float64` `number`.
    fn build_number_predicate(&mut self, intrinsic: Intrinsic, number: NodeId) -> NodeId {
        let compare = |this: &mut Self, comparison, lhs, rhs| {
            this.emit(Op::Float64Compare { comparison }, &[lhs, rhs], Some(Repr::Bool))
        };
        let zero = self.typed_constant(0.0_f64.to_bits(), Repr::Float64);
        match intrinsic {
            Intrinsic::GlobalIsNaN | Intrinsic::NumberIsNaN => {
                compare(self, Comparison::StrictlyInequals, number, number)
            }
            // NB: The difference of a number and itself is 0, but NaN for infinities and NaN.
            Intrinsic::GlobalIsFinite | Intrinsic::NumberIsFinite => {
                let difference = self.emit(
                    Op::Float64Binary { op: BinaryOp::Sub },
                    &[number, number],
                    Some(Repr::Float64),
                );
                compare(self, Comparison::StrictlyEquals, difference, zero)
            }
            // NB: The difference of the truncation of a finite number and the number is 0 where it is integral, and
            //     NaN for infinities and NaN.
            Intrinsic::NumberIsInteger | Intrinsic::NumberIsSafeInteger => {
                let truncated = self.emit(
                    Op::Float64Unary {
                        op: Float64UnaryOp::Trunc,
                    },
                    &[number],
                    Some(Repr::Float64),
                );
                let difference = self.emit(
                    Op::Float64Binary { op: BinaryOp::Sub },
                    &[truncated, number],
                    Some(Repr::Float64),
                );
                let is_integral = compare(self, Comparison::StrictlyEquals, difference, zero);
                if intrinsic == Intrinsic::NumberIsInteger {
                    return is_integral;
                }
                let magnitude = self.emit(
                    Op::Float64Unary {
                        op: Float64UnaryOp::Abs,
                    },
                    &[number],
                    Some(Repr::Float64),
                );
                let max_safe_integer = self.typed_constant(MAX_SAFE_INTEGER.to_bits(), Repr::Float64);
                let is_safe = compare(self, Comparison::LessThanEquals, magnitude, max_safe_integer);
                let [is_integral, is_safe] =
                    [is_integral, is_safe].map(|bool| self.emit(Op::BoolToInt32, &[bool], Some(Repr::Int32)));
                let both = self.emit(
                    Op::Int32Binary {
                        op: BinaryOp::BitwiseAnd,
                    },
                    &[is_integral, is_safe],
                    Some(Repr::Int32),
                );
                let zero = self.int32_constant(0);
                self.emit(
                    Op::Int32Compare {
                        comparison: Comparison::StrictlyInequals,
                    },
                    &[both, zero],
                    Some(Repr::Bool),
                )
            }
            _ => unreachable!("only number predicates are built here"),
        }
    }

    /// Builds `parseInt(string, radix)`, a `Call` of the builtin (which is
    /// also `Number.parseInt`), if the site saw only it. ToString of an
    /// int32 is its decimal digits, which parse back to it in radix 10 (or
    /// 0, which stands for 10). ToString of a double whose magnitude is at
    /// least 1e-6 and below 1e21 is its shortest decimal notation without
    /// an exponent, whose digits before the point are those of its
    /// truncation, so that is the result (-0 where the double is between -1
    /// and -0, as for the string "-0.5"). Strings are parsed by the runtime
    /// (`Intrinsic::ParseIntOfString`) in any radix. Everything else exits,
    /// or takes the call's slow path where that exit happened before.
    /// Returns `None`, having built nothing, if the `Call` is no such call.
    pub(super) fn try_build_parse_int(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return Ok(None);
        };
        let Some((target, Intrinsic::GlobalParseInt)) = feedback.monomorphic_intrinsic() else {
            return Ok(None);
        };
        // NB: The runtime helper runs in the realm of the calling code.
        if arguments.is_empty()
            || arguments.len() > 2
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
            || !self.calls_native_of_own_realm(call_feedback)
            || !self.may_speculate(ExitKind::BadCallTarget)
        {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        let value = self.read(arguments[0])?;
        let (radix, constant_radix) = match arguments.get(1) {
            Some(radix) => {
                let radix = self.read(*radix)?;
                let constant = self.int32_constant_of(radix);
                (self.int32_or_slow_path(&mut slow_paths, radix), constant)
            }
            None => (self.int32_constant(0), Some(0)),
        };
        // NB: Whether the radix is 10, where it is a constant.
        let decimal = constant_radix.map(|radix| matches!(radix, 0 | 10));
        if decimal != Some(false) {
            let ten = self.int32_constant(10);
            let radix_condition = BranchCondition::Int32(Comparison::StrictlyEquals);
            let (int32, other) = self.branch_both_ways(BranchCondition::Int32Value, &[value]);
            self.block = int32;
            let integer = self.refine(BranchCondition::Int32Value, true, &[value]);
            if decimal.is_none() {
                self.branch_to_slow_path(&mut slow_paths, radix_condition, &[radix, ten], true);
            }
            self.end_hot_path(&mut slow_paths, &[integer]);

            self.block = other;
            let (double, other) = self.branch_both_ways(BranchCondition::Double, &[value]);
            self.block = double;
            let number = self.refine(BranchCondition::Double, true, &[value]);
            if decimal.is_none() {
                self.branch_to_slow_path(&mut slow_paths, radix_condition, &[radix, ten], true);
            }
            let number = self.emit(Op::UnboxDouble, &[number], Some(Repr::Float64));
            let magnitude = self.emit(
                Op::Float64Unary {
                    op: Float64UnaryOp::Abs,
                },
                &[number],
                Some(Repr::Float64),
            );
            // NB: NaN fails both comparisons.
            for (comparison, bound) in [
                (Comparison::GreaterThanEquals, 1e-6_f64),
                (Comparison::LessThan, 1e21_f64),
            ] {
                let bound = self.typed_constant(bound.to_bits(), Repr::Float64);
                self.branch_to_slow_path(
                    &mut slow_paths,
                    BranchCondition::Float64(comparison),
                    &[magnitude, bound],
                    true,
                );
            }
            let truncated = self.emit(
                Op::Float64Unary {
                    op: Float64UnaryOp::Trunc,
                },
                &[number],
                Some(Repr::Float64),
            );
            let result = self.emit(Op::BoxFloat64, &[truncated], Some(Repr::Tagged));
            self.end_hot_path(&mut slow_paths, &[result]);
            self.block = other;
        }
        let string = self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[value], true);
        let result = self.emit(
            Op::CallIntrinsic {
                intrinsic: Intrinsic::ParseIntOfString,
            },
            &[string, radix],
            Some(Repr::Tagged),
        );
        self.finish(slow_paths, result, dst).map(Some)
    }

    /// Builds `Array.isArray(argument)`, a `Call` of the builtin, as a
    /// boolean of whether the argument is an array, which branches on it can
    /// test directly. Proxies, which the call checks (and throws for if they
    /// are revoked), exit, and once they did, take the call's slow path.
    /// Returns `None`, having built nothing, if the `Call` is no such call.
    pub(super) fn try_build_array_is_array(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some(&argument) = arguments.first() else {
            return Ok(None);
        };
        if self.holds_virtual_arguments(argument) {
            return Ok(None);
        }
        let Some((target, Intrinsic::ArrayIsArray)) = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        let value = self.read(argument)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);

        // 23.1.2.2 Array.isArray ( arg ), https://tc39.es/ecma262/#sec-array.isarray
        // 1. Return ? IsArray(arg).
        // 7.2.2 IsArray ( arg ), https://tc39.es/ecma262/#sec-isarray
        // 1. If arg is not an Object, return false.
        let (object, not_object) = self.branch_both_ways(BranchCondition::Object, &[value]);
        self.block = object;
        let object = self.refine(BranchCondition::Object, true, &[value]);
        let address = self.cell_address(object);

        // 2. If arg is an Array exotic object, return true.
        // NB: Only arrays have a magical length.
        // NB: The slow path is the call, whose result is tagged, so the
        //     booleans are boxed before they join it.
        let (array, other) = self.branch_both_ways(BranchCondition::MagicalLength, &[address]);
        self.block = array;
        let truth = self.typed_constant(1, Repr::Bool);
        let truth = self.emit(Op::BoxBool, &[truth], Some(Repr::Tagged));
        self.end_hot_path(&mut slow_paths, &[truth]);

        // 3. If arg is a Proxy exotic object, then
        //    a. Perform ? ValidateNonRevokedProxy(arg).
        //    b. Let proxyTarget be arg.[[ProxyTarget]].
        //    c. Return ? IsArray(proxyTarget).
        // NB: The call does this.
        self.block = other;
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::ProxyObject, &[address], false);

        // 4. Return false.
        let not_proxy = self.block;
        self.join_blocks(&[not_object, not_proxy]);
        let falsity = self.typed_constant(0, Repr::Bool);
        let falsity = self.emit(Op::BoxBool, &[falsity], Some(Repr::Tagged));
        self.finish(slow_paths, falsity, dst).map(Some)
    }

    /// Builds a `Call` of `Date.now` or a getter of `Date.prototype` (of
    /// which `getTime` is `valueOf` too), if the site saw only that builtin,
    /// without a native frame: the code reads the system clock like
    /// `Date.now` does, or loads the time value of a Date object, and calls
    /// the function the builtin computes its result from it with. The
    /// builtins of every realm do the same, and take the Date objects of
    /// every realm. A `this` value that is no Date object exits, where that
    /// did not happen at the site before, and takes the slow path
    /// otherwise, which calls the builtin and throws. Returns `None`, having
    /// built nothing, if it is no such call.
    pub(super) fn try_build_date_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some((
            target,
            intrinsic @ (Intrinsic::DateNow | Intrinsic::DatePrototypeGetTime | Intrinsic::DatePrototypeGetter(_)),
        )) = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) || self.holds_virtual_arguments(this_value) {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        if intrinsic == Intrinsic::DateNow {
            let function = Float64Function::DateNow;
            let now = self.emit(Op::CallFloat64Function { function }, &[], Some(Repr::Float64));
            let result = self.emit(Op::BoxFloat64, &[now], Some(Repr::Tagged));
            self.write(dst, result)?;
            return Ok(Some(Flow::Continue));
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let value = self.read(this_value)?;
        let date = if self.may_speculate(ExitKind::BadType) {
            self.emit_checked(Op::CheckDate, &[value], Some(Repr::Tagged))
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Date, &[value], true)
        };
        let address = self.cell_address(date);
        let mut number = self.emit(Op::LoadDateValue, &[address], Some(Repr::Float64));
        if let Intrinsic::DatePrototypeGetter(getter) = intrinsic {
            let function = Float64Function::DateGetter(getter);
            number = self.emit(Op::CallFloat64Function { function }, &[number], Some(Repr::Float64));
        }
        let result = self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged));
        self.finish(slow_paths, result, dst).map(Some)
    }

    /// Inline a method that tests a property, walks a prototype chain or returns its receiver. A call
    /// through Function.prototype.call has the same operands shifted by one, after checking both functions.
    pub(super) fn try_build_intrinsic_method_call(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return Ok(None);
        };
        let Some((target, intrinsic)) = feedback.monomorphic_intrinsic() else {
            return Ok(None);
        };
        let (forwarded_target, intrinsic, receiver, arguments) = if intrinsic == Intrinsic::FunctionPrototypeCall {
            let Some((&receiver, arguments)) = arguments.split_first() else {
                return Ok(None);
            };
            let Some(forwarded) = self
                .snapshot
                .optional(feedback.forwarded)
                .filter(|forwarded| forwarded.forwarding == Forwarding::Call)
            else {
                return Ok(None);
            };
            let Some(intrinsic) = forwarded.target_intrinsic else {
                return Ok(None);
            };
            (Some(forwarded.target), intrinsic, receiver, arguments)
        } else {
            (None, intrinsic, this_value, arguments)
        };
        match intrinsic {
            Intrinsic::ObjectPrototypeIsPrototypeOf if self.may_speculate(ExitKind::BadType) => {}
            Intrinsic::ObjectPrototypeHasOwnProperty | Intrinsic::ObjectPrototypePropertyIsEnumerable
                if !arguments.is_empty() => {}
            _ if intrinsic.returns_this_value() => {}
            _ => return Ok(None),
        }
        if !self.may_speculate(ExitKind::BadCallTarget)
            || self.holds_virtual_arguments(this_value)
            || self.holds_virtual_arguments(receiver)
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        if let Some(target) = forwarded_target {
            self.check_callee(this_value, target)?;
        }
        match intrinsic {
            Intrinsic::ObjectPrototypeIsPrototypeOf => {
                let result = if let Some(&argument) = arguments.first() {
                    let object = self.read(receiver)?;
                    let value = self.read(argument)?;
                    let result = self.emit_checked(Op::HasInPrototypeChain, &[value, object], Some(Repr::Bool));
                    self.emit(Op::BoxBool, &[result], Some(Repr::Tagged))
                } else {
                    // With no argument, isPrototypeOf returns false before checking its receiver.
                    self.constant(value::FALSE)
                };
                self.write(dst, result)?;
                Ok(Some(Flow::Continue))
            }
            Intrinsic::ObjectPrototypeHasOwnProperty | Intrinsic::ObjectPrototypePropertyIsEnumerable => {
                let test = if intrinsic == Intrinsic::ObjectPrototypeHasOwnProperty {
                    PropertyTest::Own
                } else {
                    PropertyTest::Enumerable
                };
                self.build_own_property_test(dst, receiver, arguments[0], test)
            }
            _ => {
                let function = if forwarded_target.is_some() { this_value } else { callee };
                self.build_this_value_call(dst, function, receiver, intrinsic)
            }
        }
    }

    /// The callee is known. Return its receiver unconditionally for `ReturnsThisValue`, or where it has the
    /// kind the builtin returns. The slow path converts, unwraps or throws for other receivers.
    fn build_this_value_call(
        &mut self,
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        intrinsic: Intrinsic,
    ) -> Result<Option<Flow>, CompileFailure> {
        if intrinsic == Intrinsic::ObjectPrototypeValueOf {
            return self.build_object_conversion(dst, callee, Some(this_value), None);
        }
        let value = self.read(this_value)?;
        if intrinsic == Intrinsic::ReturnsThisValue {
            self.write(dst, value)?;
            return Ok(Some(Flow::Continue));
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let value = match intrinsic {
            Intrinsic::StringPrototypeValueOf => {
                self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[value], true)
            }
            Intrinsic::NumberPrototypeValueOf => {
                let (int32, other) = self.branch_both_ways(BranchCondition::Int32Value, &[value]);
                self.block = int32;
                self.end_hot_path(&mut slow_paths, &[value]);
                self.block = other;
                self.branch_to_slow_path(&mut slow_paths, BranchCondition::Double, &[value], true)
            }
            Intrinsic::BooleanPrototypeValueOf => {
                let value = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Int32OrBoolean, &[value], true);
                self.branch_to_slow_path(&mut slow_paths, BranchCondition::Int32Value, &[value], false)
            }
            _ => unreachable!("{intrinsic:?} returns no this value"),
        };
        self.finish(slow_paths, value, dst).map(Some)
    }

    /// Builds a `Call` of `console.assert` with a condition, if the site saw
    /// only it: undefined where the condition is truthy, after the check of
    /// the callee, as the builtin does nothing else then. Where it is falsy,
    /// the instruction's slow path calls the builtin, which reports the
    /// assertion. Returns `None`, having built nothing, if the `Call` is no
    /// such call.
    pub(super) fn try_build_console_assert(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        // NB: Without a condition, the condition is undefined, and the call always reports the assertion.
        let Some(&condition) = arguments.first() else {
            return Ok(None);
        };
        if self.peek_intrinsic_callee(*call_feedback) != Some(Intrinsic::ConsoleAssert)
            || core::iter::once(this_value)
                .chain(arguments.iter())
                .any(|operand| self.holds_virtual_arguments(*operand))
            || self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let condition = self.read(condition)?;
        self.branch_to_slow_path_unless_truthy(&mut slow_paths, condition);
        let undefined = self.constant(value::UNDEFINED);
        self.finish(slow_paths, undefined, *dst).map(Some)
    }

    /// Builds a `Call` of `Object.isExtensible` or `Reflect.isExtensible`,
    /// if the site saw only that builtin, without a call: the code reads
    /// whether an object with the ordinary [[IsExtensible]] is extensible,
    /// and `Object.isExtensible` of a value that is no object is false.
    /// Other objects, like proxies, whose method runs code, and values that
    /// are no objects, which `Reflect.isExtensible` throws for, exit, and
    /// take the instruction's slow path, which calls the builtin, once such
    /// an exit was taken. Returns `None`, having built nothing, if the
    /// `Call` is no such call.
    pub(super) fn try_build_is_extensible(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let intrinsic = self.peek_intrinsic_callee(*call_feedback);
        if !matches!(
            intrinsic,
            Some(Intrinsic::ObjectIsExtensible | Intrinsic::ReflectIsExtensible)
        ) || core::iter::once(this_value)
            .chain(arguments.iter())
            .any(|operand| self.holds_virtual_arguments(*operand))
            || self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        let value = match arguments.first() {
            Some(&argument) => self.read(argument)?,
            None => self.constant(value::UNDEFINED),
        };
        let object = if intrinsic == Some(Intrinsic::ObjectIsExtensible) {
            let (object, not_object) = self.branch_both_ways(BranchCondition::Object, &[value]);
            self.block = not_object;
            let falsity = self.constant(value::FALSE);
            self.end_hot_path(&mut slow_paths, &[falsity]);
            self.block = object;
            self.refine(BranchCondition::Object, true, &[value])
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[value], true)
        };
        let address = self.cell_address(object);
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::OrdinaryIsExtensible, &[address], true);
        let (extensible, not_extensible) = self.branch_both_ways(BranchCondition::Extensible, &[address]);
        self.block = extensible;
        let truth = self.constant(value::TRUE);
        self.end_hot_path(&mut slow_paths, &[truth]);
        self.block = not_extensible;
        let falsity = self.constant(value::FALSE);
        self.finish(slow_paths, falsity, *dst).map(Some)
    }

    /// Builds a `Call` of `intrinsic`, which the code knows the callee is, a
    /// builtin of the realm of the code that returns its `this` value or has
    /// a runtime helper. Returns `None`, having built nothing, if it builds
    /// no such call.
    pub(super) fn build_known_builtin_call(
        &mut self,
        instruction: &Instruction,
        intrinsic: Intrinsic,
    ) -> Result<Option<Flow>, CompileFailure> {
        if intrinsic.returns_this_value() {
            let Instruction::Call {
                dst,
                callee,
                this_value,
                ..
            } = *instruction
            else {
                return Ok(None);
            };
            if self.holds_virtual_arguments(this_value) {
                return Ok(None);
            }
            return self.build_this_value_call(dst, callee, this_value, intrinsic);
        }
        self.build_helper_call(instruction, intrinsic, HelperCallee::Known)
    }

    /// The intrinsic a call site's feedback saw as its single callee, with
    /// the code checking that `callee` is still that function. Returns `None`,
    /// having built nothing, if the site saw another callee.
    fn checked_intrinsic_callee(
        &mut self,
        call_feedback: u16,
        callee: Operand,
    ) -> Result<Option<Intrinsic>, CompileFailure> {
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return Ok(None);
        };
        let Some((target, intrinsic)) = feedback.monomorphic_intrinsic() else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        self.check_callee(callee, target)?;
        Ok(Some(intrinsic))
    }

    /// Makes the code exit unless the value of `operand` is the function
    /// `expected`, which needs no check where it is that constant.
    pub(super) fn check_callee(&mut self, operand: Operand, expected: CellId) -> Result<(), CompileFailure> {
        let value = self.read(operand)?;
        let expected_bits = self.boxed_object(expected);
        if self.graph.constant_value(value) == Some(expected_bits) {
            return Ok(());
        }
        self.embed(expected);
        self.emit_checked(
            Op::CheckValue {
                expected: expected_bits,
                kind: ExitKind::BadCallTarget,
            },
            &[value],
            None,
        );
        Ok(())
    }

    /// Calls and direct constructs of Object are identical. In the same realm,
    /// a missing or nullish argument makes the object of an empty literal.
    /// Other values go through ToObject, which leaves objects unchanged.
    pub(super) fn try_build_object_construct(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let (Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        }
        | Instruction::CallConstruct {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        }) = *instruction
        else {
            return Ok(None);
        };
        if self.peek_intrinsic_callee(call_feedback) != Some(Intrinsic::ObjectConstructor)
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        let realm = self.calling_realm();
        let same_realm = self
            .call_feedback(call_feedback)
            .and_then(|feedback| feedback.native_call)
            .is_some_and(|native| native.realm == realm);
        let shape = self.function.executable.new_object_shape.filter(|_| same_realm);
        if (arguments.is_empty() && shape.is_none()) || self.checked_intrinsic_callee(call_feedback, callee)?.is_none()
        {
            return Ok(None);
        }

        self.build_object_conversion(dst, callee, arguments.first().copied(), shape)
    }

    /// Object.prototype.valueOf and Object both return ToObject of a non-nullish value. Only Object
    /// makes an empty object for null or undefined, and only inline it for a known shape of its realm.
    fn build_object_conversion(
        &mut self,
        dst: Operand,
        callee: Operand,
        argument: Option<Operand>,
        shape: Option<ShapeSnapshot>,
    ) -> Result<Option<Flow>, CompileFailure> {
        // 20.1.1.1 Object ( [ value ] ), https://tc39.es/ecma262/#sec-object-value
        let make_empty = |builder: &mut Self| {
            let shape = shape.expect("checked that we know the new object shape");
            debug_assert_eq!(shape.property_count, 0);
            builder.allocate_object(shape.shape, 0)
        };
        let Some(argument) = argument else {
            let object = make_empty(self);
            self.write(dst, object)?;
            return Ok(Some(Flow::Continue));
        };

        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        let value = self.read(argument)?;
        let (object, other) = self.branch_both_ways(BranchCondition::Object, &[value]);
        self.block = object;
        let object = self.refine(BranchCondition::Object, true, &[value]);
        self.end_hot_path(&mut slow_paths, &[object]);
        self.block = other;
        let primitive = if shape.is_some() {
            let (nullish, primitive) = self.branch_both_ways(BranchCondition::Nullish, &[value]);
            self.block = nullish;
            let empty = make_empty(self);
            self.end_hot_path(&mut slow_paths, &[empty]);
            self.block = primitive;
            self.refine(BranchCondition::Nullish, false, &[value])
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Nullish, &[value], false)
        };
        let function = self.read(callee)?;
        let object = self.emit(Op::ToObject, &[primitive, function], Some(Repr::Tagged));
        let result = self.branch_if_empty(&mut slow_paths, object);
        self.finish(slow_paths, result, dst).map(Some)
    }

    /// Builds a call or construct of the `Array` constructor `callee`, which
    /// the code checked, with at most one argument: an array of length
    /// `length` (a nonnegative int32), or of none, through `ArrayCreate`.
    /// Other lengths and realms take the instruction's cold slow path.
    fn build_array_of_length(
        &mut self,
        dst: Operand,
        callee: Operand,
        length: Option<Operand>,
    ) -> Result<Flow, CompileFailure> {
        // 23.1.1.1 Array ( ...values ), https://tc39.es/ecma262/#sec-array
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let length = match length {
            Some(argument) => {
                let length = self.read(argument)?;
                // NB: Other numbers are lengths that throw, and other
                //     values elements.
                let length =
                    self.branch_to_slow_path(&mut slow_paths, BranchCondition::NonNegativeInt32, &[length], true);
                self.emit(Op::UnboxInt32, &[length], Some(Repr::Int32))
            }
            None => self.int32_constant(0),
        };
        let function = self.read(callee)?;
        let array = self.emit(Op::ArrayCreate, &[length, function], Some(Repr::Tagged));
        let array = self.branch_if_empty(&mut slow_paths, array);
        self.finish(slow_paths, array, dst)
    }

    /// Builds `new Array(...)` of the `Array` constructor, if the site saw
    /// only it. Since the constructor is its own NewTarget, it makes what
    /// its call makes: with one argument, an array of that length (see
    /// `build_array_of_length()`), and otherwise an array of the arguments,
    /// which code of the constructor's realm allocates like an array
    /// literal. Returns `None`, having built nothing, if the construct is no
    /// such construct.
    pub(super) fn try_build_array_construct(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::CallConstruct {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some((target, Intrinsic::ArrayConstructor)) = self
            .call_feedback(*call_feedback)
            .and_then(|feedback| feedback.monomorphic_intrinsic())
        else {
            return Ok(None);
        };
        if arguments.iter().any(|operand| self.holds_virtual_arguments(*operand)) {
            return Ok(None);
        }
        if let [length] = *arguments {
            if self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none() {
                return Ok(None);
            }
            return self.build_array_of_length(*dst, *callee, Some(*length)).map(Some);
        }
        // 23.1.1.1 Array ( ...values ), https://tc39.es/ecma262/#sec-array
        if target != self.runtime.array_constructor
            || !self.can_allocate_array(arguments.len())
            || self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none()
        {
            return Ok(None);
        }
        let elements = ZoneVec::from_iter_in(
            arguments.iter().copied().map(super::allocation::ArrayElement::Operand),
            self.work,
        );
        // NB: Arrays with holes are left to the generic construct, which reading the operands does not affect.
        if !self.try_build_new_array(*dst, &elements)? {
            return Ok(None);
        }
        Ok(Some(Flow::Continue))
    }

    /// Builds `Array.of(...values)`, a `Call` of the builtin, if the site saw
    /// only it, where the `this` value is the `Array` constructor of the
    /// realm of the code, which the code checks: since that is a
    /// constructor, the builtin makes `new Array(count)` of it and defines
    /// the values as its elements, which makes what an array literal of the
    /// values makes in that realm. Returns `None`, having built nothing, if
    /// the call is no such call.
    pub(super) fn try_build_array_of(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        if self.peek_intrinsic_callee(*call_feedback) != Some(Intrinsic::ArrayOf)
            || !self.can_allocate_array(arguments.len())
            || self.holds_virtual_arguments(*this_value)
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
            || self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none()
        {
            return Ok(None);
        }
        self.check_callee(*this_value, self.runtime.array_constructor)?;
        let elements = ZoneVec::from_iter_in(
            arguments.iter().copied().map(super::allocation::ArrayElement::Operand),
            self.work,
        );
        // NB: Arrays with holes are left to the call, which reading the operands does not affect.
        if !self.try_build_new_array(*dst, &elements)? {
            return Ok(None);
        }
        Ok(Some(Flow::Continue))
    }

    /// Builds the constructs of builtin constructors that a runtime helper does without a native frame, if the site saw
    /// only that constructor. The constructor is its own NewTarget, so the object gets the prototype of its realm.
    /// Arguments that are not of the types below, and those the helper declines, take the cold slow path of the
    /// construct, which runs the constructor. Returns `None`, having built nothing, if the construct is no such
    /// construct.
    pub(super) fn try_build_helper_construct(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::CallConstruct {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        const ANY: usize = usize::MAX;
        // The helper, the numbers of arguments it is for, and whether it can decline.
        let (helper, argument_counts, can_decline) = match self.peek_intrinsic_callee(call_feedback) {
            Some(Intrinsic::StringConstructor) => (Intrinsic::NewStringObject, 1..=1, true),
            Some(Intrinsic::MapConstructor) => (Intrinsic::NewMap, 0..=ANY, false),
            Some(Intrinsic::SetConstructor) => (Intrinsic::NewSet, 0..=ANY, false),
            Some(Intrinsic::WeakMapConstructor) => (Intrinsic::NewWeakMap, 0..=ANY, false),
            Some(Intrinsic::WeakSetConstructor) => (Intrinsic::NewWeakSet, 0..=ANY, false),
            Some(Intrinsic::TypedArrayConstructor) => (Intrinsic::NewTypedArray, 0..=1, true),
            Some(Intrinsic::ArrayBufferConstructor) => (Intrinsic::NewArrayBuffer, 0..=1, true),
            Some(Intrinsic::SharedArrayBufferConstructor) => (Intrinsic::NewSharedArrayBuffer, 0..=1, true),
            Some(Intrinsic::ProxyConstructor) => (Intrinsic::NewProxy, 2..=ANY, true),
            Some(Intrinsic::DateConstructor) => (Intrinsic::NewDateObject, 0..=1, true),
            Some(Intrinsic::RegExpConstructor) => (Intrinsic::NewRegExpObject, 1..=2, true),
            _ => return Ok(None),
        };
        if !argument_counts.contains(&arguments.len())
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
            // NB: Helpers run in the realm of the calling code, which makes the proxy.
            || (helper == Intrinsic::NewProxy && !self.calls_native_of_own_realm(call_feedback))
            || self.checked_intrinsic_callee(call_feedback, callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let constructor = self.read(callee)?;
        let mut values = [None; 2];
        for (value, argument) in values.iter_mut().zip(arguments) {
            *value = Some(self.read(*argument)?);
        }
        let [first, second] = values;
        let inputs = match helper {
            Intrinsic::NewStringObject => {
                let string = first.expect("the construct has an argument");
                [
                    Some(self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[string], true)),
                    None,
                ]
            }
            // NB: The construct adds what the iterable gives, if there is one.
            Intrinsic::NewMap | Intrinsic::NewSet | Intrinsic::NewWeakMap | Intrinsic::NewWeakSet => {
                if let Some(iterable) = first {
                    self.branch_to_slow_path(&mut slow_paths, BranchCondition::Nullish, &[iterable], true);
                }
                [None, None]
            }
            Intrinsic::NewTypedArray | Intrinsic::NewArrayBuffer | Intrinsic::NewSharedArrayBuffer => {
                let length = match first {
                    Some(length) => self.int32_or_slow_path(&mut slow_paths, length),
                    None => self.int32_constant(0),
                };
                [Some(length), None]
            }
            // NB: The helper declines for a target or handler that is no object, for which the constructor throws.
            Intrinsic::NewProxy => [first, second],
            Intrinsic::NewDateObject => {
                let time = match first {
                    None => {
                        let function = Float64Function::DateNow;
                        self.emit(Op::CallFloat64Function { function }, &[], Some(Repr::Float64))
                    }
                    Some(value) => {
                        let number = self.float64_of_number(&mut slow_paths, value);
                        let function = Float64Function::TimeClip;
                        self.emit(Op::CallFloat64Function { function }, &[number], Some(Repr::Float64))
                    }
                };
                [Some(self.emit(Op::BoxFloat64, &[time], Some(Repr::Tagged))), None]
            }
            // NB: A string is no RegExp object, so the construct makes a RegExp object of the pattern and the flags,
            //     which runs no code for flags that are a string or undefined. The helper declines for others.
            Intrinsic::NewRegExpObject => {
                let pattern = first.expect("the construct has a pattern");
                let pattern = self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[pattern], true);
                let flags = second.unwrap_or_else(|| self.constant(value::EMPTY));
                [Some(pattern), Some(flags)]
            }
            _ => unreachable!("no construct has the helper {helper:?}"),
        };
        let inputs = ZoneVec::from_iter_in([Some(constructor)].into_iter().chain(inputs).flatten(), self.work);
        let mut object = self.emit(Op::CallIntrinsic { intrinsic: helper }, &inputs, Some(Repr::Tagged));
        if can_decline {
            object = self.branch_if_empty(&mut slow_paths, object);
        }
        self.finish(slow_paths, object, dst).map(Some)
    }

    /// The realm of the code that is being built, which can be that of an inlined callee.
    pub(super) fn calling_realm(&self) -> CellId {
        self.function
            .executable
            .function
            .map_or(self.runtime.realm, |function| function.realm)
    }

    /// Whether the single native callee that a call site saw is of the realm of the calling code.
    fn calls_native_of_own_realm(&self, call_feedback: u16) -> bool {
        self.call_feedback(call_feedback)
            .and_then(|feedback| feedback.native_call)
            .is_some_and(|native| native.realm == self.calling_realm())
    }

    /// Builds calls of the `String`, `Array` and `Boolean`
    /// constructors with at most one argument, if the site saw only that
    /// constructor: `Boolean(x)` is the truthiness of `x`, `String(x)` is a
    /// string `x` itself or the string of another primitive, `Array(n)` an
    /// array of length `n`. The call runs in
    /// a cold slow path otherwise. Returns `None`, having built nothing, if
    /// the `Call` is no such call.
    pub(super) fn try_build_builtin_constructor_call(
        &mut self,
        instruction: &Instruction,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        if arguments.iter().any(|operand| self.holds_virtual_arguments(*operand)) {
            return Ok(None);
        }
        let Some(constructor) = self.peek_intrinsic_callee(*call_feedback).filter(|intrinsic| {
            matches!(
                intrinsic,
                Intrinsic::StringConstructor | Intrinsic::ArrayConstructor | Intrinsic::BooleanConstructor
            )
        }) else {
            return Ok(None);
        };
        // NB: String and Boolean ignore the arguments after their first, like those an array builtin passes
        //     its callback, but the Array constructor makes an array of several.
        if arguments.len() > 1 && constructor == Intrinsic::ArrayConstructor {
            return Ok(None);
        }
        if self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none() {
            return Ok(None);
        }
        // 20.3.1.1 Boolean ( value ), https://tc39.es/ecma262/#sec-boolean-constructor-boolean-value
        if constructor == Intrinsic::BooleanConstructor {
            if let Some(argument) = arguments.first() {
                return self.build_truthiness_value(*dst, *argument, false).map(Some);
            }
            let falsity = self.constant(crate::ir::value::FALSE);
            self.write(*dst, falsity)?;
            return Ok(Some(Flow::Continue));
        }
        if constructor == Intrinsic::ArrayConstructor {
            return self
                .build_array_of_length(*dst, *callee, arguments.first().copied())
                .map(Some);
        }
        let Some(argument) = arguments.first() else {
            return Ok(None);
        };
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let value = self.read(*argument)?;
        debug_assert_eq!(constructor, Intrinsic::StringConstructor);
        // 22.1.1.1 String ( value ), https://tc39.es/ecma262/#sec-string-constructor-string-value
        let (string, other) = self.branch_both_ways(BranchCondition::String, &[value]);
        self.block = string;
        let string = self.refine(BranchCondition::String, true, &[value]);
        self.end_hot_path(&mut slow_paths, &[string]);
        // NB: The VM has the strings of small integers.
        self.block = other;
        let (int32, other) = self.branch_both_ways(BranchCondition::Int32Value, &[value]);
        self.block = int32;
        let integer = self.refine(BranchCondition::Int32Value, true, &[value]);
        let unboxed = self.emit(Op::UnboxInt32, &[integer], Some(Repr::Int32));
        let cached = self.emit(Op::IntegerToString, &[unboxed], Some(Repr::Tagged));
        let empty = self.constant(crate::ir::value::EMPTY);
        let missing = BranchCondition::TaggedEquals { equal: true };
        let (miss, hit) = self.branch_both_ways(missing, &[cached, empty]);
        self.block = hit;
        let cached = self.refine(missing, false, &[cached, empty]);
        self.end_hot_path(&mut slow_paths, &[cached]);
        self.block = miss;
        let string = self.emit(Op::PrimitiveToString, &[integer], Some(Repr::Tagged));
        self.end_hot_path(&mut slow_paths, &[string]);
        self.block = other;
        let primitive = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[value], false);
        let string = self.emit(Op::PrimitiveToString, &[primitive], Some(Repr::Tagged));
        let result = self.branch_if_empty(&mut slow_paths, string);
        self.end_hot_path(&mut slow_paths, &[result]);
        let result = self.join_hot_paths(slow_paths).expect("calls have a value");
        self.write(*dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// Builds calls of builtins that JIT code calls through their runtime
    /// helpers (see `Intrinsic::helper_call()`), if the site saw only that
    /// builtin, as a `CallIntrinsic` node for a `this` value and arguments
    /// of the kinds the helper takes. The call runs in a cold slow path
    /// otherwise, or exits there for lookups (see `HelperResult::Lookup`).
    /// Returns `None`, having built nothing, if the `Call` is no such call.
    pub(super) fn try_build_helper_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call { call_feedback, .. } = instruction else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(*call_feedback) else {
            return Ok(None);
        };
        // NB: `builtin.call(receiver, ...arguments)` calls the builtin with the first argument as its `this` value and
        //     the other arguments, which the code checks the callee and its `this` value are. A function that binds
        //     the builtin calls it with the bound `this` value.
        let forwarded = self.snapshot.optional(feedback.forwarded).and_then(|forwarded| {
            let callee_check = match forwarded.forwarding {
                Forwarding::Call => HelperCallee::ThroughCall {
                    call_function: feedback.function_prototype_call_target()?,
                    target: forwarded.target,
                },
                Forwarding::Bound if feedback.flags & call_feedback_flags::POLYMORPHIC == 0 => HelperCallee::Bound {
                    function: feedback.target?,
                    this: forwarded.bound_this,
                },
                _ => return None,
            };
            Some((callee_check, forwarded.target_intrinsic?, forwarded.native_call?))
        });
        let (callee_check, intrinsic, native_call) = match forwarded {
            Some((callee_check, intrinsic, native_call)) => (callee_check, intrinsic, Some(native_call)),
            None => match feedback.monomorphic_intrinsic() {
                Some((_, intrinsic)) => (HelperCallee::Feedback, intrinsic, feedback.native_call),
                None => return Ok(None),
            },
        };
        if intrinsic.helper_call().is_none() {
            return Ok(None);
        }
        // NB: Helpers run in the realm of the calling code.
        let realm = self.calling_realm();
        if native_call.map(|native| native.realm) != Some(realm) {
            return Ok(None);
        }
        if matches!(
            intrinsic,
            Intrinsic::GetStringIterator | Intrinsic::StringIteratorPrototypeNext
        ) && matches!(callee_check, HelperCallee::Feedback)
            && let Some(flow) = self.try_build_string_step(instruction, intrinsic)?
        {
            return Ok(Some(flow));
        }
        self.build_helper_call(instruction, intrinsic, callee_check)
    }

    /// Builds a `Call` of the builtin `intrinsic`, which has a runtime helper,
    /// as a `CallIntrinsic` node (see `try_build_helper_call()`), with the
    /// callee checks of `callee_check`. Returns `None`, having built nothing,
    /// if the call passes operands the helper does not take.
    pub(super) fn build_helper_call(
        &mut self,
        instruction: &Instruction,
        intrinsic: Intrinsic,
        callee_check: HelperCallee,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(call) = intrinsic.helper_call() else {
            return Ok(None);
        };
        let (receiver, arguments) = match callee_check {
            HelperCallee::ThroughCall { .. } => match arguments {
                [receiver, arguments @ ..] => (InlineValue::Operand(*receiver), arguments),
                // NB: `builtin.call()` calls the builtin with an undefined `this` value.
                [] if call.receiver == HelperOperand::Value => (InlineValue::Constant(value::UNDEFINED), &[][..]),
                [] => return Ok(None),
            },
            HelperCallee::Bound { this, .. } => (InlineValue::Constant(this), &arguments[..]),
            HelperCallee::Feedback | HelperCallee::Known => (InlineValue::Operand(*this_value), &arguments[..]),
        };
        // NB: Map.prototype.get and has call the same helper, so that check elimination finds that they look up the same.
        let called = match intrinsic {
            Intrinsic::MapPrototypeGet | Intrinsic::MapPrototypeHas => Intrinsic::MapLookup,
            Intrinsic::WeakMapPrototypeGet | Intrinsic::WeakMapPrototypeHas => Intrinsic::WeakMapLookup,
            other => other,
        };
        assert_ne!(
            (self.runtime.helper_calls.0)(called),
            0,
            "{called:?} has a HelperCall but no runtime helper"
        );
        if call.extra_arguments_are_observable && arguments.len() > call.arguments.len() {
            return Ok(None);
        }
        // NB: Calls without a required argument pass undefined, which the
        //     slow path converts.
        let passes_required_arguments = call.arguments.iter().skip(arguments.len()).all(|operand| {
            matches!(
                operand,
                HelperOperand::Int32 { absent: Some(_) } | HelperOperand::OptionalValue | HelperOperand::Values
            )
        });
        // NB: The values of a last `HelperOperand::Values` go on the native stack, at most `MAX_INPUT_VALUES` of
        //     them; calls with more stay native calls.
        let passes_few_values = call
            .values_input()
            .is_none_or(|first| (1 + arguments.len()).saturating_sub(first) <= crate::codegen::MAX_INPUT_VALUES);
        if !passes_required_arguments
            || !passes_few_values
            || self.holds_virtual_arguments(*this_value)
            || matches!(receiver, InlineValue::Operand(operand) if self.holds_virtual_arguments(operand))
            || arguments.iter().any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        // NB: The declines of helpers that decline for whole kinds of
        //     arguments exit, and the call stays native once one did. The exit
        //     of a site in an inlined builtin is kept for the function it was
        //     inlined into.
        let exits_where_declined = call.declines_for_whole_kinds;
        if exits_where_declined && !self.may_speculate(ExitKind::SlowPath) {
            return Ok(None);
        }
        if call.reads_stack_frames
            && self.function.inline.is_some()
            && !self.inlined_frames_run_in_compiled_function_script()
        {
            return Ok(None);
        }
        match callee_check {
            HelperCallee::ThroughCall { call_function, target } => {
                if !self.may_speculate(ExitKind::BadCallTarget) {
                    return Ok(None);
                }
                self.check_callee(*callee, call_function)?;
                self.check_callee(*this_value, target)?;
            }
            HelperCallee::Bound { function, this } => {
                if !self.may_speculate(ExitKind::BadCallTarget) {
                    return Ok(None);
                }
                self.check_callee(*callee, function)?;
                self.embed_value(this);
            }
            HelperCallee::Feedback => {
                if self.checked_intrinsic_callee(*call_feedback, *callee)?.is_none() {
                    return Ok(None);
                }
            }
            HelperCallee::Known => {}
        }
        if matches!(callee_check, HelperCallee::Feedback)
            && let Some(flow) = self.try_build_own_property_count(instruction, intrinsic)?
        {
            return Ok(Some(flow));
        }
        if matches!(callee_check, HelperCallee::Feedback)
            && let [object, ..] = arguments
            && let Some(keys) = self.own_key_shape(*call_feedback)
            && (keys.storage.is_some()
                || (intrinsic == Intrinsic::ObjectValues && self.snapshot[keys.values].len() == keys.count as usize)
                || self.snapshot[keys.keys].len() == keys.count as usize)
            && self.can_allocate_array(keys.count as usize)
        {
            let argument = self.read(*object)?;
            let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
            // Keep a native fallback for other shapes. In a loop, exit
            // on the first miss so a possible call into JS does not
            // prevent hoisting checks out of the loop.
            if self.in_loop() {
                self.exit_with_instead_of_slow_path(&mut slow_paths, ExitKind::BadShape);
            }
            let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[argument], true);
            let address = self.cell_address(object);
            self.embed(keys.shape);
            self.branch_to_slow_path(
                &mut slow_paths,
                BranchCondition::PlainNamedObject(Some(keys.shape)),
                &[address],
                true,
            );
            let array = self.allocate_own_property_array(object, keys);
            return self.finish(slow_paths, array, *dst).map(Some);
        }
        if matches!(
            intrinsic,
            Intrinsic::ObjectDefineProperty | Intrinsic::ReflectDefineProperty
        ) && let [target, key, descriptor, ..] = arguments
            && let Some(target) = self.try_define_literal(*target, *key, *descriptor)?
        {
            let result = if intrinsic == Intrinsic::ReflectDefineProperty {
                self.constant(value::TRUE)
            } else {
                target
            };
            self.write(*dst, result)?;
            return Ok(Some(Flow::Continue));
        }
        // The helper call checks above ensure we have the builtin of this realm.
        if intrinsic == Intrinsic::ObjectCreate
            && let Some(null_shape) = self.function.executable.null_prototype_shape
            && let [prototype, rest @ ..] = arguments
        {
            let prototype = self.read(*prototype)?;
            let empty = match rest {
                [] => true,
                [properties, ..] => {
                    let properties = self.read(*properties)?;
                    self.graph.constant_value(properties) == Some(value::UNDEFINED)
                }
            };
            let shape = if !empty {
                None
            } else if self.graph.constant_value(prototype) == Some(value::NULL) {
                Some(null_shape)
            } else if matches!(callee_check, HelperCallee::Feedback)
                && self.may_speculate(ExitKind::UnexpectedValue)
                && let Some(feedback) = self.call_feedback(*call_feedback)
                && let Some(ArgumentShapeSnapshot::Create {
                    prototype: expected,
                    shape,
                }) = self.snapshot.optional(feedback.argument_shape)
            {
                let expected = expected.map_or(value::NULL, |object| self.boxed_object(object));
                if self.graph.constant_value(prototype) != Some(expected) {
                    self.embed_value(expected);
                    self.emit_checked(
                        Op::CheckValue {
                            expected,
                            kind: ExitKind::UnexpectedValue,
                        },
                        &[prototype],
                        None,
                    );
                }
                Some(shape)
            } else {
                None
            };
            if let Some(shape) = shape {
                let object = self.allocate_object(shape, 0);
                self.write(*dst, object)?;
                return Ok(Some(Flow::Continue));
            }
        }
        if intrinsic == Intrinsic::ObjectAssign
            && let [target, _, ..] = arguments
        {
            self.reserve_for_copy(*target)?;
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let mut inputs = self.node_list();
        let operands = core::iter::once(Some(receiver))
            .chain((0..call.arguments.len()).map(|index| arguments.get(index).copied().map(InlineValue::Operand)));
        let kinds = core::iter::once(call.receiver).chain(call.arguments.iter().copied());
        for (index, (operand, kind)) in operands.zip(kinds).enumerate() {
            if kind == HelperOperand::Values {
                for &operand in arguments.get(index - 1..).unwrap_or_default() {
                    let value = self.read(operand)?;
                    inputs.push(value);
                }
                continue;
            }
            let input = match (operand, kind) {
                (Some(operand), HelperOperand::Value | HelperOperand::OptionalValue) => self.inline_value(operand)?,
                (Some(operand), HelperOperand::String) => {
                    let value = self.inline_value(operand)?;
                    self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[value], true)
                }
                (Some(operand), HelperOperand::Primitive) => {
                    let value = self.inline_value(operand)?;
                    self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[value], false)
                }
                (Some(operand), HelperOperand::Int32 { .. }) => {
                    let value = self.inline_value(operand)?;
                    if call.receiver == HelperOperand::String
                        && let Some(constant) = self.int32_constant_of(value)
                    {
                        self.int32_constant(constant)
                    } else {
                        self.int32_or_slow_path(&mut slow_paths, value)
                    }
                }
                (None, HelperOperand::Int32 { absent: Some(absent) }) => self.int32_constant(absent),
                (None, HelperOperand::OptionalValue) => self.constant(value::EMPTY),
                (_, HelperOperand::Values) => unreachable!("the values are the inputs from here on"),
                (None, _) => unreachable!("calls pass the required arguments"),
            };
            inputs.push(input);
        }
        if let Some(result) = self.inline_string_result(&mut slow_paths, called, &inputs) {
            self.release_node_list(inputs);
            return self.finish(slow_paths, result, *dst).map(Some);
        }
        let result = if intrinsic == Intrinsic::ObjectIs {
            self.emit(Op::SameValue, &inputs[1..], Some(Repr::Bool))
        } else if matches!(
            intrinsic,
            Intrinsic::GetPrototypeOf | Intrinsic::ReflectGetPrototypeOf | Intrinsic::ObjectPrototypeProtoGetter
        ) {
            let input = inputs[usize::from(intrinsic != Intrinsic::ObjectPrototypeProtoGetter)];
            let executable = if intrinsic == Intrinsic::ReflectGetPrototypeOf {
                None
            } else {
                // NB: Helpers only run in the calling realm. For a primitive the shape and the data of the
                //     wrapper do not matter, only its prototype.
                let snapshot = &self.function.executable;
                let prototypes = [
                    snapshot.number_prototype,
                    snapshot.string_prototype,
                    snapshot.boolean_prototype,
                    snapshot.symbol_prototype,
                    snapshot.bigint_prototype,
                ];
                for prototype in prototypes.into_iter().flatten() {
                    self.embed(prototype);
                }
                Some(self.function.index)
            };
            self.emit(Op::GetPrototypeOf { executable }, &[input], Some(Repr::Tagged))
        } else {
            self.emit(
                Op::CallIntrinsic { intrinsic: called },
                &inputs,
                Some(Repr::from(call.result)),
            )
        };
        self.release_node_list(inputs);
        let result = match call.result {
            HelperResult::Int32 => self.emit(Op::BoxInt32, &[result], Some(Repr::Tagged)),
            HelperResult::Bool => self.emit(Op::BoxBool, &[result], Some(Repr::Tagged)),
            HelperResult::String => result,
            HelperResult::Value => {
                if exits_where_declined {
                    self.exit_instead_of_slow_path(&mut slow_paths);
                }
                self.branch_if_empty(&mut slow_paths, result)
            }
            HelperResult::Lookup => {
                self.exit_instead_of_slow_path(&mut slow_paths);
                self.branch_if_empty(&mut slow_paths, result)
            }
            HelperResult::Entry => {
                self.exit_instead_of_slow_path(&mut slow_paths);
                let no_collection = self.constant(NO_COLLECTION);
                let declined = BranchCondition::TaggedEquals { equal: true };
                let entry = self.branch_to_slow_path(&mut slow_paths, declined, &[result, no_collection], false);
                if matches!(intrinsic, Intrinsic::MapPrototypeHas | Intrinsic::WeakMapPrototypeHas) {
                    let empty = self.constant(value::EMPTY);
                    let found = self.emit(Op::TaggedEquals { equal: false }, &[entry, empty], Some(Repr::Bool));
                    self.emit(Op::BoxBool, &[found], Some(Repr::Tagged))
                } else {
                    self.emit(Op::EmptyToUndefined, &[entry], Some(Repr::Tagged))
                }
            }
        };
        self.finish(slow_paths, result, *dst).map(Some)
    }

    /// Inline calls whose result needs at most one code unit after
    /// checking the builtin, receiver and arguments. The slow paths
    /// still perform any observable conversions.
    fn inline_string_result(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        intrinsic: Intrinsic,
        inputs: &[NodeId],
    ) -> Option<NodeId> {
        let empty = self.runtime.layout.empty_string;
        let result_is_empty = match intrinsic {
            Intrinsic::StringPrototypeSlice
            | Intrinsic::StringPrototypeSubstring
            | Intrinsic::StringPrototypeSubstr => {
                let end = self.graph.int32_constant(inputs[2])?;
                if intrinsic == Intrinsic::StringPrototypeSubstr && end <= 0 {
                    return (empty != 0).then(|| self.constant(empty));
                }
                let start = self.graph.int32_constant(inputs[1])?;
                if start == 0 && end == i32::MAX {
                    return Some(inputs[0]);
                }
                if let Some(offset) = Self::single_code_unit_offset(intrinsic, start, end) {
                    let index = self.int32_constant(offset);
                    let index = if offset < 0 {
                        StringIndex::Relative(index)
                    } else {
                        StringIndex::Absolute(index)
                    };
                    return Some(self.read_string_character(
                        slow_paths,
                        inputs[0],
                        index,
                        Some(StringCharacter::String),
                    ));
                }
                intrinsic != Intrinsic::StringPrototypeSubstr && start == end
            }
            Intrinsic::StringPrototypeRepeat => match self.graph.int32_constant(inputs[1]) {
                Some(1) => return Some(inputs[0]),
                Some(0) => true,
                _ => false,
            },
            Intrinsic::StringPrototypePadStart | Intrinsic::StringPrototypePadEnd => {
                return self
                    .graph
                    .int32_constant(inputs[1])
                    .is_some_and(|length| length <= 0)
                    .then_some(inputs[0]);
            }
            _ => return None,
        };
        (result_is_empty && empty != 0).then(|| self.constant(empty))
    }

    /// A range that is empty exactly when the offset is out of bounds.
    /// Negative offsets count from the end. In particular, slice(-1)
    /// and substr(-1) both give the last code unit or the empty string.
    fn single_code_unit_offset(intrinsic: Intrinsic, start: i32, end: i32) -> Option<i32> {
        match intrinsic {
            Intrinsic::StringPrototypeSlice => {
                if start == -1 && end == i32::MAX {
                    return Some(-1);
                }
                // NB: With negative indices, crossing zero changes the origin.
                (end != 0 && start.checked_add(1) == Some(end)).then_some(start)
            }
            Intrinsic::StringPrototypeSubstring => {
                let (start, end) = (start.max(0), end.max(0));
                (start.abs_diff(end) == 1).then_some(start.min(end))
            }
            Intrinsic::StringPrototypeSubstr => {
                // NB: An earlier negative start may clamp to zero.
                (start == -1 || (start >= 0 && end == 1)).then_some(start)
            }
            _ => None,
        }
    }

    /// Whether a call result dies in the instruction that reads it.
    fn consumed_by_read(&mut self, result: Operand, read: usize, destination: Operand) -> bool {
        // An argument slot can also be observed through the arguments object.
        if result.raw() >= self.function.layout.registers_and_locals_count {
            return false;
        }
        if result == destination {
            return true;
        }
        let live = self.live_out(read);
        let escapes = live.contains(result.raw() as usize);
        self.release_slot_set(live);
        !escapes
    }

    /// Fold either a fresh string iterator and its first step or the value of
    /// an existing iterator's next step. The intermediate results must be dead.
    fn try_build_string_step(
        &mut self,
        instruction: &Instruction,
        intrinsic: Intrinsic,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst: receiver,
            callee,
            this_value,
            arguments: [],
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        if self.holds_virtual_arguments(this_value) || !self.may_speculate(ExitKind::SlowPath) {
            return Ok(None);
        }

        let keys = &self.snapshot[self.function.executable.property_key_names];
        let is_key = |key: PropertyKeyTableIndex, name| {
            keys.get(key.0 as usize) == Some(&(ak::utf16_short_string_raw(name).unwrap() as u64))
        };
        let (result, skip, first) = if intrinsic == Intrinsic::GetStringIterator {
            // The watchpoint protects the lookup of next on the fresh iterator.
            let Some(iteration) = self.runtime.string_iteration else {
                return Ok(None);
            };
            let Some(call) = self.following_method_call(receiver) else {
                return Ok(None);
            };
            if !call.arguments.is_empty()
                || !is_key(call.property, "next")
                || self.calling_realm() != self.runtime.realm
                || self.runtime.layout.single_latin1_character_strings == 0
                || (self.runtime.helper_calls.0)(Intrinsic::StringIteratorFirst) == 0
                || !self.may_speculate(ExitKind::BadType)
            {
                return Ok(None);
            }
            (call.dst, 3, Some(iteration.watchpoint))
        } else {
            (receiver, 1, None)
        };

        let Some(Instruction::GetById {
            base, dst, property, ..
        }) = self.following_instruction(skip)
        else {
            return Ok(None);
        };
        let done = first.is_some() && is_key(property, "done");
        if base != result
            || !(done || is_key(property, "value"))
            || !self.consumed_by_read(result, self.function.instruction_index + skip, dst)
            || self.checked_intrinsic_callee(call_feedback, callee)?.is_none()
        {
            return Ok(None);
        }

        let receiver = self.read(this_value)?;
        let flow = if let Some(watchpoint) = first {
            self.assume_watchpoint_set_valid(watchpoint);
            self.build_first_string_step(receiver, done, dst)?
        } else {
            // An incompatible receiver or an exhausted iterator returns the
            // empty value without advancing, so we can exit at next.
            let value = self.emit(
                Op::CallIntrinsic {
                    intrinsic: Intrinsic::StringIteratorStep,
                },
                &[receiver],
                Some(Repr::Tagged),
            );
            let value = self.exit_if_empty(value, ExitKind::SlowPath);
            self.write(dst, value)?;
            Flow::Continue
        };
        self.function.skipped_instructions = skip;
        Ok(Some(flow))
    }

    fn build_first_string_step(&mut self, string: NodeId, done: bool, dst: Operand) -> Result<Flow, CompileFailure> {
        let string = self.emit_checked(Op::CheckString, &[string], None);
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        self.exit_instead_of_slow_path(&mut slow_paths);
        let address = self.emit(Op::StringAddress, &[string], Some(Repr::Pointer));
        let length = self.int32_string_length(&mut slow_paths, address);
        let zero = self.int32_constant(0);
        let value = if done {
            let comparison = Comparison::StrictlyEquals;
            let empty = self.emit(Op::Int32Compare { comparison }, &[length, zero], Some(Repr::Bool));
            self.emit(Op::BoxBool, &[empty], Some(Repr::Tagged))
        } else {
            // NB: Like at(0), an empty input produces undefined. A pair
            //     or deferred string needs the full code point step.
            let position = self.string_index(&mut slow_paths, zero, length, Some(StringCharacter::At));
            let point = self.emit(Op::LoadStringCodePoint, &[address, position, length], Some(Repr::Int32));
            let limit = self.int32_constant(0x10000);
            let condition = BranchCondition::IndexInBounds;
            let (single, other) = self.branch_with_cold_side(condition, &[point, limit], true);
            self.block = other;
            let value = self.emit(
                Op::CallIntrinsic {
                    intrinsic: Intrinsic::StringIteratorFirst,
                },
                &[string],
                Some(Repr::Tagged),
            );
            self.end_hot_path(&mut slow_paths, &[value]);
            self.block = single;
            let unit = self.refine(condition, true, &[point, limit]);
            self.character_string(&mut slow_paths, unit)
        };
        self.finish(slow_paths, value, dst)
    }

    /// The current instruction, or an inlined call that led to it,
    /// is in a loop.
    fn in_loop(&self) -> bool {
        core::iter::once(&self.function)
            .chain(self.callers.iter())
            .any(|function| {
                let cfg = function.cfg;
                !cfg.loops.is_empty()
                    && cfg
                        .block_for_pc(function.pc)
                        .is_some_and(|block| cfg.loops.iter().any(|body| body.blocks.binary_search(&block).is_ok()))
            })
    }

    fn own_key_shape(&self, call_feedback: u16) -> Option<OwnKeysSnapshot> {
        if !self.may_speculate(ExitKind::BadShape) || !self.may_speculate(ExitKind::NotObject) {
            return None;
        }
        let ArgumentShapeSnapshot::OwnKeys(keys) = self
            .snapshot
            .optional(self.call_feedback(call_feedback)?.argument_shape)?
        else {
            return None;
        };
        Some(keys)
    }

    fn allocate_own_property_array(&mut self, object: NodeId, keys: OwnKeysSnapshot) -> NodeId {
        if let Some(storage) = keys.storage {
            self.embed(storage);
            return self.allocate_array_storage(keys.count as u32, Some(storage));
        }

        // Load all values before allocating any pairs. A load can still
        // exit to run a getter, in which case we redo the whole call.
        let mut elements = self.node_list();
        for slot in &self.snapshot[keys.values] {
            elements.push(self.load_named_holding(object, slot.offset, slot.holds_data));
        }
        let has_values = !elements.is_empty();
        for (index, &key) in self.snapshot[keys.keys].iter().enumerate() {
            self.embed_value(key);
            let key = self.constant(key);
            if has_values {
                elements[index] = self.allocate_array(&[key, elements[index]]);
            } else {
                elements.push(key);
            }
        }
        debug_assert_eq!(elements.len(), keys.count as usize);
        let array = self.allocate_array(&elements);
        self.release_node_list(elements);
        array
    }

    /// A non-dictionary shape fixes the named keys. Objects of other
    /// classes can share the shape and have additional own keys, and
    /// adding an index does not cause a shape transition.
    fn check_plain_named_object(&mut self, argument: NodeId, shape: Option<CellId>) -> Result<NodeId, CompileFailure> {
        let mut object = self.check_object(argument);
        if let Some(shape) = shape {
            object = self.check_shapes(
                object,
                &[ShapeCheck {
                    shape,
                    dictionary_generation: None,
                }],
            );
        }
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
        Ok(object)
    }

    /// Compute the number of own properties without allocating the result array when the length
    /// is its only use. In a comparison another array length can be read first.
    /// Guard both loads at the call, before writing either destination, so a failed
    /// check resumes at the call with the original frame.
    fn try_build_own_property_count(
        &mut self,
        instruction: &Instruction,
        intrinsic: Intrinsic,
    ) -> Result<Option<Flow>, CompileFailure> {
        let count = match intrinsic {
            Intrinsic::ObjectKeys => Intrinsic::ObjectKeysLength,
            Intrinsic::ObjectValues | Intrinsic::ObjectEntries => Intrinsic::ObjectValuesLength,
            Intrinsic::ObjectGetOwnPropertyNames => Intrinsic::ObjectGetOwnPropertyNamesLength,
            Intrinsic::ObjectGetOwnPropertySymbols => Intrinsic::ObjectGetOwnPropertySymbolsLength,
            Intrinsic::ReflectOwnKeys => Intrinsic::ReflectOwnKeysLength,
            _ => return Ok(None),
        };
        let Instruction::Call {
            call_feedback,
            dst: keys,
            this_value,
            arguments: [object],
            ..
        } = *instruction
        else {
            return Ok(None);
        };
        let index = self.function.instruction_index;
        let Some(block) = self.function.cfg.block_for_pc(self.function.pc) else {
            return Ok(None);
        };
        let end = self.function.cfg.blocks[block].instructions.end;
        let next = &self.function.instructions[index + 1..end];
        let Some(first) = next.first() else {
            return Ok(None);
        };
        let Instruction::GetLength { base, dst, .. } = first.instruction else {
            return Ok(None);
        };
        // For comparisons such as Object.keys(a).length == b.length
        // either length can come first. Only move past the other read
        // if it is an array length guarded below.
        let (skip, length) = if base == keys {
            (1, dst)
        } else if let Some(second) = next.get(1)
            && let Instruction::GetLength {
                base: other,
                dst: length,
                ..
            } = second.instruction
            && other == keys
            && dst != keys
            && !self.holds_virtual_arguments(base)
            && self.keyed_feedback_bits(&first.instruction) == Some(keyed_feedback_bits::MAGICAL_LENGTH)
        {
            (2, length)
        } else {
            return Ok(None);
        };

        if !self.consumed_by_read(keys, index + skip, length)
            || !self.instruction_has_run(&next[skip - 1])
            || !self.may_speculate(ExitKind::Overflow)
            || !self.may_speculate(ExitKind::BadType)
        {
            return Ok(None);
        }
        let receiver = self.read(this_value)?;
        let argument = self.read(*object)?;
        let count = if let Some(keys) = self.own_key_shape(call_feedback) {
            let object = self.check_plain_named_object(argument, Some(keys.shape))?;
            // Accessors can replace non-writable data properties without
            // a shape change. Check those even for a count.
            for slot in &self.snapshot[keys.values] {
                if !slot.holds_data {
                    self.load_named(object, slot.offset);
                }
            }
            self.int32_constant(keys.count)
        } else if self.may_speculate(ExitKind::BadShape)
            && self.may_speculate(ExitKind::NotObject)
            && self.call_feedback(call_feedback).is_some_and(|feedback| {
                use call_feedback_flags::{NO_SINGLE_ARGUMENT_SHAPE, NON_DEFAULT_ARGUMENT_PROPERTIES};
                feedback.flags & (NO_SINGLE_ARGUMENT_SHAPE | NON_DEFAULT_ARGUMENT_PROPERTIES)
                    == NO_SINGLE_ARGUMENT_SHAPE
            })
        {
            // Different shapes and dictionaries can still all have only
            // default string properties. Read the current count each time.
            let object = self.check_plain_named_object(argument, None)?;
            let address = self.cell_address(object);
            let count = self.emit_checked(Op::LoadDefaultPropertyCount, &[address], Some(Repr::Int32));
            if intrinsic == Intrinsic::ObjectGetOwnPropertySymbols {
                self.int32_constant(0)
            } else {
                self.emit_checked(Op::CheckNonNegativeInt32, &[count], Some(Repr::Int32))
            }
        } else {
            let count = self.emit(
                Op::CallIntrinsic { intrinsic: count },
                &[receiver, argument],
                Some(Repr::Int32),
            );
            self.emit_checked(Op::CheckNonNegativeInt32, &[count], Some(Repr::Int32))
        };
        let boxed = self.emit(Op::BoxInt32, &[count], Some(Repr::Tagged));
        if skip == 2 {
            self.build_checked_array_length(dst, base)?;
        }
        self.write(length, boxed)?;
        self.function.skipped_instructions = skip;
        Ok(Some(Flow::Continue))
    }

    /// Builds `String.fromCharCode` of an int32 whose code unit (ToUint16)
    /// is Latin-1, and `String.fromCodePoint` (`intrinsic`) of an int32 that is
    /// a Latin-1 code point, as the VM's string of that character, if the
    /// site saw only the builtin, and in a cold slow path otherwise, which
    /// also throws the RangeError of code points out of range. Returns
    /// `None`, having built nothing, if the site saw something else.
    pub(super) fn try_build_string_from_char_code(
        &mut self,
        intrinsic: Intrinsic,
        call_feedback: u16,
        dst: Operand,
        callee: Operand,
        argument: Operand,
    ) -> Result<Option<Flow>, CompileFailure> {
        // NB: Checks nothing yet, so building nothing is fine.
        if self.peek_intrinsic_callee(call_feedback) != Some(intrinsic)
            || self.checked_intrinsic_callee(call_feedback, callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let code = self.read(argument)?;
        let code = self.int32_or_slow_path(&mut slow_paths, code);
        // NB: A code point is no code unit: Negative ones go to the slow path, which throws, as unsigned numbers
        //     above the Latin-1 ones.
        let (code_unit, latin1) = if intrinsic == Intrinsic::StringFromCharCode {
            let mask = self.int32_constant(0xFFFF);
            let code_unit = self.emit(
                Op::Int32Binary {
                    op: BinaryOp::BitwiseAnd,
                },
                &[code, mask],
                Some(Repr::Int32),
            );
            (code_unit, Comparison::LessThan)
        } else {
            (code, Comparison::Below)
        };
        let latin1_limit = self.int32_constant(0x100);
        let code_unit = self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::Int32(latin1),
            &[code_unit, latin1_limit],
            true,
        );
        let string = self.emit(Op::SingleCharacterString, &[code_unit], Some(Repr::Tagged));
        self.finish(slow_paths, string, dst).map(Some)
    }

    /// Builds `String.prototype.concat` of a string and string arguments as
    /// their concatenation, with a `ConcatenateStrings` for each argument,
    /// if the site saw only the builtin, and in a cold slow path otherwise,
    /// which converts other values to strings, running their code, or makes
    /// what the concatenations did not make (they make nothing observable
    /// before). Returns `None`, having built nothing, if the site saw
    /// something else.
    fn try_build_string_concat(
        &mut self,
        call_feedback: u16,
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        arguments: &[Operand],
    ) -> Result<Option<Flow>, CompileFailure> {
        // NB: Checks nothing yet, so building nothing is fine.
        if self.peek_intrinsic_callee(call_feedback) != Some(Intrinsic::StringPrototypeConcat)
            || self.checked_intrinsic_callee(call_feedback, callee)?.is_none()
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let value = self.read(this_value)?;
        let mut result = self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[value], true);
        let mut strings = self.node_list();
        for argument in arguments {
            let value = self.read(*argument)?;
            strings.push(self.branch_to_slow_path(&mut slow_paths, BranchCondition::String, &[value], true));
        }
        for &string in &strings {
            let concatenation = self.emit(
                Op::ConcatenateStrings { key: false },
                &[result, string],
                Some(Repr::Tagged),
            );
            result = self.branch_if_empty(&mut slow_paths, concatenation);
        }
        self.release_node_list(strings);
        self.finish(slow_paths, result, dst).map(Some)
    }

    /// The intrinsic a call site's feedback saw as its single callee, if any.
    fn peek_intrinsic_callee(&self, call_feedback: u16) -> Option<Intrinsic> {
        self.call_feedback(call_feedback)?
            .monomorphic_intrinsic()
            .map(|(_, intrinsic)| intrinsic)
    }

    /// Define an indexed data property in dense storage, including a hole or
    /// the next element of an array. Other definitions take a cold slow path.
    pub(super) fn build_create_data_property(
        &mut self,
        object: Operand,
        property: Operand,
        value: Operand,
    ) -> Result<Option<Flow>, CompileFailure> {
        let operands = [object, property, value];
        if !self.may_speculate(ExitKind::SlowPath)
            || !self.arrays_inherit_no_elements()
            || operands.iter().any(|operand| self.holds_virtual_arguments(*operand))
        {
            return Ok(None);
        }
        let mut slow_paths = self.start_slow_paths(None)?;
        let object = self.read(object)?;
        let key = self.read_value(property)?;
        let value = self.read(value)?;
        let index = self.int32_or_slow_path(&mut slow_paths, key);
        let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[object], true);
        let kind = ElementsKind::Holey;
        let object = self.branch_unless_elements_kind(&mut slow_paths, object, kind);
        let address = self.cell_address(object);
        let index = self.element_index_or_append(&mut slow_paths, object, address, index, value);

        // A hole needs an extensible object. Defining the last element can
        // make the elements packed, which the runtime takes care of.
        self.branch_to_slow_path(&mut slow_paths, BranchCondition::Extensible, &[address], true);
        let length = self.emit(Op::LoadElementsLength, &[address], Some(Repr::Int32));
        let one = self.int32_constant(1);
        let last = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Sub },
            &[length, one],
            Some(Repr::Int32),
        );
        let index = self.branch_to_slow_path(&mut slow_paths, BranchCondition::IndexInBounds, &[index, last], true);
        self.emit(Op::StoreElementAt { kind }, &[address, index, value], None);
        self.end_hot_path(&mut slow_paths, &[]);
        self.join_hot_paths(slow_paths);
        Ok(Some(Flow::Continue))
    }
}
