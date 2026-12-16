/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How generic nodes call the slow paths in `RuntimeInfo::slow_paths`, which take the same arguments from JIT code as
//! from the interpreter.

use crate::builder::handling;
use crate::bytecode::OpCode;

/// The calling convention of an opcode's slow path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowPathCall {
    /// The function declared by `JS_DECLARE_SLOW_PATH_<Op>`, taking the
    /// instruction's operands as described by `slow_path_layout()`.
    Record,
    /// `i64 f(VM*, u32 pc, Value& dst, Value lhs, Value rhs)`.
    BinaryValues,
    /// `i64 f(VM*, u32 pc, Value lhs, Value rhs, u32 true_target, u32 false_target)`,
    /// returning the target to continue at.
    JumpValues,
    /// `i64 libjs_jit_call(VM*, ExecutionContext*, u32 pc)`.
    JitCall,
}

/// The calling convention of `opcode`'s slow path, or `None` if the opcode is
/// not generic.
pub fn slow_path_call(opcode: OpCode) -> Option<SlowPathCall> {
    let info = handling(opcode).generic()?;
    if info.is_js_call {
        return Some(SlowPathCall::JitCall);
    }
    if opcode.has_jump_operands() {
        return Some(SlowPathCall::JumpValues);
    }
    if opcode.has_binary_operands() {
        return Some(SlowPathCall::BinaryValues);
    }
    Some(SlowPathCall::Record)
}
