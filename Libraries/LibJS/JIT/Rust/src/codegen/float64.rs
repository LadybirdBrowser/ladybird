/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of number ops: unboxing and boxing of numbers, double
//! arithmetic and comparisons, conversions, and `Math` functions of
//! doubles. `Repr::Float64` values are in floating point registers.

use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::DoubleCondition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::codegen::CodeAnnotation;
use crate::codegen::Codegen;
use crate::codegen::InputValue;
use crate::ir::BinaryOp;
use crate::ir::Comparison;
use crate::ir::Float64Function;
use crate::ir::Float64UnaryOp;
use crate::ir::NodeId;
use crate::ir::value;

const SIGN_BIT: u64 = 1 << 63;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// `UnboxDouble`: the double of a tagged double, its bits.
    pub(in crate::codegen) fn emit_unbox_double(&mut self, node: NodeId) {
        let (input, output) = (self.input(node, 0), self.float_output(node));
        self.masm.move_gpr_to_double(output, input);
    }

    /// `CheckNumber`: the double of a tagged number, which exits for other
    /// values.
    pub(in crate::codegen) fn emit_check_number(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (input, output, scratch) = (self.input(node, 0), self.float_output(node), self.pinned.scratch);
        let (not_int32, done) = (self.masm.new_label(), self.masm.new_label());
        // NB: Every value but the doubles is a NaN as a double, and only one NaN is a value itself. Doubles come first,
        //     with a single taken branch, since most numbers that are not known to be int32 are doubles.
        self.masm.move_gpr_to_double(output, input);
        self.masm.branch_double(DoubleCondition::Ordered, output, output, done);
        self.branch_on_tag(Condition::NotEqual, input, value::INT32_TAG, scratch, not_int32);
        self.masm.convert_int32_to_double(output, input);
        self.masm.jump(done);
        self.masm.bind(not_int32);
        self.branch_on_tag(Condition::NotEqual, input, value::BASE_TAG, scratch, exit);
        self.masm.bind(done);
    }

    /// Jumps to `yes` if the tagged `value` is a double, falling through
    /// otherwise.
    pub(in crate::codegen) fn emit_double_test(&mut self, value: Gpr, yes: Label) {
        let scratch = self.pinned.scratch;
        self.masm.shr64_imm(scratch, value, value::TAG_SHIFT);
        // NB: Canonical NaN has the tag bits other values have set.
        self.masm
            .branch32_imm(Condition::Equal, scratch, i32::from(value::BASE_TAG), yes);
        self.masm.and32_imm(scratch, scratch, u32::from(value::BASE_TAG));
        self.masm
            .branch32_imm(Condition::NotEqual, scratch, i32::from(value::BASE_TAG), yes);
    }

    /// `BoxFloat64`: the tagged number of a double.
    pub(in crate::codegen) fn emit_box_float64(&mut self, node: NodeId) {
        let (input, output) = (self.float_input(node, 0), self.output(node));
        self.box_number(output, input);
    }

    /// `Float64Unary`: `op` of a double. Floor, ceil and trunc are machine
    /// instructions, fround converts to a float and back, and f16round
    /// rounds to a half. Round rounds up from the floor for fractions of at
    /// least a half, and a zero result of it has the sign of the input,
    /// which makes -0 where `Math` does. Sign compares the input with zero.
    pub(in crate::codegen) fn emit_float64_unary(&mut self, node: NodeId, op: Float64UnaryOp) {
        let (input, output) = (self.float_input(node, 0), self.float_output(node));
        match op {
            Float64UnaryOp::Abs => self.masm.abs_double(output, input),
            Float64UnaryOp::Negate => self.masm.neg_double(output, input),
            Float64UnaryOp::Sqrt => self.masm.sqrt_double(output, input),
            Float64UnaryOp::Floor => self.masm.floor_double(output, input),
            Float64UnaryOp::Ceil => self.masm.ceil_double(output, input),
            Float64UnaryOp::Trunc => self.masm.trunc_double(output, input),
            Float64UnaryOp::Fround => self.masm.round_double_to_float(output, input),
            Float64UnaryOp::F16round => self.masm.round_double_to_half(output, input),
            Float64UnaryOp::Sign => {
                let zero = Self::lowering_fpr(0);
                let (negative, done) = (self.masm.new_label(), self.masm.new_label());
                self.masm.move_double_imm(zero, 0.0);
                self.masm.move_double(output, input);
                // NB: NaN and the zeros are their own sign, which the output
                //     holds already. The output is written again only after
                //     the last read of the input, so they may share a
                //     register.
                self.masm
                    .branch_double(DoubleCondition::EqualOrUnordered, input, zero, done);
                self.masm
                    .branch_double(DoubleCondition::LessThan, input, zero, negative);
                self.masm.move_double_imm(output, 1.0);
                self.masm.jump(done);
                self.masm.bind(negative);
                self.masm.move_double_imm(output, -1.0);
                self.masm.bind(done);
            }
            Float64UnaryOp::Round => {
                let (fraction, constant) = (Self::lowering_fpr(0), Self::lowering_fpr(1));
                let (rounded, done) = (self.masm.new_label(), self.masm.new_label());
                let scratch = self.pinned.scratch;
                self.masm.floor_double(output, input);
                // NB: The difference of a double and its floor is exact; it
                //     is NaN for infinities and NaN, which are their own floor.
                self.masm.sub_double(fraction, input, output);
                self.masm.move_double_imm(constant, 0.5);
                self.masm
                    .branch_double(DoubleCondition::LessThanOrUnordered, fraction, constant, rounded);
                self.masm.move_double_imm(constant, 1.0);
                self.masm.add_double(output, output, constant);
                self.masm.bind(rounded);
                // NB: The bits of +0 are zero.
                self.masm.move_double_to_gpr(scratch, output);
                self.masm.branch_test64(Condition::NonZero, scratch, u64::MAX, done);
                self.masm.move_double_to_gpr(scratch, input);
                self.masm.and64_imm(scratch, scratch, SIGN_BIT);
                self.masm.move_gpr_to_double(output, scratch);
                self.masm.bind(done);
            }
        }
    }

    /// `CallFloat64Function`: calls the runtime's function of doubles. The
    /// registers C calls take their first doubles in (and return the first
    /// in) are lowering registers, which hold no values. A fourth argument
    /// register may hold an input, so it is written after every other input
    /// was read. `Random` draws its number in the code (see
    /// `emit_math_random()`).
    pub(in crate::codegen) fn emit_call_float64_function(
        &mut self,
        node: NodeId,
        function: Float64Function,
    ) -> Result<(), CompileFailure> {
        let address = (self.runtime.float64_functions.0)(function);
        if address == 0 {
            return Err(CompileFailure::MissingRuntimeHelper { opcode: None });
        }
        if function == Float64Function::Random {
            self.emit_math_random(node, address);
            return Ok(());
        }
        for index in 0..function.argument_count() {
            let argument = M::ARGUMENT_FPRS[index];
            assert!(index + 1 == function.argument_count() || argument == Self::lowering_fpr(index));
            let input = self.float_input(node, index);
            self.masm.move_double(argument, input);
        }
        self.masm.call_absolute(address);
        let output = self.float_output(node);
        self.masm.move_double(output, M::ARGUMENT_FPRS[0]);
        Ok(())
    }

    /// `CallFloat64Function` of `Random`: draws the next number of the
    /// XorShift128+ generator of the realm of the native function in input
    /// 0, like `XorShift128PlusRNG::get()` of the runtime does. A generator
    /// whose state is all zeros is not seeded yet: the runtime's function at
    /// `address` seeds it and draws its first number. The node counts as a
    /// call, so no value lives in the argument registers across it.
    fn emit_math_random(&mut self, node: NodeId, address: u64) {
        let layout = &self.runtime.layout;
        let state = layout.realm_random_number_generator_state as i32;
        let [function, realm, low, high, sum] = [0, 1, 2, 3, 4].map(|index| M::ARGUMENT_GPRS[index]);
        let output = self.float_output(node);
        let scale = if output == M::ARGUMENT_FPRS[0] {
            M::ARGUMENT_FPRS[1]
        } else {
            M::ARGUMENT_FPRS[0]
        };
        let (seed, done) = (self.masm.new_label(), self.masm.new_label());

        let input = self.input(node, 0);
        self.masm.move64(function, input);
        let realm_of_function = Address::new(function, layout.native_function_realm as i32);
        self.emit_load_compressed_cell(realm, &realm_of_function);
        self.masm.load64(low, &Address::new(realm, state));
        self.masm.load64(high, &Address::new(realm, state + 8));
        self.masm.or64(sum, low, high);
        self.masm.branch64_imm(Condition::Equal, sum, 0, seed);

        // NB: The function is not needed from here on, so its register is free.
        let temp = function;
        self.masm
            .store64(&StoreAddress::without_cells(Address::new(realm, state)), high);
        self.masm.add64(sum, high, low);
        self.masm.shl64_imm(temp, low, 23);
        self.masm.xor64(low, low, temp);
        self.masm.shr64_imm(temp, low, 18);
        self.masm.xor64(low, low, temp);
        self.masm.shr64_imm(temp, high, 5);
        self.masm.xor64(temp, temp, high);
        self.masm.xor64(low, low, temp);
        self.masm
            .store64(&StoreAddress::without_cells(Address::new(realm, state + 8)), low);
        self.masm.add64(sum, sum, low);
        // NB: The number is the low 53 bits, scaled to be less than 1.
        self.masm.shl64_imm(sum, sum, 11);
        self.masm.shr64_imm(sum, sum, 11);
        self.masm.convert_int64_to_double(output, sum);
        self.masm.move_double_imm(scale, 1.0 / (1u64 << 53) as f64);
        self.masm.mul_double(output, output, scale);
        self.masm.jump(done);

        self.masm.bind(seed);
        self.masm.call_absolute(address);
        self.masm.move_double(output, M::ARGUMENT_FPRS[0]);
        self.masm.bind(done);
    }

    /// `Float64Binary`: `op` of two doubles.
    pub(in crate::codegen) fn emit_float64_binary(&mut self, node: NodeId, op: BinaryOp) {
        let (lhs, rhs, output) = (
            self.float_input(node, 0),
            self.float_input(node, 1),
            self.float_output(node),
        );
        match op {
            BinaryOp::Add => self.masm.add_double(output, lhs, rhs),
            BinaryOp::Sub => self.masm.sub_double(output, lhs, rhs),
            BinaryOp::Mul => self.masm.mul_double(output, lhs, rhs),
            BinaryOp::Div => self.masm.div_double(output, lhs, rhs),
            _ => unreachable!("only Add, Sub, Mul and Div are double operations"),
        }
    }

    /// `Float64Compare`: `comparison` of two doubles, as a boolean. Only
    /// the inequalities hold for NaN.
    pub(in crate::codegen) fn emit_float64_compare(&mut self, node: NodeId, comparison: Comparison) {
        let (lhs, rhs, output) = (self.float_input(node, 0), self.float_input(node, 1), self.output(node));
        self.masm
            .compare_double_set(double_condition(comparison), output, lhs, rhs);
    }

    /// `Float64ToInt32`: ToInt32 of a double. Doubles in the int64 range
    /// truncate to an int64 whose low half it is.
    pub(in crate::codegen) fn emit_float64_to_int32(&mut self, node: NodeId) {
        let (input, output) = (self.float_input(node, 0), self.output(node));
        let large = self.masm.new_label();
        if self.masm.branch_double_to_int32_modular(output, input, large) {
            let done = self.masm.new_label();
            self.masm.bind(done);
            self.deferred_large_conversions.push((node, large, done));
        }
    }

    /// The conversions of doubles out of the int64 range, for which x - floor(x
    /// / 2^32) * 2^32 is exact (they are integers, and every step is), and in
    /// [0, 2^32). NaN and infinities truncate to a number whose low half is 0.
    pub(in crate::codegen) fn emit_deferred_large_conversions(&mut self) {
        for (node, large, done) in self.deferred_large_conversions.take() {
            self.annotate(CodeAnnotation::Deferred(node));
            self.masm.bind(large);
            let (input, output) = (self.float_input(node, 0), self.output(node));
            let (multiple, constant) = (Self::lowering_fpr(0), Self::lowering_fpr(1));
            self.masm.move_double_imm(constant, 2f64.powi(-32));
            self.masm.mul_double(multiple, input, constant);
            self.masm.floor_double(multiple, multiple);
            self.masm.move_double_imm(constant, 2f64.powi(32));
            self.masm.mul_double(multiple, multiple, constant);
            self.masm.sub_double(multiple, input, multiple);
            self.masm.truncate_double_to_int64(output, multiple);
            self.masm.move32(output, output);
            self.masm.jump(done);
        }
    }

    /// ToUint8Clamp ( argument ), https://tc39.es/ecma262/#sec-touint8clamp
    /// NB: The input has already undergone ToNumber. Bounds checks also
    ///     handle infinities, before converting the finite value to an integer.
    pub(in crate::codegen) fn emit_float64_to_uint8_clamped(&mut self, node: NodeId) {
        let (input, output) = (self.float_input(node, 0), self.output(node));
        let (fraction, constant) = (Self::lowering_fpr(0), Self::lowering_fpr(1));
        let (increment, done) = (self.masm.new_label(), self.masm.new_label());
        // 1. Let number be ? ToNumber(argument).
        // 2. If number is NaN, return +0𝔽.
        // 3. Let mv be the extended mathematical value of number.
        // 4. Let clamped be the result of clamping mv between 0 and 255.
        self.masm.move_imm32(output, 0);
        self.masm.move_double_imm(constant, 0.0);
        self.masm
            .branch_double(DoubleCondition::LessThanOrEqualOrUnordered, input, constant, done);
        self.masm.move_imm32(output, 255);
        self.masm.move_double_imm(constant, 255.0);
        self.masm
            .branch_double(DoubleCondition::GreaterThanOrEqual, input, constant, done);
        // 5. Let f be floor(clamped).
        self.masm.floor_double(fraction, input);
        self.masm.truncate_double_to_int64(output, fraction);
        // 6. If clamped < f + 0.5, return 𝔽(f).
        // 7. If clamped > f + 0.5, return 𝔽(f + 1).
        // NB: Subtracting the floor is exact in this range.
        self.masm.sub_double(fraction, input, fraction);
        self.masm.move_double_imm(constant, 0.5);
        self.masm
            .branch_double(DoubleCondition::LessThan, fraction, constant, done);
        self.masm
            .branch_double(DoubleCondition::GreaterThan, fraction, constant, increment);
        // 8. If f is even, return 𝔽(f).
        self.masm.branch_test32(Condition::Zero, output, 1, done);
        // 9. Return 𝔽(f + 1).
        self.masm.bind(increment);
        self.masm.add32_imm(output, output, 1);
        self.masm.bind(done);
    }

    /// `Uint32ShiftRight`: the bits of the unsigned result of `>>>`, which
    /// shifts by the low five bits of the amount.
    pub(in crate::codegen) fn emit_uint32_shift_right(&mut self, node: NodeId) {
        let (lhs, output) = (self.input(node, 0), self.output(node));
        match self.input_value(node, 1) {
            InputValue::Register(amount) => self.masm.shr32(output, lhs, amount),
            InputValue::Constant(bits) => self.masm.shr32_imm(output, lhs, (bits & 31) as u8),
        }
    }

    /// `Uint32ToFloat64`: the double of the bits of an int32, as an unsigned
    /// integer.
    pub(in crate::codegen) fn emit_uint32_to_float64(&mut self, node: NodeId) {
        let (input, output) = (self.input(node, 0), self.float_output(node));
        let scratch = self.pinned.scratch;
        self.masm.move32(scratch, input);
        self.masm.convert_int64_to_double(output, scratch);
    }
}

/// The condition of a comparison of doubles: false if either is NaN, but
/// for the inequalities.
pub(in crate::codegen) fn double_condition(comparison: Comparison) -> DoubleCondition {
    match comparison {
        Comparison::LessThan => DoubleCondition::LessThan,
        Comparison::LessThanEquals => DoubleCondition::LessThanOrEqual,
        Comparison::GreaterThan => DoubleCondition::GreaterThan,
        Comparison::GreaterThanEquals => DoubleCondition::GreaterThanOrEqual,
        Comparison::StrictlyEquals | Comparison::LooselyEquals => DoubleCondition::Equal,
        Comparison::StrictlyInequals | Comparison::LooselyInequals => DoubleCondition::NotEqualOrUnordered,
        Comparison::Below | Comparison::BelowOrEqual | Comparison::Above | Comparison::AboveOrEqual => {
            unreachable!("doubles compare signed")
        }
    }
}
