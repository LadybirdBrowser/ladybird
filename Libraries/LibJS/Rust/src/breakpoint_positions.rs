/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The positions in a source that a debugger can stop at: those that the bytecode of the source maps back to.

use crate::ast::ProgramType;
use crate::bytecode::executable_data::ExecutableData;
use crate::compile::FunctionPayload;
use crate::compile::ParsedProgram;
use crate::compile::compile_function;
use crate::compile::compile_parsed_program_off_thread;
use crate::compile::parse;
use crate::compile::stack_limit_of_this_thread;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BreakpointPosition {
    pub line: u32,
    pub column: u32,
}

/// The breakpoint positions of `source`, sorted and without repeats, with lines counted as [`parse()`] counts them
/// from `initial_line_number`. A source with syntax errors has none. Every function gets compiled to find them, on its
/// own, the way that it would on its first call. The positions of what does not fit the stack are left out.
pub fn breakpoint_positions_for_source(
    source: &ak::Utf16String,
    program_type: ProgramType,
    initial_line_number: usize,
) -> Vec<BreakpointPosition> {
    breakpoint_positions_of_program(parse(source, program_type, initial_line_number))
}

/// The breakpoint positions of a program, as [`breakpoint_positions_for_source()`] finds them.
pub(crate) fn breakpoint_positions_of_program(parsed: ParsedProgram) -> Vec<BreakpointPosition> {
    let program_type = parsed.program_type();
    let is_builtin_file = parsed.options.is_builtin_file;
    if parsed.has_errors() {
        return Vec::new();
    }
    let compiled = compile_parsed_program_off_thread(parsed);
    let mut positions = Vec::new();
    match program_type {
        ProgramType::Script => {
            let script = compiled.into_script();
            add_positions_of_executable(&script.executable, is_builtin_file, &mut positions);
            for function in &script.declarations.functions_to_initialize {
                add_positions_of_payload(&function.payload, is_builtin_file, &mut positions);
            }
        }
        ProgramType::Module => {
            let module = compiled.into_module();
            add_positions_of_executable(&module.executable, is_builtin_file, &mut positions);
            for (_, function) in &module.declarations.functions_to_initialize {
                add_positions_of_payload(&function.payload, is_builtin_file, &mut positions);
            }
        }
    }
    positions.sort_unstable();
    positions.dedup();
    positions
}

fn add_positions_of_executable(
    executable: &ExecutableData,
    is_builtin_file: bool,
    positions: &mut Vec<BreakpointPosition>,
) {
    for entry in executable.source_positions() {
        if entry.line != 0 {
            positions.push(BreakpointPosition {
                line: entry.line,
                column: entry.column,
            });
        }
    }
    for function in &executable.shared_function_data {
        add_positions_of_payload(&function.description.payload, is_builtin_file, positions);
    }
}

fn add_positions_of_payload(payload: &FunctionPayload, is_builtin_file: bool, positions: &mut Vec<BreakpointPosition>) {
    if let Ok(compiled) = compile_function(payload, is_builtin_file, stack_limit_of_this_thread()) {
        add_positions_of_executable(&compiled.executable, is_builtin_file, positions);
    }
}
