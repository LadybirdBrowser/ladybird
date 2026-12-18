/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parse and compile pipeline shared by every runtime that embeds the frontend.
//!
//! A runtime parses a program with [`parse()`] and compiles a script with
//! [`compile_script()`], which returns the script's bytecode as
//! [`ExecutableData`] along with the [`ScriptDeclarations`] that
//! GlobalDeclarationInstantiation needs.
//!
//! Nothing here needs the VM, so a runtime can also parse and compile on
//! another thread with [`compile_parsed_program_off_thread()`] and finish the
//! script or module on its main thread.
//!
//! A syntax tree only lives as long as the compile job that needs it. All that
//! a function that has not run yet holds on to is a [`FunctionPayload`], and it
//! gets parsed and compiled on its own by [`compile_function()`].

use crate::ast;
use crate::ast::FunctionId;
use crate::ast::ProgramType;
use crate::ast::Sequence;
use crate::ast::StatementKind;
use crate::ast::SyntaxTree;
use crate::ast_dump;
use crate::bytecode;
use crate::bytecode::executable_data::EnvironmentLayout;
use crate::bytecode::executable_data::ExecutableData;
use crate::bytecode::executable_data::PendingSharedFunctionData;
use crate::layout::environment::{BINDING_FLAG_INITIALIZED_TO_UNDEFINED, BINDING_FLAG_MUTABLE, BINDING_FLAG_STRICT};
use crate::parser::EnclosingCode;
use crate::parser::FunctionRow;
use crate::parser::ParseError;
use crate::parser::ParseOptions;
use crate::parser::ScriptData;
use crate::parser::TopLevelRows;
use crate::parser::check_function_parameters;
use crate::parser::check_syntax;
use crate::parser::with_parsed_tree;
use crate::utf16::{Utf16View, to_utf16_fly_string};
use crate::work_zone::with_work_zone;
use ak::Utf16String;
use libjs_parser::base::OutOfStack;
use std::sync::Arc;
use std::sync::Mutex;

// Compile-time assertion: what parse and compile produce travels from a worker thread to the main thread.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send::<ParsedProgram>();
    assert_send::<CompiledProgram>();
    assert_send::<CompiledScript>();
    assert_send::<CompiledModule>();
    assert_send_and_sync::<bytecode::executable_data::PrecompiledFunction>();
    assert_send_and_sync::<ExecutableData>();
    assert_send_and_sync::<ScriptData>();
};

// =============================================================================
// ParsedProgram: GC-free parse result for off-thread parsing
// =============================================================================

/// A parsed program (script or module) that can be compiled later.
/// Contains no GC references, so it can safely be transferred between threads.
///
/// The tree of a program lives only as long as the job of its parse, so the parse of a program without errors compiles
/// its top-level code right away, and this holds that code. All that compiling it later does is compile the functions
/// that it calls right away, if the caller wants them compiled now.
pub struct ParsedProgram {
    /// The code of the program, unless the program has errors.
    code: Option<TopLevelCode>,
    pub(crate) program_type: ast::ProgramType,
    pub(crate) errors: Vec<ParseError>,
    pub(crate) ast_dump: Option<String>,
    source: Utf16String,
    options: ParseOptions,
}

/// The top-level code of a program and its declarations, which the parse of the program compiles in its job.
struct TopLevelCode {
    /// The code, in which the functions that it calls right away are marked for an eager compile.
    executable: ExecutableData,
    declarations: CompiledProgramDeclarations,
    script: Arc<ScriptData>,
}

impl ParsedProgram {
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    pub fn errors(&self) -> &[ParseError] {
        &self.errors
    }

    pub fn program_type(&self) -> ProgramType {
        self.program_type
    }

    /// The textual AST dump of the whole program, which parses it again to get the tree of everything, generated on
    /// first use.
    pub fn ast_dump(&mut self) -> &str {
        self.ast_dump.get_or_insert_with(|| {
            let mut options = self.options;
            options.keep_whole_tree = true;
            with_parsed_tree(&self.source, &options, |tree, _| ast_dump::dump_program_to_string(tree))
                .ok()
                .expect("a program without errors parses the same way again")
        })
    }

    fn into_code(self) -> TopLevelCode {
        self.code.expect("a program without errors has code")
    }
}

/// Lex and parse a script or module, then run scope analysis on it, and compile its top-level code if it has no
/// errors, all in one job.
///
/// Errors are reported through the returned program rather than by failing,
/// so check [`ParsedProgram::has_errors()`] before compiling it. Lines are
/// counted from `initial_line_number`, except that a module always starts at
/// line 1 or later.
pub fn parse(source: &ak::Utf16String, program_type: ProgramType, initial_line_number: usize) -> ParsedProgram {
    let initial_line_number = if program_type == ProgramType::Module && initial_line_number == 0 {
        1
    } else {
        initial_line_number
    };
    let mut options = ParseOptions::new(program_type);
    options.initial_line_number = crate::u32_from_usize(initial_line_number);
    let parsed = with_parsed_tree(source, &options, |tree, top_level_rows| {
        let (declarations, module_scope) = match program_type {
            ProgramType::Script => (
                CompiledProgramDeclarations::Script(Arc::new(collect_script_declarations(tree))),
                None,
            ),
            ProgramType::Module => {
                let (declarations, scope) = collect_module_declarations(tree);
                (CompiledProgramDeclarations::Module(Arc::new(declarations)), Some(scope))
            }
        };
        TopLevelCode {
            executable: compile_program(tree, top_level_rows, module_scope),
            declarations,
            script: tree.script.clone(),
        }
    });
    let (code, errors) = match parsed {
        Ok(code) => (Some(code), Vec::new()),
        Err(errors) => (None, errors),
    };
    ParsedProgram {
        code,
        program_type,
        errors,
        ast_dump: None,
        source: source.clone(),
        options,
    }
}

/// A script or module compiled to bytecode, with what its record needs from its code. The syntax tree is gone by now, so
/// a compiled program holds no more of its source than the functions that have yet to compile need.
///
/// A clone shares everything with the original, and both can be finished into records of any number of realms.
#[derive(Clone)]
pub struct CompiledProgram {
    executable: Arc<ExecutableData>,
    declarations: CompiledProgramDeclarations,
    script: Arc<ScriptData>,
    /// The bytes of the top-level code and of the declarations, which do not change.
    top_level_size: usize,
}

#[derive(Clone)]
enum CompiledProgramDeclarations {
    Script(Arc<ScriptDeclarations>),
    Module(Arc<ModuleDeclarations>),
}

/// The scope of the program of `tree`.
fn program_scope<'a>(tree: &'a SyntaxTree<'a>) -> ast::Scope<'a> {
    let StatementKind::Program(data) = tree.program().kind() else {
        unreachable!("the root of a tree is a program");
    };
    data.scope
}

/// A compiled script and what GlobalDeclarationInstantiation needs to run it.
pub struct CompiledScript {
    pub executable: Arc<ExecutableData>,
    pub declarations: Arc<ScriptDeclarations>,
}

/// Compile a script that parsed without errors.
///
/// # Panics
/// Panics if `parsed` is a module or has errors.
pub fn compile_script(parsed: ParsedProgram) -> CompiledScript {
    assert!(
        parsed.program_type == ProgramType::Script,
        "compile_script() needs a script, not a module"
    );
    assert!(
        !parsed.has_errors(),
        "compile_script() needs a script without parse errors"
    );
    let code = parsed.into_code();
    let CompiledProgramDeclarations::Script(declarations) = code.declarations else {
        unreachable!("a script has the declarations of a script");
    };
    CompiledScript {
        executable: Arc::new(code.executable),
        declarations,
    }
}

/// The lowest address that compiling a program on this thread may take the stack to. A program has no VM to ask, as it
/// can compile on any thread, but it may run as deep as what the code of a function may.
fn stack_limit_of_this_thread() -> usize {
    match crate::parser::vm_stack_limit_of_this_thread() {
        Some(limit) => limit.saturating_add(STACK_FOR_SMALL_WALKS),
        None => libjs_parser::base::stack_limit_for_budget(libjs_parser::base::DEFAULT_STACK_BUDGET),
    }
}

/// Generates the code of the program of `tree` from the rows of its top level. The functions that it calls right away
/// are marked for an eager compile, which is up to the caller.
fn compile_program<'z>(
    tree: &SyntaxTree<'z>,
    top_level_rows: TopLevelRows<'z>,
    module_scope: Option<Arc<bytecode::codegen::EnclosingEnvironmentScope>>,
) -> ExecutableData {
    let input = bytecode::codegen::ProgramInput {
        tree,
        top_level_rows,
        enclosing_environment_scope: module_scope,
        stack_limit: stack_limit_of_this_thread(),
    };
    bytecode::codegen::compile_program(&input)
        .unwrap_or_else(|_| bytecode::codegen::compile_program_too_deep_to_generate(tree))
}

/// Compiles a script or module that parsed without errors, which needs no VM and so can run on any thread. The main thread
/// finishes it with [`CompiledProgram::into_script()`] or [`CompiledProgram::into_module()`].
///
/// # Panics
/// Panics if `parsed` has errors.
pub fn compile_parsed_program_off_thread(parsed: ParsedProgram) -> CompiledProgram {
    assert!(
        !parsed.has_errors(),
        "compile_parsed_program_off_thread() needs a program without parse errors"
    );
    let code = parsed.into_code();
    // NB: Each directly invoked function compiles in its own job, after the parse job has finished.
    let stack_limit = stack_limit_of_this_thread();
    for pending in &code.executable.shared_function_data {
        let payload = &pending.description.payload;
        if pending.should_eager_compile
            && let Ok(compiled) = compile_function(payload, false, stack_limit)
        {
            payload.keep_code(compiled);
        }
    }

    let declarations_size = match &code.declarations {
        CompiledProgramDeclarations::Script(declarations) => declarations.memory_size(),
        CompiledProgramDeclarations::Module(declarations) => declarations.memory_size(),
    };
    CompiledProgram {
        top_level_size: code.executable.memory_size() + declarations_size,
        executable: Arc::new(code.executable),
        declarations: code.declarations,
        script: code.script,
    }
}

impl CompiledProgram {
    /// Whether the code that functions of this program compile to stays with the program from now on, so that the
    /// next record of it finds them compiled. It is memory that nothing but such a record has a use for.
    pub fn set_retains_compiled_functions(&self, retains_compiled_functions: bool) {
        self.script.set_retains_compiled_functions(retains_compiled_functions);
    }

    /// Keys the JIT hints of the functions of this program by the partition of the embedder's HTTP cache that its
    /// source was fetched in and a fingerprint of the source's content (see `jit_hints::script_key()`), so that a
    /// program compiled later from the same content in the same partition finds them.
    pub fn set_jit_hint_source(&self, partition: &[u8], content_fingerprint: &[u8]) {
        self.script
            .set_jit_hint_key(crate::jit_hints::script_key(partition, content_fingerprint));
    }

    /// The bytes that the program holds on to right now: its source and the tables of its functions, its top-level
    /// code, and the code of its functions that compiled while it retained them.
    pub fn memory_size(&self) -> usize {
        self.top_level_size + self.script.memory_size()
    }

    /// Finishes a script into what [`compile_script()`] returns.
    ///
    /// # Panics
    /// Panics if the program is a module.
    pub fn into_script(self) -> CompiledScript {
        let CompiledProgramDeclarations::Script(declarations) = self.declarations else {
            panic!("into_script() needs a script, not a module");
        };
        CompiledScript {
            executable: self.executable,
            declarations,
        }
    }

    /// Finishes a module into what [`compile_module()`] returns.
    ///
    /// # Panics
    /// Panics if the program is a script.
    pub fn into_module(self) -> CompiledModule {
        let CompiledProgramDeclarations::Module(declarations) = self.declarations else {
            panic!("into_module() needs a module, not a script");
        };
        CompiledModule {
            executable: self.executable,
            declarations,
        }
    }
}

// 8.2.8 Static Semantics: VarDeclaredNames, https://tc39.es/ecma262/#sec-static-semantics-vardeclarednames
/// Collects the VarDeclaredNames of a ModuleItem.
pub(crate) fn collect_module_var_names(statement: &ast::Statement, f: &mut dyn FnMut(Utf16View<'_>)) {
    // ModuleItem : ExportDeclaration
    // 1. If ExportDeclaration is export VariableStatement, return the BoundNames of ExportDeclaration.
    // 2. Return a new empty List.
    if let StatementKind::Export(export_data) = statement.kind() {
        if let Some(statement) = export_data.statement {
            collect_var_declared_names(statement, f);
        }
        return;
    }
    collect_var_declared_names(*statement, f);
}

// 8.2.8 Static Semantics: VarDeclaredNames, https://tc39.es/ecma262/#sec-static-semantics-vardeclarednames
/// Collects the VarDeclaredNames of a statement, in the order of the source.
pub(crate) fn collect_var_declared_names(mut statement: ast::Statement<'_>, push_name: &mut dyn FnMut(Utf16View<'_>)) {
    // NB: The VarDeclaredNames of a statement are those of the statements in it, which are a list here in place of
    //     recursion: statements nest as deeply as the parser allows, which is more than the stack may have room for.
    let mut pending = Vec::new();
    loop {
        match statement.kind() {
            // VariableStatement : var VariableDeclarationList ;
            // 1. Return the BoundNames of VariableDeclarationList.
            StatementKind::VariableDeclaration(declaration) if declaration.kind == ast::DeclarationKind::Var => {
                for declarator in &declaration.declarations {
                    for_each_bound_name(&declarator.target, push_name);
                }
            }
            _ => {
                let start = pending.len();
                child_statements(statement, &mut pending);
                pending[start..].reverse();
            }
        }
        let Some(next) = pending.pop() else {
            return;
        };
        statement = next;
    }
}

/// Appends the child statements of a statement, excluding function/class bodies
/// (which create new var scopes), as VarDeclaredNames goes through them.
fn child_statements<'a>(statement: ast::Statement<'a>, children: &mut Vec<ast::Statement<'a>>) {
    match statement.kind() {
        StatementKind::Block(scope) => {
            children.extend(&scope);
        }
        StatementKind::If(data) => {
            children.push(data.consequent);
            children.extend(data.alternate);
        }
        StatementKind::While(data) => {
            children.push(data.body);
        }
        StatementKind::DoWhile(data) => {
            children.push(data.body);
        }
        StatementKind::With(data) => {
            children.push(data.body);
        }
        StatementKind::For(data) => {
            if let Some(ast::ForInit::Declaration(declaration)) = &data.init {
                children.push(*declaration);
            }
            children.push(data.body);
        }
        StatementKind::ForInOf(data) => {
            if let ast::ForInOfLhs::Declaration(declaration) = &data.lhs {
                children.push(*declaration);
            }
            children.push(data.body);
        }
        StatementKind::Switch(data) => {
            for case in &data.cases {
                children.extend(&case.scope);
            }
        }
        StatementKind::Try(data) => {
            children.push(data.block);
            if let Some(handler) = &data.handler {
                children.push(handler.body);
            }
            children.extend(data.finalizer);
        }
        StatementKind::Labelled(data) => {
            children.push(data.item);
        }
        // Don't recurse into function/class bodies (new var scopes)
        _ => {}
    }
}

// 8.2.1 Static Semantics: BoundNames, https://tc39.es/ecma262/#sec-static-semantics-boundnames
pub(crate) fn for_each_bound_name(target: &ast::VariableDeclaratorTarget, f: &mut dyn FnMut(Utf16View<'_>)) {
    match target {
        ast::VariableDeclaratorTarget::Identifier(identifier) => f(identifier.text()),
        ast::VariableDeclaratorTarget::BindingPattern(pattern) => {
            for_each_bound_name_in_pattern(pattern, f);
        }
    }
}

// 8.2.1 Static Semantics: BoundNames, https://tc39.es/ecma262/#sec-static-semantics-boundnames
fn for_each_bound_name_in_pattern(pattern: &ast::BindingPattern, f: &mut dyn FnMut(Utf16View<'_>)) {
    // NB: The BoundNames of a pattern are those of the patterns in it, which are a list here in place of recursion:
    //     patterns nest as deeply as the parser allows, which is more than the stack may have room for.
    let mut pending = vec![pattern.entries.iter()];
    while let Some(entries) = pending.last_mut() {
        let Some(entry) = entries.next() else {
            pending.pop();
            continue;
        };
        match &entry.alias {
            None => {
                if let Some(ast::BindingEntryName::Identifier(identifier)) = &entry.name {
                    f(identifier.text());
                }
            }
            Some(ast::BindingEntryAlias::Identifier(identifier)) => f(identifier.text()),
            Some(ast::BindingEntryAlias::BindingPattern(inner)) => {
                pending.push(inner.entries.iter());
            }
            Some(ast::BindingEntryAlias::MemberExpression(_)) => {}
        }
    }
}

// =============================================================================
// Eval
// =============================================================================

/// The bytes of the storage of `string`.
pub(crate) fn utf16_string_memory_size(string: &Utf16String) -> usize {
    match string.as_units() {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => units.len(),
        ak::Utf16StringUnits::Utf16(units) => size_of_val(units),
    }
}

/// How the code an eval runs relates to the code that calls it, as PerformEval works it out.
#[derive(Clone, Copy, Default)]
pub struct EvalContext {
    pub starts_in_strict_mode: bool,
    pub in_eval_function_context: bool,
    pub allow_super_property_lookup: bool,
    pub allow_super_constructor_call: bool,
    pub in_class_field_initializer: bool,
}

/// An eval compiled to bytecode, with what EvalDeclarationInstantiation needs from it.
pub struct CompiledEval {
    pub executable: Arc<ExecutableData>,
    pub declarations: ScriptDeclarations,
    pub is_strict: bool,
    pub private_names: Vec<ak::Utf16FlyString>,
}

/// Parse and compile an eval, or return its syntax errors and then its early errors.
pub fn compile_eval(source: &ak::Utf16String, context: EvalContext) -> Result<CompiledEval, Vec<ParseError>> {
    let mut options = ParseOptions::new(ProgramType::Script);
    options.starts_in_strict_mode = context.starts_in_strict_mode;
    options.initiated_by_eval = true;
    options.in_eval_function_context = context.in_eval_function_context;
    options.allow_super_property_lookup = context.allow_super_property_lookup;
    options.allow_super_constructor_call = context.allow_super_constructor_call;
    options.in_class_field_initializer = context.in_class_field_initializer;
    with_parsed_tree(source, &options, |tree, top_level_rows| CompiledEval {
        executable: Arc::new(compile_program(tree, top_level_rows, None)),
        declarations: collect_script_declarations(tree),
        is_strict: tree.is_strict_mode(),
        private_names: tree
            .eval_referenced_private_names()
            .iter()
            .map(to_utf16_fly_string)
            .collect(),
    })
}

// =============================================================================
// Modules
// =============================================================================

/// An ImportEntry Record of a module, https://tc39.es/ecma262/#table-importentry-record-fields
#[derive(Clone)]
pub struct ModuleImportEntry {
    /// [[ImportName]], or None for NAMESPACE-OBJECT.
    pub import_name: Option<ak::Utf16FlyString>,
    /// [[LocalName]]
    pub local_name: ak::Utf16FlyString,
    /// [[ModuleRequest]], as an index into the module's requested modules.
    pub module_request_index: usize,
}

impl ModuleImportEntry {
    pub fn is_namespace(&self) -> bool {
        self.import_name.is_none()
    }
}

/// An ExportEntry Record of a module, https://tc39.es/ecma262/#table-exportentry-records
/// NB: ExportEntryKind::EmptyNamedExport is a special kind for export {} from "module", which should import the module
///     without getting any of the exports, without giving it a fake export name that may be a duplicate.
#[derive(Clone)]
pub struct ModuleExportEntry {
    pub kind: ast::ExportEntryKind,
    /// [[ExportName]]
    pub export_name: Option<ak::Utf16FlyString>,
    /// Either [[ImportName]] or [[LocalName]].
    pub local_or_import_name: Option<ak::Utf16FlyString>,
    /// [[ModuleRequest]], as an index into the module's requested modules.
    pub module_request_index: Option<usize>,
}

impl ModuleExportEntry {
    pub fn module_request_index(&self) -> usize {
        self.module_request_index
            .expect("an export entry from another module has a module request")
    }
}

/// What a Source Text Module Record needs from a module's code.
/// https://tc39.es/ecma262/#sec-parsemodule
pub struct ModuleDeclarations {
    pub has_top_level_await: bool,
    pub import_entries: Vec<ModuleImportEntry>,
    pub local_export_entries: Vec<ModuleExportEntry>,
    pub indirect_export_entries: Vec<ModuleExportEntry>,
    pub star_export_entries: Vec<ModuleExportEntry>,
    pub environment_layout: Option<Arc<EnvironmentLayout>>,
    /// The slot and function for each declaration instantiated at linking, in source order.
    pub functions_to_initialize: Vec<(usize, SharedFunctionDescription)>,
    /// In source order.
    pub requested_modules: Vec<ast::ModuleRequest>,
}

impl ModuleDeclarations {
    fn memory_size(&self) -> usize {
        // NB: The names are interned, so only the records that refer to them count.
        size_of::<Self>()
            + size_of_val(&*self.import_entries)
            + size_of_val(&*self.local_export_entries)
            + size_of_val(&*self.indirect_export_entries)
            + size_of_val(&*self.star_export_entries)
            + self
                .environment_layout
                .as_deref()
                .map_or(0, EnvironmentLayout::memory_size)
            + size_of_val(&*self.functions_to_initialize)
            + self.functions_to_initialize.len() * size_of::<FunctionPayload>()
            + size_of_val(&*self.requested_modules)
    }
}

/// Collects the module declarations and the environment layout shared by the module body and its function declarations.
fn collect_module_declarations(
    tree: &SyntaxTree<'_>,
) -> (ModuleDeclarations, Arc<bytecode::codegen::EnclosingEnvironmentScope>) {
    use ast::ExportEntryKind;

    let scope = program_scope(tree);
    let mut declarations = ModuleDeclarations {
        has_top_level_await: tree.has_top_level_await(),
        import_entries: Vec::new(),
        local_export_entries: Vec::new(),
        indirect_export_entries: Vec::new(),
        star_export_entries: Vec::new(),
        environment_layout: None,
        functions_to_initialize: Vec::new(),
        requested_modules: Vec::new(),
    };

    // Static Semantics: ModuleRequests. Keep the first occurrence of each request in source order.
    let mut requested_modules = indexmap::IndexSet::new();
    let mut request_index = |mut request: ast::ModuleRequest| {
        // WithClauseToAttributes sorts by key, so ModuleRequestsEqual reduces to structural equality.
        request.attributes.sort_unstable_by(|left, right| {
            Utf16View::of_string(&left.key)
                .code_units()
                .cmp(Utf16View::of_string(&right.key).code_units())
        });
        requested_modules.insert_full(request).0
    };

    // An export can refer to an import declared later in the module.
    let mut exports = Vec::new();
    for child in &scope {
        match child.kind() {
            StatementKind::Import(import) => {
                let module_request_index = request_index(import.module_request());
                for entry in import.entries() {
                    declarations.import_entries.push(ModuleImportEntry {
                        import_name: entry.import_name.as_ref().map(to_utf16_fly_string),
                        local_name: to_utf16_fly_string(&entry.local_name),
                        module_request_index,
                    });
                }
            }
            StatementKind::Export(export) => {
                let index = export.module_request().map(&mut request_index);
                exports.push((export, index));
            }
            _ => {}
        }
    }
    declarations.requested_modules = requested_modules.into_iter().collect();

    // ParseModule steps 9-10.
    for (export, module_request_index) in exports {
        for entry in export.entries() {
            if entry.kind == ExportEntryKind::EmptyNamedExport {
                break;
            }
            let export_name = entry.export_name.as_ref().map(to_utf16_fly_string);
            let local_or_import_name = entry.local_or_import_name.as_ref().map(to_utf16_fly_string);
            let Some(module_request_index) = module_request_index else {
                let matching_import = declarations
                    .import_entries
                    .iter()
                    .find(|import_entry| local_or_import_name.as_ref() == Some(&import_entry.local_name));
                let export_entry = match matching_import {
                    // Re-exporting an imported module namespace object is an indirect namespace export.
                    Some(import_entry) if import_entry.import_name.is_none() => ModuleExportEntry {
                        kind: ExportEntryKind::ModuleRequestAll,
                        export_name,
                        local_or_import_name: None,
                        module_request_index: Some(import_entry.module_request_index),
                    },
                    // Re-exporting an imported binding is an indirect export of it.
                    Some(import_entry) => ModuleExportEntry {
                        kind: ExportEntryKind::NamedExport,
                        export_name,
                        local_or_import_name: import_entry.import_name.clone(),
                        module_request_index: Some(import_entry.module_request_index),
                    },
                    None => {
                        declarations.local_export_entries.push(ModuleExportEntry {
                            kind: entry.kind,
                            export_name,
                            local_or_import_name,
                            module_request_index: None,
                        });
                        continue;
                    }
                };
                declarations.indirect_export_entries.push(export_entry);
                continue;
            };
            let export_entry = ModuleExportEntry {
                kind: entry.kind,
                export_name,
                local_or_import_name,
                module_request_index: Some(module_request_index),
            };
            if entry.kind == ExportEntryKind::ModuleRequestAllButDefault {
                declarations.star_export_entries.push(export_entry);
            } else {
                declarations.indirect_export_entries.push(export_entry);
            }
        }
    }

    // InitializeEnvironment ( ), https://tc39.es/ecma262/#sec-source-text-module-record-initialize-environment
    // 19. Let varDeclarations be the VarScopedDeclarations of code.
    // 20. Let declaredVarNames be a new empty List.
    // 21. For each element d of varDeclarations, do
    // OPTIMIZATION: The layout's set of names deduplicates the BoundNames. Every
    // var slot is mutable and initialized to undefined when the record is allocated.
    let mut layout = EnvironmentLayout::default();
    for child in &scope {
        collect_module_var_names(&child, &mut |name| {
            layout.names.insert(name.to_utf16_fly_string());
        });
    }
    layout.flags.resize(
        layout.names.len(),
        BINDING_FLAG_MUTABLE | BINDING_FLAG_INITIALIZED_TO_UNDEFINED,
    );

    // Steps 22-24. Lexical bindings start in the TDZ. Only functions need a value at link time.
    let mut functions = Vec::new();
    for child in &scope {
        let (declaration, is_exported) = match child.kind() {
            StatementKind::Export(export_data) => match export_data.statement {
                Some(statement) => (statement.kind(), true),
                None => continue,
            },
            other => (other, false),
        };
        match declaration {
            // An export default AssignmentExpression binds its value to "*default*".
            StatementKind::Expression(_) if is_exported => {
                layout.add_binding(ak::Utf16FlyString::from_utf8("*default*"), BINDING_FLAG_MUTABLE);
            }
            StatementKind::FunctionDeclaration(function_declaration) => {
                let Some(binding_name) = function_declaration.name.map(|name| name.text()) else {
                    continue;
                };
                let is_default = is_exported && binding_name == "*default*";
                let binding_name = binding_name.to_utf16_fly_string();
                let function_name = if is_default {
                    ak::Utf16FlyString::from_utf8("default")
                } else {
                    binding_name.clone()
                };
                let slot = layout.add_binding(binding_name, BINDING_FLAG_MUTABLE);
                functions.push((slot, tree.function_row(function_declaration.function_id), function_name));
            }
            StatementKind::ClassDeclaration(class_data) => {
                if let Some(name) = class_data.name {
                    layout.add_binding(name.text().to_utf16_fly_string(), BINDING_FLAG_MUTABLE);
                }
            }
            StatementKind::VariableDeclaration(variable_declaration)
                if variable_declaration.kind != ast::DeclarationKind::Var =>
            {
                let flags = if variable_declaration.kind == ast::DeclarationKind::Const {
                    BINDING_FLAG_STRICT
                } else {
                    BINDING_FLAG_MUTABLE
                };
                for declarator in &variable_declaration.declarations {
                    for_each_bound_name(&declarator.target, &mut |name| {
                        layout.add_binding(name.to_utf16_fly_string(), flags);
                    });
                }
            }
            StatementKind::UsingDeclaration(using_declarations) => {
                for declarator in &using_declarations.declarations {
                    for_each_bound_name(&declarator.target, &mut |name| {
                        layout.add_binding(name.to_utf16_fly_string(), BINDING_FLAG_STRICT);
                    });
                }
            }
            _ => {}
        }
    }

    declarations.environment_layout = (!layout.names.is_empty()).then(|| Arc::new(layout));
    let module_environment_scope = bytecode::codegen::EnclosingEnvironmentScope::for_module_environment(&declarations);
    let enclosing_code = EnclosingCode::of_program();
    for (slot, row, name) in functions {
        let description = SharedFunctionDescription::new(
            &tree.script,
            row,
            name,
            Some(module_environment_scope.clone()),
            &enclosing_code,
            None,
        );
        declarations.functions_to_initialize.push((slot, description));
    }

    (declarations, module_environment_scope)
}

/// A module compiled to bytecode, with what its Source Text Module Record needs.
pub struct CompiledModule {
    /// The module body; for a module with top-level await, the body of an async function.
    pub executable: Arc<ExecutableData>,
    pub declarations: Arc<ModuleDeclarations>,
}

/// Compiles a module the caller parsed without errors.
pub fn compile_module(parsed: ParsedProgram) -> CompiledModule {
    assert!(
        parsed.program_type == ProgramType::Module && !parsed.has_errors(),
        "compile_module() needs a module without parse errors"
    );
    let code = parsed.into_code();
    let CompiledProgramDeclarations::Module(declarations) = code.declarations else {
        unreachable!("a module has the declarations of a module");
    };
    CompiledModule {
        executable: Arc::new(code.executable),
        declarations,
    }
}

// =============================================================================
// Dynamic functions
// =============================================================================

// 20.2.1.1.1 CreateDynamicFunction ( ctor, newTarget, kind, paramArgs, bodyArg ), https://tc39.es/ecma262/#sec-createdynamicfunction
/// Checks the parameters and the body of a dynamic function on their own and then describes `full_source`, the function
/// expression made of them, or returns the first errors one of these steps reports. `body_source` is the body as the
/// caller wraps it in newlines.
pub fn parse_dynamic_function(
    full_source: &ak::Utf16String,
    parameters_source: &[u16],
    body_source: &[u16],
    kind: ast::FunctionKind,
) -> Result<SharedFunctionDescription, Vec<ParseError>> {
    // 18. Let params be ParseText(joinedParamsString, paramGrammar).
    // 19. If params is a List of errors, throw a SyntaxError exception.
    check_function_parameters(&ak::Utf16String::from_utf16(parameters_source), kind)?;

    // 20. Let body be ParseText(bodyParseString, bodyGrammar).
    // 21. If body is a List of errors, throw a SyntaxError exception.
    let mut options = ParseOptions::new(ProgramType::Script);
    options.function_body = Some(kind);
    check_syntax(&ak::Utf16String::from_utf16(body_source), &options)?;

    // 22. NOTE: The parameters and body are parsed separately to ensure that each is valid alone. For example, new Function("/*", "*/ ) {") does not evaluate to a function.
    // 23. NOTE: If this step is reached, sourceText must have the syntax of exprGrammar (although the reverse implication does not hold). The purpose of the next two steps is to enforce any Early Error rules which apply to exprGrammar directly.
    // 24. Let expr be ParseText(sourceText, exprGrammar).
    // 25. If expr is a List of errors, throw a SyntaxError exception.
    // NB: As a function expression, the function has no Program scope whose globals its identifiers could bind to.
    let mut options = ParseOptions::new(ProgramType::Script);
    options.suppress_globals = true;
    with_parsed_tree(full_source, &options, |tree, _| describe_dynamic_function(tree))?
}

/// Describes the function that the source of a dynamic function defines.
fn describe_dynamic_function(tree: &SyntaxTree<'_>) -> Result<SharedFunctionDescription, Vec<ParseError>> {
    // The program is a single ExpressionStatement wrapping a FunctionExpression.
    let function_id = program_scope(tree).iter().find_map(|child| match child.kind() {
        StatementKind::FunctionDeclaration(function_declaration) => Some(function_declaration.function_id),
        StatementKind::Expression(expression) => match expression.kind() {
            ast::ExpressionKind::Function(function_id) => Some(function_id),
            _ => None,
        },
        _ => None,
    });
    let Some(function_id) = function_id else {
        return Err(vec![ParseError {
            message: "Failed to parse dynamic function".to_string(),
            line: 0,
            column: 0,
        }]);
    };

    Ok(describe_shared_function(
        tree,
        function_id,
        &EnclosingCode::of_program(),
    ))
}

// =============================================================================
// Builtin files
// =============================================================================

/// Parses a file of builtin functions written in JavaScript, which is strict code, and returns its named
/// top-level functions in source order. Builtin files ship with the engine, so a syntax error stops the process.
pub fn parse_builtin_file(source: &ak::Utf16String) -> Vec<SharedFunctionDescription> {
    let mut options = ParseOptions::new(ProgramType::Script);
    options.starts_in_strict_mode = true;
    match with_parsed_tree(source, &options, |tree, _| describe_named_functions(tree)) {
        Ok(functions) => functions,
        Err(errors) => {
            let errors: Vec<String> = errors
                .iter()
                .map(|error| format!("{}:{}: {}", error.line, error.column, error.message))
                .collect();
            panic!("Parse errors in builtin file: {}", errors.join("; "));
        }
    }
}

/// Describes the named functions that the program of `tree` declares at its top level, in source order.
fn describe_named_functions(tree: &SyntaxTree<'_>) -> Vec<SharedFunctionDescription> {
    let enclosing_code = EnclosingCode::of_program();
    let mut descriptions = Vec::new();
    for child in &program_scope(tree) {
        if let StatementKind::FunctionDeclaration(function_declaration) = child.kind()
            && function_declaration.name.is_some()
        {
            descriptions.push(describe_shared_function(
                tree,
                function_declaration.function_id,
                &enclosing_code,
            ));
        }
    }
    descriptions
}

// =============================================================================
// Shared function data
// =============================================================================

/// What a function that has not run yet compiles from: the data of its source, its row there, and what it can not find
/// out on its own, which is what the code around it made of the environment and of the names it closes over.
pub struct FunctionPayload {
    pub script: Arc<ScriptData>,
    pub row: FunctionRow,
    /// The environment the function closes over, as laid out by the generators of its enclosing functions.
    pub enclosing_environment_scope: Option<Arc<bytecode::codegen::EnclosingEnvironmentScope>>,
    pub enclosing_code: Arc<EnclosingCode>,
    /// What the function adds to `this` before its body runs, if it is the constructor of a class with such elements.
    pub instance_elements: Option<Box<bytecode::executable_data::InstanceElements>>,
    /// The function's code, if it compiled ahead of its first call, or if it compiled and its script retains compiled
    /// functions. Dropped when the code of a function compiled from this payload is flushed (see `bytecode::flushing`).
    pub compiled: Mutex<Option<Box<bytecode::executable_data::PrecompiledFunction>>>,
}

impl FunctionPayload {
    /// The code kept for the function, if there is some, which only stays if its script retains compiled functions.
    fn kept_code(&self) -> Option<bytecode::executable_data::PrecompiledFunction> {
        let mut compiled = self.compiled.lock().expect("nothing panics with the retained code");
        if self.script.retains_compiled_functions() {
            return compiled.as_ref().map(|compiled| compiled.shared_copy());
        }
        let code = compiled.take()?;
        drop(compiled);
        self.script.remove_retained_code_size(code.memory_size());
        Some(*code)
    }

    /// Keeps `code` for whatever asks for the function's code next.
    fn keep_code(&self, code: bytecode::executable_data::PrecompiledFunction) {
        let mut compiled = self.compiled.lock().expect("nothing panics with the retained code");
        if compiled.is_none() {
            self.script.add_retained_code_size(code.memory_size());
            *compiled = Some(Box::new(code));
        }
    }

    /// Drops the code kept for the function, whose executable that runs `flushed` is flushed, unless another
    /// executable (of another realm that linked the script) still shares it: dropping it would free nothing then, and
    /// the next link would compile the function again.
    pub fn forget_retained_code(&self, flushed: &Arc<bytecode::executable_data::ExecutableData>) {
        let mut compiled = self.compiled.lock().expect("nothing panics with the retained code");
        let Some(retained) = compiled.as_ref() else {
            return;
        };
        // NB: The kept code holds the code once, and the flushed executable, which is not swept yet, holds it too if it
        //     runs it.
        let holders = 1 + usize::from(Arc::ptr_eq(&retained.executable, flushed));
        if Arc::strong_count(&retained.executable) > holders {
            return;
        }
        let retained = compiled.take().expect("the kept code is there");
        drop(compiled);
        self.script.remove_retained_code_size(retained.memory_size());
    }
}

impl Drop for FunctionPayload {
    fn drop(&mut self) {
        if let Ok(Some(code)) = self.compiled.get_mut() {
            self.script.remove_retained_code_size(code.memory_size());
        }
    }
}

/// What a runtime needs to create a SharedFunctionInstanceData for one function, none of which takes the function's own
/// tree to know. `payload` is what compile_function() turns into bytecode when the function is first called.
#[derive(Clone)]
pub struct SharedFunctionDescription {
    /// Empty for an anonymous function.
    pub name: ak::Utf16FlyString,
    pub payload: Arc<FunctionPayload>,
}

impl SharedFunctionDescription {
    pub(crate) fn new(
        script: &Arc<ScriptData>,
        row: FunctionRow,
        name: ak::Utf16FlyString,
        enclosing_environment_scope: Option<Arc<bytecode::codegen::EnclosingEnvironmentScope>>,
        enclosing_code: &Arc<EnclosingCode>,
        instance_elements: Option<Box<bytecode::executable_data::InstanceElements>>,
    ) -> Self {
        Self {
            name,
            payload: Arc::new(FunctionPayload {
                script: script.clone(),
                row,
                enclosing_environment_scope,
                enclosing_code: enclosing_code.clone(),
                instance_elements,
                compiled: Mutex::new(None),
            }),
        }
    }
}

/// Describes a function of `tree`, whose code does not have to be in the tree.
fn describe_shared_function(
    tree: &SyntaxTree<'_>,
    function: FunctionId,
    enclosing_code: &Arc<EnclosingCode>,
) -> SharedFunctionDescription {
    let name = tree
        .function(function)
        .name
        .map_or_else(ak::Utf16FlyString::default, |name| name.text().to_utf16_fly_string());
    SharedFunctionDescription::new(
        &tree.script,
        tree.function_row(function),
        name,
        None,
        enclosing_code,
        None,
    )
}

impl PendingSharedFunctionData {
    /// The bytes of what is kept for this function, without its code.
    pub fn memory_size(&self) -> usize {
        size_of::<Self>()
            + size_of::<FunctionPayload>()
            + self
                .class_field_initializer_name
                .as_ref()
                .map_or(0, |field| size_of_val(&**field) + utf16_string_memory_size(&field.0))
            + self
                .description
                .payload
                .instance_elements
                .as_ref()
                .map_or(0, |instance_elements| instance_elements.memory_size())
    }

    /// The environment that the function closes over.
    pub fn enclosing_environment_scope(&self) -> Option<Arc<bytecode::codegen::EnclosingEnvironmentScope>> {
        self.description.payload.enclosing_environment_scope.clone()
    }
}

/// What parsing and generating code leave of the stack for what does not watch it: the small helpers that
/// walk a binding pattern or the like, which nest no deeper than the parser allows.
const STACK_FOR_SMALL_WALKS: usize = 1 << 20;

/// Parses the function of `payload` on its own and compiles its body, unless that happened before and the result was
/// kept. Like [`compile_parsed_program_off_thread()`], it needs no VM and so can run on any thread.
/// `stack_limit` is the lowest address that the stack may reach on the way.
pub fn compile_function(
    payload: &FunctionPayload,
    builtin_abstract_operations_enabled: bool,
    stack_limit: usize,
) -> Result<bytecode::executable_data::PrecompiledFunction, OutOfStack> {
    if let Some(compiled) = payload.kept_code() {
        return Ok(compiled);
    }

    let stack_limit = stack_limit.saturating_add(STACK_FOR_SMALL_WALKS);
    let compiled = with_work_zone(|zone| {
        bytecode::codegen::compile_function(zone, payload, builtin_abstract_operations_enabled, stack_limit)
    })?;

    // NB: Code with builtin abstract operations is only for the builtins of the engine, whatever asked for it.
    if payload.script.retains_compiled_functions() && !builtin_abstract_operations_enabled {
        payload.keep_code(compiled.shared_copy());
    }
    Ok(compiled)
}

// =============================================================================
// Declaration instantiation data
// =============================================================================

/// A `let`, `const`, `using` or `class` binding that declaration instantiation creates.
#[derive(Clone)]
pub struct LexicalBinding {
    pub name: ak::Utf16FlyString,
    pub is_constant: bool,
}

/// The names and functions for GlobalDeclarationInstantiation and EvalDeclarationInstantiation.
/// https://tc39.es/ecma262/#sec-globaldeclarationinstantiation
/// https://tc39.es/ecma262/#sec-evaldeclarationinstantiation
pub struct ScriptDeclarations {
    pub var_names: Vec<ak::Utf16FlyString>,
    /// The last declaration of each function name, in source order.
    pub functions_to_initialize: Vec<SharedFunctionDescription>,
    pub annex_b_candidate_names: Vec<ak::Utf16FlyString>,
    pub lexical_bindings: Vec<LexicalBinding>,
}

impl ScriptDeclarations {
    fn memory_size(&self) -> usize {
        // NB: The names are interned, so only the records that refer to them count.
        size_of::<Self>()
            + size_of_val(&*self.var_names)
            + size_of_val(&*self.annex_b_candidate_names)
            + self.functions_to_initialize.len()
                * (size_of::<SharedFunctionDescription>() + size_of::<FunctionPayload>())
            + size_of_val(&*self.lexical_bindings)
    }
}

/// Collect the declarations of a script or eval body in source order.
fn collect_script_declarations(tree: &SyntaxTree<'_>) -> ScriptDeclarations {
    use ast::DeclarationKind;

    let scope = program_scope(tree);

    // The declaration instantiation algorithms skip declared function names when collecting variables.
    let mut var_names = Vec::new();
    for child in &scope {
        collect_var_declared_names(child, &mut |name| var_names.push(name.to_utf16_fly_string()));
        if let Some(function) = child.function_declaration_for_labelled_item()
            && let Some(name) = function.name
        {
            var_names.push(name.text().to_utf16_fly_string());
        }
    }

    // Functions to initialize: keep the last declaration with each name
    // (ECMAScript hoisting semantics), but emit them in source order. Two
    // forward passes; name keys keep the inserts to a u32 compare.
    let mut last_position: std::collections::HashMap<ast::Name, usize> = std::collections::HashMap::new();
    for (index, child) in scope.iter().enumerate() {
        if let Some(function) = child.function_declaration_for_labelled_item()
            && let Some(name) = function.name
        {
            last_position.insert(name.name, index);
        }
    }
    let enclosing_code = EnclosingCode::of_program();
    let mut functions_to_initialize = Vec::new();
    for (index, child) in scope.iter().enumerate() {
        if let Some(function) = child.function_declaration_for_labelled_item()
            && let Some(name) = function.name
            && last_position.get(&name.name).copied() == Some(index)
        {
            functions_to_initialize.push(SharedFunctionDescription::new(
                &tree.script,
                tree.function_row(function.function_id),
                name.text().to_utf16_fly_string(),
                None,
                &enclosing_code,
                None,
            ));
        }
    }

    let mut lexical_bindings = Vec::new();
    for child in &scope {
        match child.kind() {
            StatementKind::VariableDeclaration(declaration) if declaration.kind != DeclarationKind::Var => {
                let is_constant = declaration.kind == DeclarationKind::Const;
                for declarator in &declaration.declarations {
                    for_each_bound_name(&declarator.target, &mut |name| {
                        lexical_bindings.push(LexicalBinding {
                            name: name.to_utf16_fly_string(),
                            is_constant,
                        });
                    });
                }
            }
            StatementKind::UsingDeclaration(declaration) => {
                for declarator in &declaration.declarations {
                    for_each_bound_name(&declarator.target, &mut |name| {
                        lexical_bindings.push(LexicalBinding {
                            name: name.to_utf16_fly_string(),
                            is_constant: true,
                        });
                    });
                }
            }
            StatementKind::ClassDeclaration(class_data) => {
                if let Some(name) = class_data.name {
                    lexical_bindings.push(LexicalBinding {
                        name: name.text().to_utf16_fly_string(),
                        is_constant: false,
                    });
                }
            }
            _ => {}
        }
    }

    ScriptDeclarations {
        var_names,
        functions_to_initialize,
        annex_b_candidate_names: tree
            .annexb_function_names
            .iter()
            .map(|&name| tree.name_text(name).to_utf16_fly_string())
            .collect(),
        lexical_bindings,
    }
}

// =============================================================================
// SFD metadata computation (ECMA-262 section 10.2.11)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use libjs_parser::base::stack_limit_for_budget;

    const SOURCE: &str = "function outer() { return function inner() { return 1; }; }";

    fn compile(source: &str) -> CompiledProgram {
        compile_parsed_program_off_thread(parse(&Utf16String::from_utf8(source), ProgramType::Script, 1))
    }

    #[test]
    fn discarded_comma_operands_reuse_their_registers() {
        let compile_body = |body: &str| {
            let program = compile(&format!("function f(x) {{ {body} }}"));
            compile_with_enough_stack(&first_payload(&program), false)
        };
        let statements = compile_body(&format!("{}return x;", "x = 1; g(); ".repeat(150)));
        let operands = "x = 1, g(), ".repeat(150);
        for body in [format!("return {operands}x;"), format!("return ({operands}x);")] {
            let sequence = compile_body(&body);
            assert_eq!(
                sequence.executable.number_of_registers,
                statements.executable.number_of_registers
            );
            assert_eq!(sequence.executable.bytecode.len(), statements.executable.bytecode.len());
        }
    }

    #[test]
    fn registers_of_an_expression_are_free_again_once_it_got_consumed() {
        let registers = |function: &str, body: &str| {
            let program = compile(&format!("{function}(x, y, k) {{ {body}; }}"));
            compile_with_enough_stack(&first_payload(&program), false)
                .executable
                .number_of_registers
        };
        for expression in [
            "x ??= 1",
            "x.a ||= y",
            "x[k] &&= y",
            "x?.a",
            "x?.a.b?.(y, y++)",
            "delete x?.[k]",
            "x + x++",
            "x[k] = k + (k = y)",
            "g(x, x = y, x.a ??= y)",
            "x ? y || (x = y) : x.a",
            "[x.a = 1, y] = [y, y++]",
            "({ a: x.a = y++, [k]: y } = x)",
        ] {
            let statement = registers("function f", expression);
            for count in [2, 150] {
                let sequence = vec![expression; count].join(", ");
                assert_eq!(registers("function f", &sequence), statement, "{expression}");
            }
        }
        for (function, expression) in [
            ("function* f", "x + (yield y) + (x = y)"),
            ("async function f", "x + (await y) + (x = y)"),
        ] {
            let sequence = vec![expression; 150].join(", ");
            assert_eq!(
                registers(function, &sequence),
                registers(function, expression),
                "{expression}"
            );
        }
    }

    #[test]
    fn discarded_instructions_reserve_no_inline_caches_or_feedback() {
        let live = compile("var hoisted; liveGlobal + 1;");
        let with_dead_code = compile("if (false) { var hoisted; deadGlobal + 1; } liveGlobal + 1;");
        let expected = live.executable.cache_counts;
        let actual = with_dead_code.executable.cache_counts;
        assert_eq!(actual.global_variable, 1);
        assert_eq!(actual.global_variable, expected.global_variable);
        assert_eq!(actual.value_feedback, expected.value_feedback);
        assert_eq!(actual.arith_feedback, expected.arith_feedback);
        assert_eq!(
            with_dead_code.into_script().declarations.var_names,
            live.into_script().declarations.var_names
        );
    }

    #[test]
    fn requested_modules_keep_the_first_occurrence_of_each_request() {
        let source = Utf16String::from_utf8(
            r#"
            import "a" with { x: "1", y: "2" };
            export * from "b";
            export { default as first } from "a" with { y: "2", x: "1" };
            import "a" with { x: "2", y: "2" };
            import "b";
        "#,
        );
        let module = compile_module(parse(&source, ProgramType::Module, 1));
        let requests = &module.declarations.requested_modules;
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].module_specifier, Utf16String::from_utf8("a"));
        assert_eq!(requests[1].module_specifier, Utf16String::from_utf8("b"));
        assert_eq!(requests[2].attributes[0].value, Utf16String::from_utf8("2"));
        assert_eq!(module.declarations.indirect_export_entries.len(), 1);
        assert_eq!(
            module.declarations.indirect_export_entries[0].module_request_index,
            Some(0)
        );
        assert_eq!(module.declarations.star_export_entries[0].module_request_index, Some(1));
    }

    #[test]
    fn re_export_uses_the_module_request_of_a_later_import() {
        let source = Utf16String::from_utf8(r#"import "a"; export { later }; import { later } from "b";"#);
        let module = compile_module(parse(&source, ProgramType::Module, 1));
        let declarations = &module.declarations;
        let import_request = declarations.import_entries[0].module_request_index;
        assert_eq!(
            declarations.requested_modules[import_request].module_specifier,
            Utf16String::from_utf8("b")
        );
        assert_eq!(
            declarations.indirect_export_entries[0].module_request_index,
            Some(import_request)
        );
    }

    #[test]
    fn module_var_names_keep_the_first_occurrence_of_each_name() {
        let source = Utf16String::from_utf8("var a, b; if (false) { var b, c; } for (var a of []);");
        let module = compile_module(parse(&source, ProgramType::Module, 1));
        let layout = module.declarations.environment_layout.as_ref().unwrap();
        assert_eq!(
            layout.names.iter().cloned().collect::<Vec<_>>(),
            ["a", "b", "c"].map(ak::Utf16FlyString::from_utf8)
        );
        assert_eq!(
            layout.flags.as_slice(),
            &[BINDING_FLAG_MUTABLE | BINDING_FLAG_INITIALIZED_TO_UNDEFINED; 3]
        );
    }

    fn first_payload(program: &CompiledProgram) -> Arc<FunctionPayload> {
        let script = program.clone().into_script();
        script.declarations.functions_to_initialize[0].payload.clone()
    }

    fn compile_with_enough_stack(
        payload: &FunctionPayload,
        builtin_abstract_operations_enabled: bool,
    ) -> bytecode::executable_data::PrecompiledFunction {
        compile_function(
            payload,
            builtin_abstract_operations_enabled,
            stack_limit_for_budget(1 << 23),
        )
        .ok()
        .expect("the stack holds the function")
    }

    fn has_kept_code(payload: &FunctionPayload) -> bool {
        payload.compiled.lock().expect("nothing panicked").is_some()
    }

    fn precompiled_functions(source: &str) -> Vec<bool> {
        compile(source)
            .executable
            .shared_function_data
            .iter()
            .map(|function| has_kept_code(&function.description.payload))
            .collect()
    }

    #[test]
    fn functions_that_run_right_away_compile_with_the_program() {
        // NB: The stack of a test is too small for the frames of the parser of a build without optimizations.
        std::thread::Builder::new()
            .stack_size(1 << 25)
            .spawn(functions_that_run_right_away_compile_with_enough_stack)
            .expect("a thread starts")
            .join()
            .expect("the checks pass");
    }

    fn functions_that_run_right_away_compile_with_enough_stack() {
        for source in [
            "(function () {})();",
            "(function () {}());",
            "!function () {}();",
            "((function () {}))();",
            "(function () {}).call(this);",
            "(function () {}.call(this));",
            "((function () {})).call(this);",
            "!function () {}.call(this);",
            "(function () {}).apply(this, []);",
            "(function () {}.apply(this, []));",
            "(() => {})();",
            "(x => x)(1);",
            "((a, b) => {})(1, 2);",
            "((a = 1) => {})();",
            "((() => {}))();",
            "!(() => {})();",
            "var result = (() => {})();",
            "(() => {}).call(this);",
            "(async () => {})();",
            "(async x => x)();",
            "(async (a, b) => {})();",
            "(async function () {})();",
        ] {
            assert_eq!(precompiled_functions(source), [true], "{source}");
        }
    }

    #[test]
    fn other_functions_wait_for_their_first_call() {
        for source in [
            "(function () {});",
            "(function () {}).bind(this);",
            "(function () {}).call;",
            "(function () {})[call](this);",
            "(function () {}).call.call(this);",
            "new (function () {})();",
            "f(function () {});",
            "var f = function () {};",
            "f.call(function () {});",
            "(() => {});",
            "f(() => {});",
            "f((a) => {});",
            "f(x => x);",
            "f(() => {})();",
            "var f = () => {};",
            "[() => {}];",
        ] {
            assert_eq!(precompiled_functions(source), [false], "{source}");
        }
    }

    #[test]
    fn clones_share_the_code_of_a_program() {
        let program = compile(SOURCE);
        let first = program.clone().into_script();
        let second = program.into_script();
        assert!(Arc::ptr_eq(&first.executable, &second.executable));
        assert!(Arc::ptr_eq(&first.declarations, &second.declarations));
    }

    #[test]
    fn a_retaining_script_compiles_a_function_once() {
        let program = compile(SOURCE);
        program.set_retains_compiled_functions(true);
        let payload = first_payload(&program);
        let first = compile_with_enough_stack(&payload, false);
        let second = compile_with_enough_stack(&payload, false);
        assert!(Arc::ptr_eq(&first.executable, &second.executable));
    }

    #[test]
    fn other_scripts_keep_nothing() {
        let program = compile(SOURCE);
        let size = program.memory_size();
        let payload = first_payload(&program);
        let first = compile_with_enough_stack(&payload, false);
        let second = compile_with_enough_stack(&payload, false);
        assert!(!Arc::ptr_eq(&first.executable, &second.executable));
        assert!(!has_kept_code(&payload));
        assert_eq!(program.memory_size(), size);
    }

    #[test]
    fn builtin_code_is_not_kept() {
        let program = compile(SOURCE);
        program.set_retains_compiled_functions(true);
        let payload = first_payload(&program);
        compile_with_enough_stack(&payload, true);
        assert!(!has_kept_code(&payload));
    }

    #[test]
    fn running_out_of_stack_is_not_kept() {
        let program = compile(SOURCE);
        program.set_retains_compiled_functions(true);
        let payload = first_payload(&program);
        assert!(compile_function(&payload, false, usize::MAX).is_err());
        assert!(!has_kept_code(&payload));
        compile_with_enough_stack(&payload, false);
        assert!(has_kept_code(&payload));
    }

    #[test]
    fn a_source_that_stops_compiling_lets_go_of_its_reparse_context() {
        let program = compile(SOURCE);
        let payload = first_payload(&program);
        compile_with_enough_stack(&payload, false);
        assert!(payload.script.has_reparse_context());
        crate::parser::release_idle_reparse_contexts();
        assert!(!payload.script.has_reparse_context());
        compile_with_enough_stack(&payload, false);
        assert!(payload.script.has_reparse_context());
    }

    #[test]
    fn code_compiled_with_its_program_goes_to_the_first_call() {
        let program = compile("(() => {})();");
        let payload = program.executable.shared_function_data[0].description.payload.clone();
        let size = program.memory_size();
        let compiled = compile_with_enough_stack(&payload, false);
        assert!(!has_kept_code(&payload));
        assert_eq!(Arc::strong_count(&compiled.executable), 1);
        assert_eq!(program.memory_size(), size - compiled.memory_size());
    }

    #[test]
    fn memory_size_shrinks_when_a_function_with_kept_code_goes_away() {
        let program = compile("function outer() { (() => {})(); }");
        program.set_retains_compiled_functions(true);
        let size = program.memory_size();
        let payload = first_payload(&program);
        let outer = compile_with_enough_stack(&payload, false);
        let inner_payload = outer.executable.shared_function_data[0].description.payload.clone();
        compile_with_enough_stack(&inner_payload, false);
        assert!(has_kept_code(&inner_payload));
        drop(inner_payload);
        payload.forget_retained_code(&outer.executable);
        drop(outer);
        assert_eq!(program.memory_size(), size);
    }

    #[test]
    fn memory_size_grows_with_the_code_kept() {
        let program = compile(SOURCE);
        program.set_retains_compiled_functions(true);
        let size = program.memory_size();
        let payload = first_payload(&program);
        let compiled = compile_with_enough_stack(&payload, false);
        assert_eq!(program.memory_size(), size + compiled.memory_size());
    }

    #[test]
    fn the_same_content_compiled_again_in_the_same_partition_finds_its_jit_hints() {
        use crate::jit_hints::{JitHintTable, function_key};
        assert_eq!(
            first_payload(&compile(SOURCE)).script.jit_hint_key(),
            0,
            "a program has no hints of its own accord"
        );
        let key_in = |partition: &[u8]| {
            let program = compile(SOURCE);
            program.set_jit_hint_source(partition, &[7; 32]);
            let payload = first_payload(&program);
            let compiled = compile_with_enough_stack(&payload, false);
            let bytecode_length = u32::try_from(compiled.executable.bytecode.len()).expect("the bytecode is small");
            function_key(payload.script.jit_hint_key(), payload.row, bytecode_length)
        };
        let mut table = JitHintTable::new();
        table.update(key_in(b"partition"), 400, |hint| hint.note_compiled(5));

        // NB: The cache of compiled scripts let go of the program, and the same content is parsed and compiled again.
        assert_eq!(
            table.find(key_in(b"partition")).map(|hint| hint.feedback_fingerprint()),
            Some(5)
        );
        assert_eq!(table.find(key_in(b"other partition")), None);
    }

    #[test]
    fn jit_hints_check_exit_sites_against_the_bytecode() {
        use crate::jit_hints::are_instruction_starts;
        let compiled = compile_with_enough_stack(&first_payload(&compile(SOURCE)), false);
        let bytecode: &[u8] = &compiled.executable.bytecode;
        let length = u32::try_from(bytecode.len()).expect("the bytecode is small");
        assert!(are_instruction_starts(bytecode, &mut [0]));
        assert!(!are_instruction_starts(bytecode, &mut [length]));
        assert!(!are_instruction_starts(bytecode, &mut [u32::MAX]));
        let first_length = crate::bytecode::instruction::instruction_length_from_bytes(bytecode[0], bytecode, 0)
            .expect("the first instruction has a length");
        let second_pc = u32::try_from(first_length).expect("an instruction is small");
        assert_eq!(are_instruction_starts(bytecode, &mut [second_pc]), second_pc < length);
        assert!(are_instruction_starts(bytecode, &mut []));
        if second_pc < length {
            assert!(are_instruction_starts(bytecode, &mut [second_pc, 0, second_pc]));
            assert!(!are_instruction_starts(bytecode, &mut [second_pc, length, 0]));
        }
        if first_length > 1 {
            assert!(
                !are_instruction_starts(bytecode, &mut [0, 1]),
                "an offset inside an instruction"
            );
        }
    }
}
