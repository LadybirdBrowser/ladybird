/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bytecode generation from the columns of the syntax tree, straight into bytes.
//!
//! A top level has marks in its rows from its first parse, and a function gets parsed again with them. `sweep` goes
//! through the rows in one loop, leaving what does not come in the order of its rows to `constructs`. Both call the emission core in `stream`, which
//! knows nothing of rows, and writes each instruction into bytes. What names mean comes from `scope`, which goes by a
//! summary of the first parse. Everything with memory of its own is in `context`, and comes back for the next compile
//! on the thread.

mod bindings;
mod builtins;
mod constants;
mod constructs;
mod context;
pub mod emitter;
mod environment;
mod generators;
mod members;
mod names;
mod nodes;
mod operators;
pub mod scope;
mod stream;
mod sweep;

use std::sync::Arc;

use crate::ast::FunctionKind;
use crate::ast::SyntaxTree;
use crate::bytecode::executable_data::ExecutableData;
use crate::bytecode::executable_data::PrecompiledFunction;
use crate::bytecode::instruction::typed as op;
use crate::compile::FunctionPayload;
use crate::parser::TopLevelRows;
use ak::Zone;
pub(super) use constants::ConstantTable;
use context::Generator;
pub use environment::EnclosingEnvironmentScope;
use libjs_parser::base::OutOfStack;
use nodes::NodeId;
pub use stream::lazy_environment::LazyEnvironment;

/// How many arguments a call keeps as separate operands before the rest go into an array.
pub(crate) fn inline_argument_limit(builtin_abstract_operations_enabled: bool) -> usize {
    // NB: Intrinsic calls consume their operands directly rather than an argument array.
    if builtin_abstract_operations_enabled {
        usize::MAX
    } else {
        crate::bytecode::operand::MAX_OPERAND_LIST_LENGTH
    }
}

/// Compiles the function of `payload`, which gets parsed again for that, into a tree in `zone`.
pub fn compile_function(
    zone: &Zone,
    payload: &FunctionPayload,
    builtin_abstract_operations_enabled: bool,
    stack_limit: usize,
) -> Result<PrecompiledFunction, OutOfStack> {
    let (script, row) = (&payload.script, payload.row);
    let (tree, node) = script.reparse_for_sweep(
        zone,
        row,
        stack_limit,
        inline_argument_limit(builtin_abstract_operations_enabled),
    )?;
    let mut generator = Generator::new(&tree, Some(payload.enclosing_code.clone()), stack_limit);
    generator.enclosing_environment_scope = payload.enclosing_environment_scope.clone();
    generator.builtin_abstract_operations_enabled = builtin_abstract_operations_enabled;
    generator.begin_function_scope(row);
    let function = NodeId(node);
    let flags = script.index.flags[row.0 as usize];
    use libjs_parser::columns::function_flag::*;
    generator.instance_elements = payload.instance_elements.as_deref();
    // NB: A derived constructor has no `this` to add them to until super() returns.
    if let Some(instance_elements) = generator.instance_elements
        && flags & DERIVED_CONSTRUCTOR == 0
    {
        generator.current_source_offset = crate::bytecode::source_map::SourceOffset(script.index.start[row.0 as usize]);
        generator.value_of_this();
        let (this_argument, _) = generator.pop_operand();
        generator.initialize_instance_elements(this_argument, instance_elements);
    }
    let swept = if flags & FIELD_INITIALIZER != 0 {
        generator.sweep_field_initializer(function)
    } else if flags & STATIC_BLOCK != 0 {
        generator.sweep_static_block(function)
    } else if flags & DEFAULT_CONSTRUCTOR != 0 {
        generator.current_source_offset = crate::bytecode::source_map::SourceOffset(script.index.start[row.0 as usize]);
        generator.generate_default_constructor(flags & DERIVED_CONSTRUCTOR != 0);
        Ok(())
    } else {
        generator.sweep_parameter_names(function);
        generator
            .sweep_parameters(function)
            .and_then(|()| sweep::sweep_function_body(&mut generator, function))
    };
    swept.map(|()| generator.finish_function())
}

/// What a compile needs to know of a program, which `compile.rs` works out.
pub struct ProgramInput<'a> {
    pub tree: &'a SyntaxTree<'a>,
    /// The rows of the top level of the tree for a sweep, which its parse made.
    pub top_level_rows: TopLevelRows<'a>,
    pub enclosing_environment_scope: Option<Arc<EnclosingEnvironmentScope>>,
    pub stack_limit: usize,
}

/// Compiles the script, module or eval that is the program of the tree in `input`, from the rows that its parse left.
/// The functions that the program calls right away are marked for an eager compile, which is up to the caller, as it
/// is a job of its own for each of them (see `crate::compile::compile_function()`).
pub fn compile_program(input: &ProgramInput<'_>) -> Result<ExecutableData, OutOfStack> {
    let parsed = input.tree;
    let script = &parsed.script;
    let (rows, node) = input.top_level_rows?;
    let tree = script.tree_of_rows(rows, node);
    let kind = if script.program_type == crate::ast::ProgramType::Module {
        scope::ProgramKind::Module
    } else if script.program_context.has_no_globals {
        scope::ProgramKind::WithoutGlobals
    } else {
        scope::ProgramKind::Script
    };
    let mut generator = Generator::new(&tree, None, input.stack_limit);
    generator.strict = parsed.is_strict_mode();
    generator.eager_compile_direct_iifes = true;
    generator.enclosing_environment_scope = input.enclosing_environment_scope.clone();
    // A module with top-level await runs like an async function.
    let is_async_module = parsed.has_top_level_await();
    if is_async_module {
        generator.enclosing_function_kind = FunctionKind::Async;
    }
    generator
        .context
        .annexb_function_names
        .extend_from_slice(parsed.annexb_function_names);
    generator.begin_program_scope(kind, is_async_module);
    sweep::sweep_program(&mut generator, NodeId(node))?;
    Ok(generator.finish_executable())
}

/// The code of a program that nests too deeply to generate code for it with the stack there is. Running it throws, like
/// a function does that is too deep to compile.
pub fn compile_program_too_deep_to_generate(tree: &SyntaxTree<'_>) -> ExecutableData {
    let mut generator = Generator::new(tree, None, 0);
    generator.begin_program_scope(scope::ProgramKind::Script, true);
    let exception = generator.temporary();
    let error_string = generator.intern_string_text(crate::utf16::Utf16View::Utf16(utf16!(
        "Maximum call stack size exceeded"
    )));
    generator.put(op::NewTypeError {
        dst: exception,
        error_string,
    });
    generator.put(op::Throw { src: exception });
    generator.finish_executable()
}
