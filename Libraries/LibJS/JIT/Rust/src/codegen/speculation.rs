/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the nodes of speculated representations: checks and
//! conversions between tagged and unboxed values, and int32 arithmetic and
//! comparisons, which exit where the speculation fails.

use super::Codegen;
use super::InputValue;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::Comparison;
use crate::ir::NodeId;
use crate::ir::value;
use core::cmp::Ordering;

/// The condition of an int32 comparison.
pub(super) fn int32_condition(comparison: Comparison) -> Condition {
    match comparison {
        Comparison::LessThan => Condition::LessThan,
        Comparison::LessThanEquals => Condition::LessThanOrEqual,
        Comparison::GreaterThan => Condition::GreaterThan,
        Comparison::GreaterThanEquals => Condition::GreaterThanOrEqual,
        Comparison::StrictlyEquals | Comparison::LooselyEquals => Condition::Equal,
        Comparison::StrictlyInequals | Comparison::LooselyInequals => Condition::NotEqual,
        Comparison::Below => Condition::Below,
        Comparison::BelowOrEqual => Condition::BelowOrEqual,
        Comparison::Above => Condition::Above,
        Comparison::AboveOrEqual => Condition::AboveOrEqual,
    }
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    pub(super) fn emit_check_int32(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (input, output, scratch) = (self.input(node, 0), self.output(node), self.pinned.scratch);
        self.branch_on_tag(Condition::NotEqual, input, value::INT32_TAG, scratch, exit);
        self.masm.move32(output, input);
    }

    pub(super) fn emit_check_float64_int32(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (input, output) = (self.float_input(node, 0), self.output(node));
        self.masm.branch_convert_double_to_int32(output, input, exit);
    }

    pub(super) fn emit_check_identity_comparable(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let ok = self.masm.new_label();
        self.branch_if_identity_comparable(node, ok);
        self.masm.jump(exit);
        self.masm.bind(ok);
    }

    /// Branches to `target` if either input of `node` is strictly equal to a value exactly when their bits are.
    pub(super) fn branch_if_identity_comparable(&mut self, node: NodeId, target: Label) {
        let (scratch, temp) = (self.pinned.scratch, self.temp(node, 0));
        for input in 0..2 {
            let value = self.input(node, input);
            self.masm.shr64_imm(scratch, value, 48);
            // Objects and symbols only differ in the second lowest tag bit,
            // undefined and null in the lowest.
            self.masm.or32_imm(temp, scratch, 2);
            self.masm
                .branch32_imm(Condition::Equal, temp, i32::from(value::OBJECT_TAG | 2), target);
            self.masm
                .branch32_imm(Condition::Equal, scratch, i32::from(value::BOOLEAN_TAG), target);
            self.masm.or32_imm(temp, scratch, 1);
            self.masm
                .branch32_imm(Condition::Equal, temp, i32::from(value::NULL_TAG), target);
        }
    }

    /// `dst` = the tagged value of the `Repr::Int32` value in `int32`.
    pub(super) fn emit_box_int32(&mut self, dst: Gpr, int32: Gpr) {
        self.masm.set_high16(dst, int32, value::INT32_TAG);
    }

    /// `dst` = the tagged boolean of the 0 or 1 in `boolean`.
    pub(super) fn emit_box_bool(&mut self, dst: Gpr, boolean: Gpr) {
        self.masm.zero_extend32_with_high16(dst, boolean, value::BOOLEAN_TAG);
    }

    /// `dst` = the tagged value of the value of representation `repr` in
    /// register number `register` of either class.
    pub(super) fn emit_box_register(&mut self, dst: Gpr, register: u8, repr: Repr) {
        match super::register_of(register) {
            super::Register::General(register) if repr == Repr::Int32 => self.emit_box_int32(dst, register),
            super::Register::General(register) => self.emit_box(dst, register, repr),
            super::Register::Float(register) => self.box_number(dst, register),
        }
    }

    /// `dst` = the tagged value of `value`, whose representation is `repr`.
    /// `dst` may be `value`. Only the low 32 bits of an int32 have to be those of a `Repr::Int32` value, since runtime
    /// functions return int32 values with anything in the other ones.
    pub(super) fn emit_box(&mut self, dst: Gpr, value: Gpr, repr: Repr) {
        match repr {
            Repr::Tagged => {
                if dst != value {
                    self.masm.move64(dst, value);
                }
            }
            Repr::Int32 => self.masm.zero_extend32_with_high16(dst, value, value::INT32_TAG),
            Repr::Bool => self.emit_box_bool(dst, value),
            Repr::Float64 => {
                let number = Self::lowering_fpr(0);
                self.masm.move_gpr_to_double(number, value);
                self.box_number(dst, number);
            }
            Repr::Pointer => unreachable!("cell addresses are never boxed"),
        }
    }

    pub(super) fn emit_int32_binary(&mut self, node: NodeId, op: BinaryOp) {
        if op == BinaryOp::Mod {
            self.emit_int32_remainder(node);
            return;
        }
        let (lhs, output) = (self.input(node, 0), self.output(node));
        let scratch = self.pinned.scratch;
        let rhs = match self.input_value(node, 1) {
            InputValue::Register(rhs) => rhs,
            InputValue::Constant(bits) => {
                let imm = bits as u32;
                match op {
                    BinaryOp::Add => {
                        let exit = self.exit_site(node);
                        self.masm.branch_add32_imm_overflow(output, lhs, imm as i32, exit);
                    }
                    BinaryOp::Sub => {
                        let exit = self.exit_site(node);
                        self.masm.branch_sub32_imm_overflow(output, lhs, imm as i32, exit);
                    }
                    BinaryOp::Mul => {
                        let exit = self.exit_site(node);
                        let factor = imm.cast_signed();
                        // A zero product is -0 if one operand is negative and the other one is zero.
                        match factor.cmp(&0) {
                            Ordering::Less => self.masm.branch32_imm(Condition::Equal, lhs, 0, exit),
                            Ordering::Equal => self.masm.branch32_imm(Condition::LessThan, lhs, 0, exit),
                            Ordering::Greater => {}
                        }
                        self.masm.branch_mul32_imm_overflow(output, lhs, factor, exit);
                    }
                    BinaryOp::BitwiseAnd => self.masm.and32_imm(output, lhs, imm),
                    BinaryOp::BitwiseOr => self.masm.or32_imm(output, lhs, imm),
                    BinaryOp::BitwiseXor => self.masm.xor32_imm(output, lhs, imm),
                    // NB: Shifts use the low five bits of the amount.
                    BinaryOp::LeftShift => self.masm.shl32_imm(output, lhs, (imm & 31) as u8),
                    BinaryOp::RightShift => self.masm.sar32_imm(output, lhs, (imm & 31) as u8),
                    BinaryOp::UnsignedRightShift => {
                        let exit = self.exit_site(node);
                        self.masm.shr32_imm(output, lhs, (imm & 31) as u8);
                        self.masm.branch32_imm(Condition::LessThan, output, 0, exit);
                    }
                    BinaryOp::Div | BinaryOp::Mod => unreachable!("not lowered here"),
                }
                return;
            }
        };
        match op {
            BinaryOp::Add => {
                let exit = self.exit_site(node);
                self.masm.branch_add32_overflow(output, lhs, rhs, exit);
            }
            BinaryOp::Sub => {
                let exit = self.exit_site(node);
                self.masm.branch_sub32_overflow(output, lhs, rhs, exit);
            }
            BinaryOp::Mul => {
                let exit = self.exit_site(node);
                self.masm.branch_mul32_overflow(output, lhs, rhs, exit);
                // A zero product is -0 if either operand is negative.
                let nonzero = self.masm.new_label();
                self.masm.branch_test32(Condition::NonZero, output, u32::MAX, nonzero);
                self.masm.or32(scratch, lhs, rhs);
                self.masm.branch32_imm(Condition::LessThan, scratch, 0, exit);
                self.masm.bind(nonzero);
            }
            BinaryOp::BitwiseAnd => self.masm.and32(output, lhs, rhs),
            BinaryOp::BitwiseOr => self.masm.or32(output, lhs, rhs),
            BinaryOp::BitwiseXor => self.masm.xor32(output, lhs, rhs),
            BinaryOp::LeftShift => self.masm.shl32(output, lhs, rhs),
            BinaryOp::RightShift => self.masm.sar32(output, lhs, rhs),
            BinaryOp::UnsignedRightShift => {
                let exit = self.exit_site(node);
                self.masm.shr32(output, lhs, rhs);
                self.masm.branch32_imm(Condition::LessThan, output, 0, exit);
            }
            BinaryOp::Div => unreachable!("division is no int32 operation"),
            BinaryOp::Mod => unreachable!("remainders are lowered on their own"),
        }
    }

    pub(super) fn emit_int32_wrapping_binary(&mut self, node: NodeId, op: BinaryOp) {
        let (lhs, output) = (self.input(node, 0), self.output(node));
        match (op, self.input_value(node, 1)) {
            (BinaryOp::Add, InputValue::Register(rhs)) => self.masm.add32(output, lhs, rhs),
            (BinaryOp::Add, InputValue::Constant(bits)) => self.masm.add32_imm(output, lhs, bits as i32),
            (BinaryOp::Sub, InputValue::Register(rhs)) => self.masm.sub32(output, lhs, rhs),
            (BinaryOp::Sub, InputValue::Constant(bits)) => self.masm.sub32_imm(output, lhs, bits as i32),
            (BinaryOp::Mul, InputValue::Register(rhs)) => self.masm.mul32(output, lhs, rhs),
            (BinaryOp::Mul, InputValue::Constant(bits)) => self.masm.mul32_imm(output, lhs, bits as u32),
            (BinaryOp::UnsignedRightShift, InputValue::Register(rhs)) => self.masm.shr32(output, lhs, rhs),
            // NB: Shifts use the low five bits of the amount.
            (BinaryOp::UnsignedRightShift, InputValue::Constant(bits)) => {
                self.masm.shr32_imm(output, lhs, (bits & 31) as u8);
            }
            _ => unreachable!("only additions, subtractions, multiplications and unsigned right shifts wrap"),
        }
    }

    /// The remainder of int32 values, which exits for a zero divisor and a
    /// zero remainder of a negative dividend (-0). Needs a temp.
    ///
    /// NB: There is no portable integer division here, so the quotient is
    ///     the truncated double quotient, which is exact for int32 operands:
    ///     the double division errs by less than 2^-22 / |rhs|, and a
    ///     quotient that is not an integer is at least 1 / |rhs| away from
    ///     one.
    ///
    /// OPTIMIZATION: Nonnegative dividends of positive powers of two (like the sizes of ring buffers and hash
    ///     tables) take a mask instead. A divisor that is no constant is tested for being one in a few instructions.
    fn emit_int32_remainder(&mut self, node: NodeId) {
        let (lhs, output) = (self.input(node, 0), self.output(node));
        let (scratch, quotient) = (self.pinned.scratch, self.temp(node, 0));
        let exit = self.exit_site(node);
        let rhs = self.input_value(node, 1);
        let (divide, done) = (self.masm.new_label(), self.masm.new_label());
        match rhs {
            InputValue::Register(rhs) => {
                self.masm.sub32_imm(quotient, rhs, 1);
                self.masm.and32(scratch, quotient, rhs);
                self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, divide);
                self.masm.branch32_imm(Condition::LessThanOrEqual, rhs, 0, divide);
                self.masm.branch32_imm(Condition::LessThan, lhs, 0, divide);
                self.masm.and32(output, lhs, quotient);
                self.masm.jump(done);
            }
            InputValue::Constant(bits) => {
                let divisor = (bits as u32).cast_signed();
                if divisor > 0 && divisor.cast_unsigned().is_power_of_two() {
                    self.masm.branch32_imm(Condition::LessThan, lhs, 0, divide);
                    self.masm.and32_imm(output, lhs, (divisor - 1).cast_unsigned());
                    self.masm.jump(done);
                }
            }
        }
        self.masm.bind(divide);
        let (lhs_number, rhs_number) = (Self::lowering_fpr(0), Self::lowering_fpr(1));
        self.masm.convert_int32_to_double(lhs_number, lhs);
        match rhs {
            InputValue::Register(rhs) => {
                self.masm.branch_test32(Condition::Zero, rhs, u32::MAX, exit);
                self.masm.convert_int32_to_double(rhs_number, rhs);
                self.masm.sign_extend32_to_64(scratch, rhs);
            }
            InputValue::Constant(bits) => {
                let divisor = (bits as u32).cast_signed();
                if divisor == 0 {
                    self.masm.jump(exit);
                }
                self.masm.move_double_imm(rhs_number, f64::from(divisor));
                self.masm.move_imm64(scratch, i64::from(divisor).cast_unsigned());
            }
        }
        self.masm.div_double(lhs_number, lhs_number, rhs_number);
        self.masm.truncate_double_to_int64(quotient, lhs_number);
        self.masm.mul64(quotient, quotient, scratch);
        self.masm.sign_extend32_to_64(scratch, lhs);
        self.masm.sub64(scratch, scratch, quotient);
        let nonzero = self.masm.new_label();
        self.masm.branch_test32(Condition::NonZero, scratch, u32::MAX, nonzero);
        self.masm.branch32_imm(Condition::LessThan, lhs, 0, exit);
        self.masm.bind(nonzero);
        self.masm.move32(output, scratch);
        self.masm.bind(done);
    }

    pub(super) fn emit_int32_compare(&mut self, node: NodeId, comparison: Comparison) {
        let (lhs, output) = (self.input(node, 0), self.output(node));
        let condition = int32_condition(comparison);
        match self.input_value(node, 1) {
            InputValue::Register(rhs) => self.masm.compare32_set(condition, output, lhs, rhs),
            InputValue::Constant(bits) => self.masm.compare32_imm_set(condition, output, lhs, bits as i32),
        }
    }
}
