/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which interpreter slow path each generic opcode calls, and how.
//!
//! Generic nodes call the same `asm_slow_path_*` functions the interpreter's
//! handlers call, with the same C calling convention. `RuntimeInfo::slow_paths`
//! holds their addresses, indexed by opcode; `slow_path_symbol()` names the
//! function the runtime must put there for each opcode.

use core::fmt;
use core::fmt::Write;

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

/// The C function the runtime must store in `RuntimeInfo::slow_paths` for
/// `opcode`, or `None` if JIT code never calls one for it.
pub fn slow_path_symbol(opcode: OpCode) -> Option<SlowPathSymbol> {
    let name = opcode.name();
    let base = name
        .strip_suffix("RhsInt32")
        .or_else(|| name.strip_suffix("LhsInt32"))
        .unwrap_or(name);
    // Loop back edges share the slow path of the jump they replace.
    let base = base.strip_suffix("Loop").unwrap_or(base);
    Some(match slow_path_call(opcode)? {
        SlowPathCall::JitCall => return None,
        SlowPathCall::JumpValues | SlowPathCall::BinaryValues => SlowPathSymbol::Values(base),
        SlowPathCall::Record => match opcode {
            OpCode::ThrowIfTDZ => SlowPathSymbol::Named("asm_slow_path_throw_if_tdz"),
            OpCode::DynamicGetCalleeAndThisFromEnvironment => {
                SlowPathSymbol::Named("asm_slow_path_dynamic_get_callee_and_this")
            }
            OpCode::NewRegExp => SlowPathSymbol::Named("asm_slow_path_new_regexp"),
            OpCode::GetById => SlowPathSymbol::Named("asm_slow_path_get_by_id_from_jit"),
            OpCode::GetByValue => SlowPathSymbol::Named("asm_slow_path_get_by_value_from_jit"),
            OpCode::PutByValue => SlowPathSymbol::Named("asm_slow_path_put_by_value_from_jit"),
            _ => SlowPathSymbol::Record(name),
        },
    })
}

/// The name of the C function of a slow path (see `slow_path_symbol()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowPathSymbol {
    /// The slow path that takes the values of the instructions named `base` in its operands.
    Values(&'static str),
    /// The slow path that takes the record of the instruction named so.
    Record(&'static str),
    Named(&'static str),
}

impl fmt::Display for SlowPathSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Values(base) => {
                f.write_str("asm_slow_path_")?;
                write_snake_case(f, base, false)?;
                f.write_str("_values")
            }
            Self::Record(name) => {
                f.write_str("asm_slow_path_")?;
                write_snake_case(f, name, true)
            }
            Self::Named(symbol) => f.write_str(symbol),
        }
    }
}

/// Writes `name`, which is in CamelCase, in snake_case. With `regexp_as_one_word`, "RegExp" followed by another word
/// is one word: "regexp".
fn write_snake_case(f: &mut fmt::Formatter<'_>, name: &str, regexp_as_one_word: bool) -> fmt::Result {
    let mut rest = name;
    while let Some(character) = rest.chars().next() {
        if character.is_ascii_uppercase() && rest.len() != name.len() {
            f.write_char('_')?;
        }
        if let Some(after) = rest.strip_prefix("RegExp")
            && regexp_as_one_word
            && after.starts_with(|next: char| next.is_ascii_uppercase())
        {
            f.write_str("regexp")?;
            rest = after;
            continue;
        }
        f.write_char(character.to_ascii_lowercase())?;
        rest = &rest[character.len_utf8()..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytecode::NUM_OPCODES;

    /// The symbol of the slow path of `opcode`, made from its name with string operations.
    fn symbol_by_strings(opcode: OpCode) -> String {
        let snake_case = |name: &str| {
            let mut result = String::new();
            for (index, character) in name.chars().enumerate() {
                if character.is_ascii_uppercase() && index != 0 {
                    result.push('_');
                }
                result.push(character.to_ascii_lowercase());
            }
            result
        };
        let name = opcode.name();
        let base = name
            .strip_suffix("RhsInt32")
            .or_else(|| name.strip_suffix("LhsInt32"))
            .unwrap_or(name);
        let base = base.strip_suffix("Loop").unwrap_or(base);
        match slow_path_symbol(opcode).unwrap() {
            SlowPathSymbol::Values(_) => format!("asm_slow_path_{}_values", snake_case(base)),
            SlowPathSymbol::Record(_) => format!("asm_slow_path_{}", snake_case(name)).replace("_reg_exp_", "_regexp_"),
            SlowPathSymbol::Named(symbol) => symbol.to_string(),
        }
    }

    #[test]
    fn every_generic_opcode_has_a_slow_path() {
        for value in 0..NUM_OPCODES {
            let opcode = OpCode::from_u8(u8::try_from(value).unwrap()).unwrap();
            let Some(call) = slow_path_call(opcode) else {
                continue;
            };
            let symbol = slow_path_symbol(opcode);
            assert_eq!(symbol.is_none(), call == SlowPathCall::JitCall, "{}", opcode.name());
            if let Some(symbol) = symbol {
                assert_eq!(symbol.to_string(), symbol_by_strings(opcode), "{}", opcode.name());
            }
        }
        assert_eq!(
            slow_path_symbol(OpCode::JumpLessThanEqualsRhsInt32)
                .unwrap()
                .to_string(),
            "asm_slow_path_jump_less_than_equals_values"
        );
        assert_eq!(
            slow_path_symbol(OpCode::JumpLessThanEqualsLoopRhsInt32)
                .unwrap()
                .to_string(),
            "asm_slow_path_jump_less_than_equals_values"
        );
        assert_eq!(
            slow_path_symbol(OpCode::AddLhsInt32).unwrap().to_string(),
            "asm_slow_path_add_values"
        );
        assert_eq!(
            slow_path_symbol(OpCode::GetById).unwrap().to_string(),
            "asm_slow_path_get_by_id_from_jit"
        );
        assert_eq!(
            slow_path_symbol(OpCode::ThrowIfTDZ).unwrap().to_string(),
            "asm_slow_path_throw_if_tdz"
        );
    }
}
