/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime helpers of operators JIT code applies to two BigInts (see
//! `libjs_jit::snapshot::RuntimeInfo::big_int_operations`). Each takes the VM and the operands, runs no code and does
//! not throw. They return the empty value where they decline, having done nothing observable.

use core::convert::identity;

use libjs_jit::bytecode::OpCode;
use libjs_runtime_macros::{jit_abi, jit_function_address, jit_function_signature};
use num_bigint::Sign;

use super::helper_calls::signature_is;
use crate::interpreter::vm::Vm;
use crate::layout::value::Value;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::value;

/// Applies `operator`, which runs no code for two BigInts and only throws if the right one has the sign `throws_for`.
fn apply<T>(
    vm: &Vm,
    lhs: u64,
    rhs: u64,
    operator: impl FnOnce(&Vm, Value, Value) -> ThrowCompletionOr<T>,
    to_value: impl FnOnce(T) -> Value,
    throws_for: Option<Sign>,
) -> u64 {
    let (lhs, rhs) = (Value::from_bits(lhs), Value::from_bits(rhs));
    if !lhs.is_bigint() || !rhs.is_bigint() || throws_for == Some(rhs.as_bigint().big_integer().sign()) {
        return Value::EMPTY.0;
    }
    to_value(operator(vm, lhs, rhs).must()).0
}

macro_rules! define_operations {
    ($($opcode:ident $(| $jump_opcode:ident)* => $name:ident($($argument:expr),*);)*) => {
        $(
            #[jit_abi]
            extern "C" fn $name(vm: &Vm, lhs: u64, rhs: u64) -> u64 {
                apply(vm, lhs, rhs, $($argument),*)
            }

            const _: () = assert!(
                signature_is(jit_function_signature!($name), &["&Vm", "u64", "u64"], "u64"),
                concat!(stringify!($name), " does not take or return what JIT code passes and expects"),
            );
        )*

        /// The address of the runtime helper of the operator of `opcode`, or 0 if it has none.
        pub fn address(opcode: OpCode) -> u64 {
            match opcode {
                $(OpCode::$opcode $(| OpCode::$jump_opcode)* => jit_function_address!($name),)*
                _ => 0,
            }
        }
    };
}

define_operations! {
    Add => add(value::add, identity, None);
    Sub => sub(value::sub, identity, None);
    Mul => mul(value::mul, identity, None);
    // NB: Dividing by zero throws.
    Div => div(value::div, identity, Some(Sign::NoSign));
    Mod => modulo(value::r#mod, identity, Some(Sign::NoSign));
    BitwiseAnd => bitwise_and(value::bitwise_and, identity, None);
    BitwiseOr => bitwise_or(value::bitwise_or, identity, None);
    BitwiseXor => bitwise_xor(value::bitwise_xor, identity, None);
    // NB: A negative count shifts left, which throws if the result is too large.
    RightShift => right_shift(value::right_shift, identity, Some(Sign::Minus));
    LessThan | JumpLessThan | JumpLessThanLoop => less_than(value::less_than, Value::from_bool, None);
    LessThanEquals | JumpLessThanEquals | JumpLessThanEqualsLoop =>
        less_than_equals(value::less_than_equals, Value::from_bool, None);
    GreaterThan | JumpGreaterThan | JumpGreaterThanLoop => greater_than(value::greater_than, Value::from_bool, None);
    GreaterThanEquals | JumpGreaterThanEquals | JumpGreaterThanEqualsLoop =>
        greater_than_equals(value::greater_than_equals, Value::from_bool, None);
}
