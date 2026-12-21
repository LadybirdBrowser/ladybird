/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Unary, binary, logical, conditional and update expressions.

use crate::ast::BinaryOp;
use crate::bytecode::operand::Operand;

use crate::bytecode::instruction::typed as op;

use super::context::Generator;

pub(super) fn emit_binary_op(
    generator: &mut Generator<'_>,
    op: BinaryOp,
    dst: Operand,
    lhs: Operand,
    rhs: Operand,
) -> Option<u16> {
    let mut comparison_feedback = None;
    macro_rules! arithmetic {
        ($instruction:ident $(, $feedback:ident)?) => {{
            let arith_feedback = generator.next_arith_feedback();
            generator.put_with_destination(op::$instruction {
                arith_feedback,
                dst,
                lhs,
                rhs,
            });
            $($feedback = Some(arith_feedback);)?
        }};
    }

    match op {
        BinaryOp::Addition => arithmetic!(Add),
        BinaryOp::Subtraction => arithmetic!(Sub),
        BinaryOp::Multiplication => arithmetic!(Mul),
        BinaryOp::Division => arithmetic!(Div),
        BinaryOp::Modulo => arithmetic!(Mod),
        BinaryOp::Exponentiation => arithmetic!(Exp),
        BinaryOp::StrictlyEquals => arithmetic!(StrictlyEquals, comparison_feedback),
        BinaryOp::StrictlyInequals => arithmetic!(StrictlyInequals, comparison_feedback),
        BinaryOp::LooselyEquals => arithmetic!(LooselyEquals, comparison_feedback),
        BinaryOp::LooselyInequals => arithmetic!(LooselyInequals, comparison_feedback),
        BinaryOp::GreaterThan => arithmetic!(GreaterThan, comparison_feedback),
        BinaryOp::GreaterThanEquals => arithmetic!(GreaterThanEquals, comparison_feedback),
        BinaryOp::LessThan => arithmetic!(LessThan, comparison_feedback),
        BinaryOp::LessThanEquals => arithmetic!(LessThanEquals, comparison_feedback),
        BinaryOp::BitwiseAnd => arithmetic!(BitwiseAnd),
        // OPTIMIZATION: x | 0 and x >> 0 both convert x to Int32.
        BinaryOp::BitwiseOr | BinaryOp::RightShift if generator.context.constants.is_positive_zero(rhs) => {
            let arith_feedback = generator.next_arith_feedback();
            generator.put_with_destination(op::ToInt32 {
                arith_feedback,
                dst,
                value: lhs,
            });
        }
        BinaryOp::BitwiseOr => arithmetic!(BitwiseOr),
        BinaryOp::BitwiseXor => arithmetic!(BitwiseXor),
        BinaryOp::LeftShift => arithmetic!(LeftShift),
        BinaryOp::RightShift => arithmetic!(RightShift),
        BinaryOp::UnsignedRightShift => arithmetic!(UnsignedRightShift),
        BinaryOp::In => generator.put_with_destination(op::In { dst, lhs, rhs }),
        BinaryOp::InstanceOf => generator.put_with_destination(op::InstanceOf { dst, lhs, rhs }),
    }
    comparison_feedback
}

/// Convert a property name to the primitive that ToPropertyKey turns into a property key without observable effects,
/// in a register of its own unless it is a constant, which is a primitive already.
pub(super) fn emit_to_primitive_property_key(generator: &mut Generator<'_>, property_name: Operand) -> Operand {
    if property_name.is_constant() {
        return property_name;
    }
    // NB: The name can be the operand of a variable or of `this`, which converting it in place would change.
    let property_key = generator.held_register();
    generator.put(op::ToPrimitiveWithStringHint {
        dst: property_key,
        value: property_name,
    });
    property_key
}
