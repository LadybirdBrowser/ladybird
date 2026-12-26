/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Flap compiler library.
//!
//! Flap compiles typed interpreter handler definitions through semantic
//! analysis, SSA construction and optimization, machine lowering, register
//! allocation, and target-specific assembly emission. The compiler operates
//! entirely on in-memory inputs and outputs; the `flapc` binary is only a file
//! system and command-line adapter.
//!
//! # Security and resource contract
//!
//! Flap is an internal compiler for trusted, generated build inputs. Its parser
//! and optimization pipeline do not impose general-purpose nesting, value,
//! block, or diagnostic budgets, and its internal string tables use a
//! deterministic non-cryptographic hasher. Do not expose this API directly to
//! attacker-controlled source. A service accepting untrusted Flap programs
//! must enforce input and resource limits before compilation and replace or
//! isolate the deterministic source-key tables.

pub(crate) mod bytecode;
pub(crate) mod frontend;
pub(crate) mod hash;
pub(crate) mod hir;
pub(crate) mod identity;
pub(crate) mod intrinsic;
pub(crate) mod low_ir;
pub mod metadata;
pub(crate) mod profile;
pub mod runtime_interface;
pub mod rust_bytecode;
pub(crate) mod ssa;
pub(crate) mod target;
pub(crate) mod types;

use crate::hash::HashMap;
use bytecode::HandlerLayout as BytecodeHandlerLayout;
use frontend::diagnostic::Diagnostic;
use frontend::layout::{LayoutConstants, LayoutDatabase, LayoutError};
use identity::HandlerId;
use std::error::Error;
use std::fmt;
use std::time::{Duration, Instant};
use target::emitter::DISPATCH_TABLE_SIZE;

use types::BlockTemperature;

pub use frontend::diagnostic::{SourceLocation, SourceSpan};
pub use low_ir::Program as LowProgram;
pub use profile::Profile;
pub use ssa::report::{
    FixedPointOptimizationReport, FunctionOptimizationReport, OptimizationRecord, OptimizationRemark,
    OptimizationRemarkKind, OptimizationReport, PassRunReport,
};
pub use target::ir::{AllocatedProgram, MachineProgram, Program as TargetProgram};

/// A machine architecture supported by Flap's textual assembly backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Architecture {
    X86_64,
    Aarch64,
}

/// The object-file conventions expected by the generated assembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFormat {
    MachO,
    Elf,
    Coff,
}

/// The target selected for a compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub architecture: Architecture,
    pub object_format: ObjectFormat,
}

/// Options which affect machine lowering or assembly emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileOptions {
    pub target: Target,
    pub has_jscvt: bool,
    /// Whether the x86-64 target has LZCNT. Without it, `lzcnt` runs as `bsr`, which counts from the other end.
    pub has_lzcnt: bool,
    /// Whether the x86-64 target has BMI1, and with it TZCNT. Without it, `tzcnt` runs as `bsf`, which leaves the
    /// destination undefined for zero.
    pub has_bmi1: bool,
    /// Whether the AArch64 target has LSE. Without it, atomic read-modify-writes are loops of exclusive loads and
    /// stores.
    pub has_lse: bool,
    pub enable_assertions: bool,
    /// Compile the profiling variant of the interpreter: inline functions
    /// annotated with `@profiling` keep their bodies, and the entry points get
    /// a `_profiling` suffix so both variants can be linked together. The
    /// plain variant compiles those functions to nothing.
    pub profiling: bool,
    /// The virtual machine the interpreter is compiled for.
    pub profile: Profile,
}

/// Controls optional diagnostics collected while optimizing a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OptimizationReportOptions {
    pub include_remarks: bool,
    pub dump_changed_ir: bool,
}

/// One named in-memory compiler input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceInput<'a> {
    pub name: &'a str,
    pub contents: &'a str,
}

/// In-memory source inputs for one Flap compilation.
pub struct CompilationUnit<'a> {
    pub source: SourceInput<'a>,
    pub constants: Option<SourceInput<'a>>,
}

/// A parsed interpreter that can be compiled with and without profiling.
pub struct ParsedCompilationUnit<'a> {
    filename: &'a str,
    ast: frontend::ast::Program,
    layouts: Option<LayoutDatabase>,
    pub instructions: rust_bytecode::InstructionSet,
}

impl<'a> CompilationUnit<'a> {
    pub fn parse(self) -> Result<ParsedCompilationUnit<'a>, CompileError> {
        let layouts = self
            .constants
            .map(|source| {
                LayoutDatabase::parse(source.contents).map_err(|error| CompileError::from_layout_error(source, error))
            })
            .transpose()?;
        let filename = self.source.name;
        let mut program = frontend::parser::parse_program(filename, self.source.contents)
            .map_err(|error| CompileError::from_diagnostic(CompileStage::Parse, error))?;
        program
            .expand_specializations()
            .map_err(|message| CompileError::new(CompileStage::Semantic, None, message))?;
        let frontend::parser::ParsedProgram {
            ast,
            ops,
            specializations,
        } = program;
        let instructions = rust_bytecode::InstructionSet { ops, specializations };
        Ok(ParsedCompilationUnit {
            filename,
            ast,
            layouts,
            instructions,
        })
    }
}

/// Timing and IR size measurements collected by an instrumented compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompilationMetrics {
    pub prepare: Duration,
    pub lower: Duration,
    pub select: Duration,
    pub allocate: Duration,
    pub finalize: Duration,
    pub emit: Duration,
    pub handlers: usize,
    pub ssa_blocks: usize,
    pub ssa_instructions: usize,
    pub ssa_values: usize,
    pub low_ir_instructions: usize,
    pub target_instructions: usize,
    pub virtual_registers: usize,
    pub machine_instructions: usize,
}

impl CompilationMetrics {
    pub fn elapsed(&self) -> Duration {
        self.prepare + self.lower + self.select + self.allocate + self.finalize + self.emit
    }
}

#[derive(Clone)]
struct HandlerTemplate {
    id: HandlerId,
    function: ssa::Function,
    temperature: BlockTemperature,
}

impl HandlerTemplate {
    fn name(&self) -> &str {
        &self.function.name
    }
}

/// Target-independent compiler state which can be reused across compilations.
pub struct PreparedProgram {
    constants: LayoutConstants,
    bytecode: BytecodeMetadata,
    handlers: Vec<HandlerTemplate>,
}

/// Instruction metadata derived from the handlers in a program.
struct BytecodeMetadata {
    handler_layouts: Vec<BytecodeHandlerLayout>,
    dispatch_handlers: Vec<Option<HandlerId>>,
    dispatch: identity::DispatchLayout,
}

/// Textual assembly produced by a Flap backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assembly {
    text: String,
}

impl Assembly {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// A diagnostic produced by one of the compiler stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileStage {
    Layout,
    Parse,
    Semantic,
    Ssa,
    LowIr,
    Selection,
    Allocation,
    Verification,
    Finalization,
    Emission,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub stage: CompileStage,
    pub handler: Option<String>,
    pub span: Option<SourceSpan>,
    pub message: String,
}

impl CompileError {
    pub(crate) fn new(stage: CompileStage, handler: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            stage,
            handler: handler.map(str::to_string),
            span: None,
            message: message.into(),
        }
    }

    fn from_diagnostic(stage: CompileStage, diagnostic: Diagnostic) -> Self {
        Self {
            stage,
            handler: None,
            span: Some(diagnostic.span),
            message: diagnostic.to_string(),
        }
    }

    fn from_layout_error(source: SourceInput<'_>, error: LayoutError) -> Self {
        let location = (error.line != 0).then(|| {
            let offset = source
                .contents
                .split_inclusive('\n')
                .take(error.line.saturating_sub(1))
                .map(str::len)
                .sum::<usize>();
            let line = source.contents[offset..].lines().next().unwrap_or_default();
            let indentation = line.len() - line.trim_start().len();
            SourceLocation {
                offset: offset + indentation,
                line: error.line,
                column: indentation + 1,
            }
        });
        let message = if let Some(location) = location {
            format!(
                "{}:{}:{}: error: {}",
                source.name, location.line, location.column, error.message
            )
        } else {
            format!("{}: error: {}", source.name, error.message)
        };
        Self {
            stage: CompileStage::Layout,
            handler: None,
            span: location.map(|location| SourceSpan {
                start: location,
                end: location,
            }),
            message,
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}", self.stage)?;
        if let Some(handler) = &self.handler {
            write!(formatter, " error in handler '{handler}'")?;
        } else {
            formatter.write_str(" error")?;
        }
        write!(formatter, ": {}", self.message)
    }
}

impl Error for CompileError {}

/// A reusable Flap compiler configured for one target.
pub struct Compiler {
    options: CompileOptions,
}

impl Compiler {
    pub fn new(options: CompileOptions) -> Self {
        Self { options }
    }

    pub fn compile(&self, unit: CompilationUnit<'_>) -> Result<Assembly, CompileError> {
        let prepared = self.prepare(unit)?;
        self.compile_prepared(&prepared)
    }

    /// Compile while collecting stage timings and IR size measurements.
    ///
    /// The regular compilation entry points do not collect these metrics and
    /// therefore do not pay for timers or IR traversal.
    pub fn compile_with_metrics(
        &self,
        unit: CompilationUnit<'_>,
    ) -> Result<(Assembly, CompilationMetrics), CompileError> {
        let started_at = Instant::now();
        let prepared = self.prepare(unit)?;
        let prepare = started_at.elapsed();
        let handlers = prepared.handlers.len();
        let ssa_blocks = prepared
            .handlers
            .iter()
            .map(|handler| handler.function.blocks.len())
            .sum();
        let ssa_instructions = prepared
            .handlers
            .iter()
            .map(|handler| handler.function.instructions.len())
            .sum();
        let ssa_values = prepared
            .handlers
            .iter()
            .map(|handler| handler.function.values.len())
            .sum();

        let started_at = Instant::now();
        let program = self.lower(&prepared)?;
        let lower = started_at.elapsed();
        let low_ir_instructions = program.handlers.iter().map(|handler| handler.instructions.len()).sum();

        let started_at = Instant::now();
        let selected = self.select(program)?;
        let select = started_at.elapsed();
        let target_instructions = selected
            .functions
            .iter()
            .map(|function| function.instructions.len())
            .sum();
        let virtual_registers = selected
            .functions
            .iter()
            .map(|function| function.virtual_registers.len())
            .sum();

        let started_at = Instant::now();
        let allocated = self.allocate(selected)?;
        let allocate = started_at.elapsed();

        let started_at = Instant::now();
        let machine = self.finalize(allocated)?;
        let finalize = started_at.elapsed();
        let machine_instructions = machine
            .functions
            .iter()
            .map(|function| {
                function.hot_instructions.len() + function.cold_instructions.len() + function.assertion_traps.len()
            })
            .sum();

        let started_at = Instant::now();
        let assembly = self.emit_program(&machine)?;
        let emit = started_at.elapsed();

        Ok((
            assembly,
            CompilationMetrics {
                prepare,
                lower,
                select,
                allocate,
                finalize,
                emit,
                handlers,
                ssa_blocks,
                ssa_instructions,
                ssa_values,
                low_ir_instructions,
                target_instructions,
                virtual_registers,
                machine_instructions,
            },
        ))
    }

    /// Parse, type-check, inline, and optimize all reusable handler templates.
    pub fn prepare(&self, unit: CompilationUnit<'_>) -> Result<PreparedProgram, CompileError> {
        self.prepare_parsed(&unit.parse()?)
    }

    /// Prepare a variant of an already parsed interpreter.
    pub fn prepare_parsed(&self, unit: &ParsedCompilationUnit<'_>) -> Result<PreparedProgram, CompileError> {
        self.prepare_internal(unit, None).map(|(prepared, _)| prepared)
    }

    /// Prepare handler templates and retain a structured report of the SSA optimization pipeline.
    pub fn prepare_with_optimization_report(
        &self,
        unit: CompilationUnit<'_>,
        options: OptimizationReportOptions,
    ) -> Result<(PreparedProgram, OptimizationReport), CompileError> {
        let (prepared, report) = self.prepare_internal(&unit.parse()?, Some(options))?;
        Ok((prepared, report.expect("optimization reporting was requested")))
    }

    fn prepare_internal(
        &self,
        unit: &ParsedCompilationUnit<'_>,
        report_options: Option<OptimizationReportOptions>,
    ) -> Result<(PreparedProgram, Option<OptimizationReport>), CompileError> {
        let ops = &unit.instructions.ops;
        let encoding = self.options.profile.instruction_encoding();
        if self.options.profile == Profile::WebAssembly
            && self.options.target.architecture == Architecture::Aarch64
            && self.options.target.object_format == ObjectFormat::Coff
        {
            return Err(CompileError::new(
                CompileStage::Parse,
                None,
                "the WebAssembly profile is not implemented for AArch64 Windows",
            ));
        }
        // The interpreter dispatches on a single opcode byte, so a table beyond
        // 256 entries would have unreachable handlers.
        if encoding == profile::InstructionEncoding::FixedLayout && ops.len() > DISPATCH_TABLE_SIZE {
            return Err(CompileError::new(
                CompileStage::Parse,
                None,
                format!(
                    "generated program contains {} operations, which exceeds the \
                     {DISPATCH_TABLE_SIZE}-entry dispatch table",
                    ops.len()
                ),
            ));
        }

        let fields = unit.layouts.as_ref().map(LayoutDatabase::fields).unwrap_or_default();
        let typed_program = hir::check_program(unit.filename, &unit.ast, fields, self.options.profiling)
            .map_err(|diagnostic| CompileError::from_diagnostic(CompileStage::Semantic, diagnostic))?;
        let constants = unit
            .layouts
            .as_ref()
            .map(LayoutDatabase::constants)
            .cloned()
            .unwrap_or_default();

        let ssa_inline_functions = typed_program
            .inline_functions
            .iter()
            .enumerate()
            .map(|(index, typed_inline_function)| {
                assert_eq!(typed_inline_function.id.index(), index);
                ssa::lowering::lower_inline_function(typed_inline_function)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut handlers = typed_program
            .handlers
            .iter()
            .enumerate()
            .map(|(index, typed_handler)| {
                let mut function = ssa::lowering::lower_handler(typed_handler)?;
                function.exact_u32_arithmetic = self.options.profile == Profile::WebAssembly;
                function.compares_shifted_tags = self.options.target.architecture == Architecture::Aarch64;
                ssa::inline::inline_calls(&mut function, &ssa_inline_functions)?;
                ssa::optimize::resolve_constants(&mut function, &constants);
                Ok(HandlerTemplate {
                    id: HandlerId::new(index),
                    function,
                    temperature: typed_handler.temperature,
                })
            })
            .collect::<Result<Vec<_>, CompileError>>()?;

        let report = if let Some(options) = report_options {
            let reports = handlers
                .iter_mut()
                .map(|handler| {
                    ssa::optimize::optimize_function_with_report(
                        &mut handler.function,
                        ssa::pass::PassManagerOptions {
                            collect_remarks: options.include_remarks,
                            dump_changed_ir: options.dump_changed_ir,
                        },
                    )
                })
                .collect();
            Some(OptimizationReport::new("aot-prepare", reports))
        } else {
            for handler in &mut handlers {
                ssa::optimize::optimize_function(&mut handler.function);
            }
            None
        };

        for handler in &mut handlers {
            ssa::optimize::resolve_layout_constants(&mut handler.function, &constants)?;
            check_profile_registers(&handler.function, self.options.profile)?;
        }

        let handler_ids = handlers
            .iter()
            .map(|handler| (handler.name(), handler.id))
            .collect::<HashMap<_, _>>();
        let (dispatch_handlers, dispatch) = match encoding {
            profile::InstructionEncoding::FixedLayout => (
                ops.iter()
                    .map(|op| handler_ids.get(op.name.as_str()).copied())
                    .collect(),
                identity::DispatchLayout::default(),
            ),
            profile::InstructionEncoding::RawBytes => raw_bytes_dispatch(ops, &handler_ids)?,
        };
        let ops_by_name = ops.iter().map(|op| (op.name.as_str(), op)).collect::<HashMap<_, _>>();
        let handler_layouts = handlers
            .iter()
            .map(|handler| {
                let op = ops_by_name.get(handler.name()).copied();
                let mut layout = BytecodeHandlerLayout::new(
                    handler.name(),
                    &handler.function.parameter_names,
                    &handler.function.parameter_types,
                    op,
                )
                .map_err(|message| CompileError::new(CompileStage::Semantic, Some(handler.name()), message))?;
                if encoding == profile::InstructionEncoding::RawBytes {
                    if !handler.function.parameter_names.is_empty() {
                        return Err(CompileError::new(
                            CompileStage::Semantic,
                            Some(handler.name()),
                            "a raw-bytes handler decodes its own immediates and cannot declare parameters",
                        ));
                    }
                    // `dispatch_next` steps over a primary opcode byte. Prefixed handlers
                    // decode the length of their sub-opcode themselves.
                    layout.size = match op.and_then(|op| op.opcode) {
                        Some(metadata::RawOpcode::Primary(_)) => Some(1),
                        _ => None,
                    };
                    layout.slow_path = None;
                }
                Ok(layout)
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok((
            PreparedProgram {
                constants,
                bytecode: BytecodeMetadata {
                    handler_layouts,
                    dispatch_handlers,
                    dispatch,
                },
                handlers,
            },
            report,
        ))
    }

    /// Lower every prepared handler template to target-independent LowIR.
    pub fn lower(&self, prepared: &PreparedProgram) -> Result<LowProgram, CompileError> {
        let mut program = LowProgram::new();
        program.runtime = low_ir::RuntimeConstants::from_layout(&prepared.constants);
        for (handler, layout) in prepared.handlers.iter().zip(&prepared.bytecode.handler_layouts) {
            if let Some(layout) = &layout.slow_path {
                program
                    .runtime
                    .slow_paths
                    .insert(handler.name().to_string(), layout.clone());
            }
        }
        program.dispatch_handlers = prepared.bytecode.dispatch_handlers.clone();
        program.dispatch = prepared.bytecode.dispatch.clone();

        for template in &prepared.handlers {
            if self.options.profile == Profile::WebAssembly && uses_cage_offset_mask(&template.function) {
                return Err(CompileError::new(
                    CompileStage::Semantic,
                    Some(template.name()),
                    "and_cage_offset_mask is not available in the WebAssembly profile",
                ));
            }
            let mut handler = low_ir::lowering::lower_handler_with_constants(
                &template.function,
                template.temperature == BlockTemperature::Cold,
                &prepared.constants,
                template.id,
            )?;
            low_ir::lowering::materialize_bytecode_layout(
                &mut handler,
                &prepared.bytecode.handler_layouts[template.id.index()],
            )?;
            program.handlers.push(handler);
        }

        Ok(program)
    }

    /// Select legal target instructions for a lowered program.
    pub fn select(&self, program: LowProgram) -> Result<TargetProgram, CompileError> {
        target::selection::select_program(program, self.architecture())
    }

    /// Assign physical registers to a selected target program.
    pub fn allocate(&self, program: TargetProgram) -> Result<AllocatedProgram, CompileError> {
        if program.architecture != self.architecture() {
            return Err(CompileError::new(
                CompileStage::Allocation,
                None,
                "selected program architecture does not match compiler target",
            ));
        }
        target::allocator::allocate_program(program)
    }

    /// Finalize allocated CFGs into ordered physical machine instructions.
    pub fn finalize(&self, allocated: AllocatedProgram) -> Result<MachineProgram, CompileError> {
        if allocated.architecture != self.architecture() {
            return Err(CompileError::new(
                CompileStage::Finalization,
                None,
                "allocated program architecture does not match compiler target",
            ));
        }
        target::finalize::finalize_program(allocated, &self.options)
    }

    /// Print textual assembly from a finalized machine program.
    pub fn emit_program(&self, machine: &MachineProgram) -> Result<Assembly, CompileError> {
        if machine.target != self.options.target {
            return Err(CompileError::new(
                CompileStage::Emission,
                None,
                "machine program target does not match compiler target",
            ));
        }
        if let Some(name) = machine.missing_required_runtime_constant() {
            return Err(CompileError::new(
                CompileStage::Emission,
                None,
                format!("required runtime constant '{name}' is missing"),
            ));
        }
        let text = match self.options.target.architecture {
            Architecture::X86_64 => target::x86_64::generate(machine, &self.options),
            Architecture::Aarch64 => target::aarch64::generate(machine, &self.options),
        };
        Ok(Assembly { text })
    }

    /// Compile a previously prepared set of handler templates.
    pub fn compile_prepared(&self, prepared: &PreparedProgram) -> Result<Assembly, CompileError> {
        let program = self.lower(prepared)?;
        let selected = self.select(program)?;
        let allocated = self.allocate(selected)?;
        let machine = self.finalize(allocated)?;
        self.emit_program(&machine)
    }

    /// List the runtime functions the assembly compiled from `prepared` calls,
    /// ordered by symbol and classified for this compiler's target. Fails if
    /// one symbol is called in two ways that need different definitions.
    pub fn runtime_functions(
        &self,
        prepared: &PreparedProgram,
    ) -> Result<Vec<runtime_interface::RuntimeFunction>, CompileError> {
        runtime_interface::runtime_functions(prepared, self.options.target)
    }

    fn architecture(&self) -> Architecture {
        self.options.target.architecture
    }
}

/// The number of entries of each secondary dispatch table. Sub-opcodes are
/// LEB128 values, so handlers bounds check them before dispatching.
pub(crate) const SECONDARY_DISPATCH_TABLE_SIZE: usize = 512;

/// Build the dispatch tables of a raw-bytes program from the `@opcode`
/// annotations of its handlers.
fn raw_bytes_dispatch(
    ops: &[metadata::InstructionDefinition],
    handler_ids: &HashMap<&str, HandlerId>,
) -> Result<(Vec<Option<HandlerId>>, identity::DispatchLayout), CompileError> {
    let mut primary = vec![None; DISPATCH_TABLE_SIZE];
    let mut dispatch = identity::DispatchLayout::default();
    let semantic_error = |op: &metadata::InstructionDefinition, message: String| {
        CompileError::new(CompileStage::Semantic, Some(&op.name), message)
    };
    for op in ops {
        let Some(&id) = handler_ids.get(op.name.as_str()) else {
            continue;
        };
        if op.is_fallback {
            if op.opcode.is_some() {
                return Err(semantic_error(
                    op,
                    "a @fallback handler cannot have an opcode".to_string(),
                ));
            }
            if dispatch.fallback.replace(id).is_some() {
                return Err(semantic_error(
                    op,
                    "a program can only have one @fallback handler".to_string(),
                ));
            }
            continue;
        }
        let slot = match op.opcode {
            None => {
                return Err(semantic_error(
                    op,
                    "a raw-bytes handler needs an @opcode or @fallback annotation".to_string(),
                ));
            }
            Some(metadata::RawOpcode::Primary(opcode)) => &mut primary[usize::from(opcode)],
            Some(metadata::RawOpcode::Prefixed { prefix, sub_opcode }) => {
                if !(0xfb..=0xff).contains(&prefix) {
                    return Err(semantic_error(
                        op,
                        format!("secondary dispatch tables exist for the prefixes 0xfb to 0xff, not {prefix:#x}"),
                    ));
                }
                if sub_opcode as usize >= SECONDARY_DISPATCH_TABLE_SIZE {
                    return Err(semantic_error(
                        op,
                        format!("sub-opcode {sub_opcode:#x} exceeds the {SECONDARY_DISPATCH_TABLE_SIZE}-entry table"),
                    ));
                }
                let index = match dispatch.secondary.iter().position(|table| table.prefix == prefix) {
                    Some(index) => index,
                    None => {
                        dispatch.secondary.push(identity::SecondaryDispatchTable {
                            prefix,
                            handlers: vec![None; SECONDARY_DISPATCH_TABLE_SIZE],
                        });
                        dispatch.secondary.len() - 1
                    }
                };
                &mut dispatch.secondary[index].handlers[sub_opcode as usize]
            }
        };
        if slot.replace(id).is_some() {
            return Err(semantic_error(
                op,
                "another handler already has this opcode".to_string(),
            ));
        }
    }
    dispatch.secondary.sort_by_key(|table| table.prefix);
    Ok((primary, dispatch))
}

/// Reject handlers that name interpreter registers their profile does not pin.
fn check_profile_registers(function: &ssa::Function, profile: Profile) -> Result<(), CompileError> {
    use types::{InterpreterRegister, RegisterReference};
    let check = |register: InterpreterRegister| {
        if profile.has_register(register) {
            return Ok(());
        }
        Err(CompileError::new(
            CompileStage::Semantic,
            Some(&function.name),
            format!(
                "the {profile:?} profile has no interpreter register '{}'",
                register.as_str()
            ),
        ))
    };
    for value in &function.values {
        if let ssa::ValueDefinition::Constant(ssa::Constant::MachineRegister(RegisterReference::Interpreter(
            register,
        ))) = &value.definition
        {
            check(*register)?;
        }
    }
    for instruction in &function.instructions {
        if let ssa::Operation::MachineAssign { destination, .. } = &instruction.operation {
            check(*destination)?;
        }
    }
    Ok(())
}

fn uses_cage_offset_mask(function: &ssa::Function) -> bool {
    function.instructions.iter().any(|instruction| {
        instruction.operation
            == ssa::Operation::Intrinsic(intrinsic::Intrinsic::LowLevel(
                intrinsic::LowLevelOperation::AndCageOffsetMask,
            ))
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED_LAYOUT: &str = r#"
const EXECUTION_CONTEXT_EXECUTABLE = 80
const EXECUTION_CONTEXT_PROGRAM_COUNTER = 56
const SIZEOF_EXECUTION_CONTEXT = 120
const VM_RUNNING_EXECUTION_CONTEXT = 15288
const VM_BREAKPOINT_CONTROLLER = 16664
const SLOW_PATH_CONTINUATION_BIT = 32
const EXECUTABLE_BYTECODE_DATA = 104
const EXECUTABLE_DISPATCH_TABLE_INDEX = 112
const VM_DISPATCH_TABLES = 16672
const DISPATCH_TABLE_INDEX_MASK = 7
const INT32_TAG = 0x7FFA
const OBJECT_TAG = 0xFFF9
const BOOLEAN_TAG = 0x7FF9
const INT32_TAG_SHIFTED = 0x7FFA000000000000
const NAN_BASE_TAG = 0x7FF8
const CANON_NAN_BITS = 0x7FF8000000000000
const VM_HEAP_REGION_BASE = 16664
const HEAP_REGION_OFFSET_MASK = 0x7FFFFFFFF
"#;

    fn compiler(architecture: Architecture) -> Compiler {
        Compiler::new(CompileOptions {
            target: Target {
                architecture,
                object_format: ObjectFormat::Elf,
            },
            has_jscvt: false,
            has_lzcnt: false,
            has_bmi1: false,
            has_lse: false,
            enable_assertions: false,
            profiling: false,
            profile: Profile::JavaScript,
        })
    }

    const NOP_SOURCE: &str = r#"
handler Nop() { dispatch_next; }
"#;

    fn unit(source: &'static str) -> CompilationUnit<'static> {
        CompilationUnit {
            source: SourceInput {
                name: "test.flap",
                contents: source,
            },
            constants: Some(SourceInput {
                name: "layout.conf",
                contents: REQUIRED_LAYOUT,
            }),
        }
    }

    #[test]
    fn compiles_checked_int64_conversion_and_remainder_for_each_target() {
        let source = r#"
handler Mod(dst: out Operand, lhs: in Operand, rhs: in Operand) {
    let failure = || @cold { dispatch_next; };
    guard let Value<f64>(lhs_number) = load(lhs) else failure;
    guard let Value<f64>(rhs_number) = load(rhs) else failure;
    guard let lhs_integer = double_to_int64(lhs_number) else failure;
    guard let rhs_integer = double_to_int64(rhs_number) else failure;
    guard rhs_integer != 0 else failure;
    let zero: i64 = 0;
    let negative_one = zero - 1;
    guard rhs_integer != negative_one else failure;
    let remainder = mod_i64(lhs_integer, rhs_integer);
    store(dst, box_f64(i64_to_f64(remainder)));
    dispatch_next;
}
handler Widen(dst: out Operand, src: in Operand) {
    let failure = || @cold { dispatch_next; };
    guard let Value<f64>(number) = load(src) else failure;
    guard let integer = double_to_int64(number) else failure;
    store(dst, box_f64(i64_to_f64(i64(i32(integer)))));
    dispatch_next;
}

"#;
        for architecture in [Architecture::X86_64, Architecture::Aarch64] {
            let assembly = compiler(architecture).compile(unit(source)).unwrap();
            let assembly = assembly.as_str();
            match architecture {
                Architecture::X86_64 => {
                    assert!(assembly.contains("cvttsd2si r"));
                    assert!(assembly.contains("cvtsi2sd xmm"));
                    assert!(assembly.contains("ucomisd"));
                    assert!(assembly.contains("jp "));
                    assert!(assembly.contains("movsxd"));
                    assert!(assembly.contains("cqo"));
                    assert!(assembly.contains("idiv r"));
                }
                Architecture::Aarch64 => {
                    assert!(assembly.contains("fcvtzs x"));
                    assert!(assembly.contains("scvtf d"));
                    assert!(assembly.contains("cmn x"));
                    assert!(assembly.contains("b.vs "));
                    assert!(assembly.contains("fcmp d"));
                    assert!(assembly.contains("sxtw x"));
                    assert!(assembly.contains("sdiv x"));
                    assert!(assembly.contains("msub x"));
                }
            }
        }
    }

    #[test]
    fn decodes_compressed_cell_pointer_fields_with_the_heap_region_base() {
        const LAYOUT: &str = r#"
const ENVIRONMENT_OUTER = 16
field Environment.outer Environment ENVIRONMENT_OUTER nullable compressed
const ECMASCRIPT_FUNCTION_OBJECT_SHARED_DATA = 76
field ECMAScriptFunctionObject.shared_data SharedFunctionInstanceData ECMASCRIPT_FUNCTION_OBJECT_SHARED_DATA nonnull compressed
const EXECUTION_CONTEXT_LEXICAL_ENVIRONMENT = 24
field ExecutionContext.lexical_environment Environment EXECUTION_CONTEXT_LEXICAL_ENVIRONMENT nullable cell
const EXECUTION_CONTEXT_VARIABLE_ENVIRONMENT = 32
field ExecutionContext.variable_environment Environment EXECUTION_CONTEXT_VARIABLE_ENVIRONMENT nullable cell
"#;
        let source = r#"
handler Outer() {
    let environment = exec_ctx.lexical_environment;
    let outer = environment.outer;
    exec_ctx.lexical_environment = outer;
    let function: ECMAScriptFunctionObject = alias(environment);
    let shared_data = function.shared_data;
    let shared_data_environment: Environment = alias(shared_data);
    exec_ctx.variable_environment = shared_data_environment;
    dispatch_next;
}
"#;
        let layout = format!("{REQUIRED_LAYOUT}{LAYOUT}");
        for architecture in [Architecture::X86_64, Architecture::Aarch64] {
            let assembly = compiler(architecture)
                .compile(CompilationUnit {
                    source: SourceInput {
                        name: "test.flap",
                        contents: source,
                    },
                    constants: Some(SourceInput {
                        name: "layout.conf",
                        contents: &layout,
                    }),
                })
                .unwrap();
            let assembly = assembly.as_str();
            match architecture {
                Architecture::X86_64 => {
                    assert!(assembly.contains("+ 16]"), "{assembly}");
                    assert!(assembly.contains("lea r11, [r15 + "), "{assembly}");
                    assert!(assembly.contains("cmovnz r"), "{assembly}");
                    assert!(assembly.contains("+ 76]"), "{assembly}");
                }
                Architecture::Aarch64 => {
                    assert!(assembly.contains("add x9, x24, w"), "{assembly}");
                    assert!(assembly.contains("uxtw #3"), "{assembly}");
                    assert!(assembly.contains(", x9, xzr, ne"), "{assembly}");
                }
            }
        }
    }

    #[test]
    fn loads_sequence_elements_into_machine_registers() {
        let source = r#"
handler Switch(index: u8) {
    let vm = load_vm();
    dispatch = vm.dispatch_tables[u32(load(index)) & DISPATCH_TABLE_INDEX_MASK];
    dispatch_next;
}
"#;
        for (architecture, load) in [
            (Architecture::X86_64, "mov r12, QWORD PTR ["),
            (Architecture::Aarch64, "ldr x19, ["),
        ] {
            let assembly = compiler(architecture)
                .compile(CompilationUnit {
                    source: SourceInput {
                        name: "test.flap",
                        contents: source,
                    },
                    constants: Some(SourceInput {
                        name: "layout.conf",
                        contents: include_str!("../tests/interpreter-layout.conf"),
                    }),
                })
                .unwrap();
            let assembly = assembly.as_str();
            let handler = &assembly[assembly.find("asm_handler_Switch:").unwrap()..];
            assert!(handler.contains(load), "{handler}");
        }
    }

    #[test]
    fn compiles_from_in_memory_sources_for_each_target() {
        for architecture in [Architecture::X86_64, Architecture::Aarch64] {
            let assembly = compiler(architecture)
                .compile(unit(NOP_SOURCE))
                .expect("in-memory compilation should succeed");

            assert!(assembly.as_str().contains("js_interpreter"));
            assert!(assembly.as_str().contains("handler_Nop"));
        }
    }

    #[test]
    fn compiles_declarative_specializations() {
        let source = r#"
handler Copy(dst: out Operand, src: in Operand) {
    store(dst, load(src));
    dispatch_next;
}
specialize Copy(src: Int32);
"#;

        for architecture in [Architecture::X86_64, Architecture::Aarch64] {
            let compiler = compiler(architecture);
            let prepared = compiler
                .prepare(CompilationUnit {
                    source: SourceInput {
                        name: "test.flap",
                        contents: source,
                    },
                    constants: Some(SourceInput {
                        name: "layout.conf",
                        contents: REQUIRED_LAYOUT,
                    }),
                })
                .expect("declarative specializations should prepare");
            assert!(prepared.handlers.iter().any(|handler| handler.name() == "CopySrcInt32"));

            compiler
                .lower(&prepared)
                .and_then(|program| compiler.select(program))
                .and_then(|program| compiler.allocate(program))
                .and_then(|program| compiler.finalize(program))
                .and_then(|program| compiler.emit_program(&program))
                .expect("declarative specializations should compile");
        }
    }

    #[test]
    fn reports_compilation_metrics() {
        let compiler = compiler(Architecture::X86_64);
        let (assembly, metrics) = compiler
            .compile_with_metrics(unit(NOP_SOURCE))
            .expect("instrumented compilation should succeed");

        assert!(assembly.as_str().contains("handler_Nop"));
        assert_eq!(metrics.handlers, 1);
        assert!(metrics.ssa_blocks != 0);
        assert!(metrics.ssa_instructions != 0);
        assert!(metrics.low_ir_instructions != 0);
        assert!(metrics.target_instructions != 0);
        assert!(metrics.machine_instructions != 0);
        assert_eq!(
            metrics.elapsed(),
            metrics.prepare + metrics.lower + metrics.select + metrics.allocate + metrics.finalize + metrics.emit
        );
    }

    #[test]
    fn exposes_reusable_compiler_stages() {
        let compiler = compiler(Architecture::X86_64);

        let prepared = compiler.prepare(unit(NOP_SOURCE)).expect("preparation should succeed");
        let program = compiler.lower(&prepared).expect("machine lowering should succeed");
        let selected = compiler.select(program).expect("selection should succeed");
        assert_eq!(selected.architecture(), Architecture::X86_64);
        let allocated = compiler.allocate(selected).expect("allocation should succeed");
        let machine = compiler.finalize(allocated).expect("finalization should succeed");
        assert_eq!(machine.architecture(), Architecture::X86_64);
        let staged = compiler.emit_program(&machine).expect("emission should succeed");
        assert_eq!(
            staged,
            compiler.emit_program(&machine).expect("re-emission should succeed")
        );
        let one_shot = compiler
            .compile(unit(NOP_SOURCE))
            .expect("one-shot compilation should succeed");
        assert_eq!(staged, one_shot);
    }

    #[test]
    fn resolves_bytecode_dispatch_to_handler_identities() {
        let compiler = compiler(Architecture::X86_64);
        let prepared = compiler
            .prepare(unit(
                r#"
handler Nop() { dispatch_next; }
handler Missing() { dispatch_next; }
"#,
            ))
            .unwrap();
        let handler_id = prepared.handlers[0].id;

        assert_eq!(
            prepared.bytecode.dispatch_handlers,
            [Some(handler_id), Some(prepared.handlers[1].id)]
        );
        let lowered = compiler.lower(&prepared).unwrap();
        assert_eq!(lowered.handlers[0].id, handler_id);
        assert_eq!(
            lowered.dispatch_handlers,
            [Some(handler_id), Some(prepared.handlers[1].id)]
        );
    }

    #[test]
    fn rejects_unknown_encoded_handler_parameter_types() {
        let compiler = compiler(Architecture::X86_64);
        let error = compiler
            .prepare(CompilationUnit {
                source: SourceInput {
                    name: "test.flap",
                    contents: r#"
handler Test(lhs: Mystery) { dispatch_next; }
"#,
                },
                constants: None,
            })
            .err()
            .expect("unknown encoded handler parameter type should fail");

        assert_eq!(error.stage, CompileStage::Parse);
        assert!(error.message.contains("unknown type 'Mystery'"));
    }

    #[test]
    fn reports_generated_operation_count_for_dispatch_overflow() {
        let source = (0..=DISPATCH_TABLE_SIZE)
            .map(|index| format!("handler H{index}() {{ dispatch_next; }}\n"))
            .collect::<String>();
        let error = compiler(Architecture::X86_64)
            .prepare(CompilationUnit {
                source: SourceInput {
                    name: "test.flap",
                    contents: &source,
                },
                constants: Some(SourceInput {
                    name: "layout.conf",
                    contents: REQUIRED_LAYOUT,
                }),
            })
            .err()
            .expect("an oversized dispatch table should fail");

        assert_eq!(error.stage, CompileStage::Parse);
        assert_eq!(
            error.message,
            "generated program contains 257 operations, which exceeds the 256-entry dispatch table"
        );
    }

    #[test]
    fn continues_after_terminal_profiling_functions_without_profiling() {
        compiler(Architecture::X86_64)
            .prepare(unit(
                r#"
inline fn restart() @profiling { goto_handler(pc); }
inline fn restart_if_profiling() { restart(); }
handler Direct() { restart(); dispatch_next; }
handler Wrapped() { restart_if_profiling(); dispatch_next; }
"#,
            ))
            .unwrap();
    }

    #[test]
    fn rejects_output_parameter_specializations() {
        let error = compiler(Architecture::X86_64)
            .prepare(unit(
                r#"
handler Clear(dst: inout Operand) {
    dst = dst;
    dispatch_next;
}
specialize Clear(dst: Int32);
"#,
            ))
            .err()
            .expect("output parameter specializations should fail");

        assert!(
            error
                .message
                .contains("cannot constrain output parameter 'Clear.dst' to Int32"),
            "{}",
            error.message
        );
    }

    #[test]
    fn reports_handler_optimization_pipelines() {
        let compiler = compiler(Architecture::X86_64);
        let (_, report) = compiler
            .prepare_with_optimization_report(
                unit(NOP_SOURCE),
                OptimizationReportOptions {
                    include_remarks: true,
                    dump_changed_ir: true,
                },
            )
            .expect("reported preparation should succeed");

        assert_eq!(report.pipeline, "aot-prepare");
        assert_eq!(report.functions.len(), 1);
        assert_eq!(report.functions[0].function, "Nop");
        assert!(report.functions[0].records.iter().any(|record| {
            matches!(
                record,
                OptimizationRecord::Pass(pass) if pass.name == "sparse-conditional-constant-propagation"
            )
        }));
        assert!(report.functions[0].records.iter().any(|record| {
            matches!(
                record,
                OptimizationRecord::FixedPoint(fixed_point)
                    if fixed_point.name == "block-parameter-cleanup" && fixed_point.converged
            )
        }));
        let report = report.to_string();
        assert!(report.contains("pass sparse-conditional-constant-propagation"));
        assert!(report.contains("fixed-point block-parameter-cleanup: iterations=1/2 converged"));
    }

    #[test]
    fn attributes_user_input_errors_to_compiler_stages() {
        let compiler = compiler(Architecture::X86_64);
        let parse_error = compiler
            .prepare(CompilationUnit {
                source: SourceInput {
                    name: "bad.flap",
                    contents: "handler Broken(",
                },
                constants: None,
            })
            .err()
            .expect("invalid source should fail");
        assert_eq!(parse_error.stage, CompileStage::Parse);
        assert!(parse_error.span.is_some());
        assert_eq!(parse_error.handler, None);

        let layout_error = compiler
            .prepare(CompilationUnit {
                source: SourceInput {
                    name: "test.flap",
                    contents: "handler Nop() { dispatch_next; }",
                },
                constants: Some(SourceInput {
                    name: "broken-layout.conf",
                    contents: "field Object.shape Shape MISSING nullable cell\n",
                }),
            })
            .err()
            .expect("invalid layout should fail");
        assert_eq!(layout_error.stage, CompileStage::Layout);
        assert_eq!(layout_error.span.unwrap().start.line, 1);
        assert!(layout_error.message.contains("undefined layout value"));
        assert!(layout_error.message.contains("broken-layout.conf:1:1"));

        let bytecode_error = compiler
            .prepare(CompilationUnit {
                source: SourceInput {
                    name: "Broken.flap",
                    contents: "handler Nop(value: Mystery) { dispatch_next; }",
                },
                constants: None,
            })
            .err()
            .expect("invalid handler metadata should fail");
        assert_eq!(bytecode_error.stage, CompileStage::Parse);
        let span = bytecode_error.span.unwrap();
        assert_eq!(span.start.line, 1);
        assert_eq!(span.start.column, 20);
        assert!(
            bytecode_error
                .message
                .contains("Broken.flap:1:20: error: unknown type 'Mystery'")
        );

        let emission_error = compiler
            .compile(CompilationUnit {
                source: SourceInput {
                    name: "test.flap",
                    contents: NOP_SOURCE,
                },
                constants: None,
            })
            .expect_err("missing runtime metadata should fail");
        assert_eq!(emission_error.stage, CompileStage::Emission);
        assert_eq!(emission_error.handler, None);
        assert!(
            emission_error
                .message
                .contains("required runtime constant 'SLOW_PATH_CONTINUATION_BIT'")
        );
    }

    #[test]
    fn formats_compiler_stage_and_handler_context() {
        let error = CompileError::new(
            CompileStage::Selection,
            Some("Jump"),
            "cold block produces fallthrough control flow",
        );

        assert_eq!(
            error.to_string(),
            "Selection error in handler 'Jump': cold block produces fallthrough control flow"
        );
    }
}
